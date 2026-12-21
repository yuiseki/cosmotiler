//! Reading GeoParquet files of native GeoArrow geometry (lists of `x`/`y` structs) with a `bbox`
//! struct column, as Planetiler's `water_polygons.parquet` and `lake_centerline.parquet` are
//! written: the columns of doubles with their definition and repetition levels, one row group at
//! a time, in parallel, skipping the row groups whose `bbox` statistics lie beyond a box.

use std::fs::File;
use std::path::Path;

use anyhow::{Context, Result, bail};
use parquet::column::reader::get_typed_column_reader;
use parquet::data_type::DoubleType;
use parquet::file::reader::FileReader;
use parquet::file::serialized_reader::SerializedFileReader;
use parquet::file::statistics::Statistics;
use rayon::prelude::*;

use crate::vector::geom::Rect;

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
    let open = || -> Result<SerializedFileReader<File>> {
        let file = File::open(path).with_context(|| format!("opening {}", path.display()))?;
        SerializedFileReader::new(file).with_context(|| format!("reading {} as Parquet", path.display()))
    };
    let reader = open()?;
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
        // A reader of its own for each thread: cloned file handles share one offset.
        .map_init(open, |own, &g| -> Result<(T, usize)> {
            let own = own.as_ref().map_err(|e| anyhow::anyhow!("{e:#}"))?;
            let rg = own.get_row_group(g)?;
            let rows = rg.metadata().num_rows() as usize;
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
                read.push(out);
            }
            Ok((each(&read)?, rows))
        })
        .collect::<Result<_>>()?;
    let st = ReadStats { row_groups: n, row_groups_read: wanted.len(), rows_read: groups.iter().map(|g| g.1).sum() };
    Ok((groups.into_iter().map(|g| g.0).collect(), st))
}
