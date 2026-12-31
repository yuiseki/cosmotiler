//! Reading GeoParquet files of native GeoArrow geometry (lists of `x`/`y` structs) with a `bbox`
//! struct column, as Planetiler's `water_polygons.parquet` and `lake_centerline.parquet` are
//! written: the columns of doubles with their definition and repetition levels, one row group at
//! a time, in parallel, skipping the row groups whose `bbox` statistics lie beyond a box.

use std::fs::File;
use std::io::{BufReader, Read};
#[cfg(unix)]
use std::os::unix::fs::FileExt;
#[cfg(windows)]
use std::os::windows::fs::FileExt;
use std::path::Path;
use std::sync::Arc;

use anyhow::{Context, Result, bail};
use bytes::Bytes;
use parquet::column::reader::get_typed_column_reader;
use parquet::data_type::DoubleType;
use parquet::errors::ParquetError;
use parquet::file::reader::{ChunkReader, FileReader, Length};
use parquet::file::serialized_reader::SerializedFileReader;
use parquet::file::statistics::Statistics;
use rayon::prelude::*;

use crate::vector::geom::Rect;

/// Thread-safe Parquet [`ChunkReader`] backed by positional reads (`pread` on Unix, `seek_read` on
/// Windows), so all threads can share a single opened [`SerializedFileReader`] and parsed Parquet
/// footer metadata without `dup()`/`lseek()` races or repeated footer deserialization.
pub(super) struct PreadFile {
    file: Arc<File>,
    len: u64,
}

/// What `read` makes of a part of a file, or an error where the `parquet` crate panics: it does on
/// some pages that are not sound (a dictionary that is missing, for one).
pub(super) fn unbroken<T>(read: impl FnOnce() -> Result<T>) -> Result<T> {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(read)).unwrap_or_else(|panic| {
        let why = panic.downcast_ref::<String>().map(String::as_str).or_else(|| panic.downcast_ref::<&str>().copied());
        bail!("the file is broken: {}", why.unwrap_or("it cannot be read"))
    })
}

impl PreadFile {
    pub(super) fn open_parquet(path: &Path) -> Result<SerializedFileReader<Self>> {
        let file = File::open(path).with_context(|| format!("opening {}", path.display()))?;
        let len = file.metadata().with_context(|| format!("stat {}", path.display()))?.len();
        unbroken(|| Ok(SerializedFileReader::new(Self { file: Arc::new(file), len })?)).with_context(|| format!("reading {} as Parquet", path.display()))
    }

    #[inline]
    fn read_at_pos(&self, buf: &mut [u8], offset: u64) -> std::io::Result<usize> {
        #[cfg(unix)]
        {
            self.file.read_at(buf, offset)
        }
        #[cfg(windows)]
        {
            self.file.seek_read(buf, offset)
        }
    }
}

pub(super) struct PreadReader {
    file: Arc<File>,
    pos: u64,
    len: u64,
}

impl Read for PreadReader {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if self.pos >= self.len {
            return Ok(0);
        }
        let max = (self.len - self.pos).min(buf.len() as u64) as usize;
        #[cfg(unix)]
        let n = self.file.read_at(&mut buf[..max], self.pos)?;
        #[cfg(windows)]
        let n = self.file.seek_read(&mut buf[..max], self.pos)?;
        self.pos += n as u64;
        Ok(n)
    }
}

impl Length for PreadFile {
    fn len(&self) -> u64 {
        self.len
    }
}

impl ChunkReader for PreadFile {
    type T = BufReader<PreadReader>;

    fn get_read(&self, start: u64) -> parquet::errors::Result<Self::T> {
        Ok(BufReader::with_capacity(64 * 1024, PreadReader { file: Arc::clone(&self.file), pos: start, len: self.len }))
    }

    fn get_bytes(&self, start: u64, length: usize) -> parquet::errors::Result<Bytes> {
        if start.saturating_add(length as u64) > self.len {
            return Err(ParquetError::EOF(format!("expected {length} bytes at {start}, file len is {}", self.len)));
        }
        let mut buf = vec![0u8; length];
        let mut filled = 0;
        while filled < length {
            let n = self.read_at_pos(&mut buf[filled..], start + filled as u64)?;
            if n == 0 {
                return Err(ParquetError::EOF(format!("unexpected EOF at {}", start + filled as u64)));
            }
            filled += n;
        }
        Ok(Bytes::from(buf))
    }
}

/// What was read of a file.
#[derive(Debug, Default, Clone, Copy)]
pub struct ReadStats {
    pub row_groups: usize,
    pub row_groups_read: usize,
    pub rows_read: usize,
}

/// A column of doubles in one row group: its values (those present), and each entry's definition
/// and repetition level (empty when the column's highest level is 0).
#[derive(Debug, Default)]
pub struct Column {
    pub values: Vec<f64>,
    pub def: Vec<i16>,
    pub rep: Vec<i16>,
    pub max_def: i16,
    pub max_rep: i16,
}

/// `each` over the `columns` (dotted paths, all of doubles) of every row group that may meet
/// `within` by its `bbox` statistics (every row group without `within` or statistics), in the
/// file's order.
pub fn read_groups<T: Send>(path: &Path, columns: &[&str], within: Option<Rect>, each: impl Fn(&[Column]) -> Result<T> + Sync) -> Result<(Vec<T>, ReadStats)> {
    let reader = PreadFile::open_parquet(path)?;
    let meta = reader.metadata();
    let schema = meta.file_metadata().schema_descr();
    let col = |name: &str| (0..schema.num_columns()).find(|&i| schema.column(i).path().string() == name);
    let mut cols = vec![];
    for name in columns {
        let Some(c) = col(name) else { bail!("{}: no column `{name}`", path.display()) };
        if schema.column(c).physical_type() != parquet::basic::Type::DOUBLE {
            bail!("{}: column `{name}` is not of doubles", path.display());
        }
        cols.push((c, schema.column(c).max_def_level(), schema.column(c).max_rep_level()));
    }
    let bbox = ["bbox.xmin", "bbox.ymin", "bbox.xmax", "bbox.ymax"].map(col);
    let n = reader.num_row_groups();
    let wanted: Vec<usize> = (0..n)
        .filter(|&g| {
            let (Some(b), [Some(x0), Some(y0), Some(x1), Some(y1)]) = (within, bbox) else { return true };
            let rg = meta.row_group(g);
            let lo = |c: usize| match rg.column(c).statistics() {
                Some(Statistics::Double(s)) => s.min_opt().copied(),
                _ => None,
            };
            let hi = |c: usize| match rg.column(c).statistics() {
                Some(Statistics::Double(s)) => s.max_opt().copied(),
                _ => None,
            };
            // Kept unless the statistics show the whole group beyond the box.
            !(lo(x0).is_some_and(|v| v > b.x1) || hi(x1).is_some_and(|v| v < b.x0) || lo(y0).is_some_and(|v| v > b.y1) || hi(y1).is_some_and(|v| v < b.y0))
        })
        .collect();
    let groups: Vec<(T, usize)> = wanted
        .par_iter()
        .map(|&g| -> Result<(T, usize)> {
            let rows = usize::try_from(reader.metadata().row_group(g).num_rows())?;
            let columns = || {
                let rg = reader.get_row_group(g)?;
                let mut read = Vec::with_capacity(cols.len());
                for &(c, max_def, max_rep) in &cols {
                    let mut r = get_typed_column_reader::<DoubleType>(rg.get_column_reader(c)?);
                    let mut out = Column { max_def, max_rep, ..Default::default() };
                    loop {
                        let (def, rep) = (if max_def > 0 { Some(&mut out.def) } else { None }, if max_rep > 0 { Some(&mut out.rep) } else { None });
                        let (records, _, _) = r.read_records(rows.max(1), def, rep, &mut out.values)?;
                        if records == 0 {
                            break;
                        }
                    }
                    if out.rep.first().is_some_and(|&r| r != 0) {
                        bail!("a row group starts within a row");
                    }
                    read.push(out);
                }
                Ok(read)
            };
            let read = unbroken(columns).with_context(|| format!("in {}, row group {g}", path.display()))?;
            Ok((each(&read)?, rows))
        })
        .collect::<Result<_>>()?;
    let st = ReadStats { row_groups: n, row_groups_read: wanted.len(), rows_read: groups.iter().map(|g| g.1).sum() };
    Ok((groups.into_iter().map(|g| g.0).collect(), st))
}
