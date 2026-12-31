//! `overture:<release>` as an input: the part of a release of Overture Maps that meets a box,
//! fetched into a folder laid out as the release is.
//!
//! A release is hundreds of gigabytes, but its files are sorted by place: the index the release
//! comes with ([STAC](https://stac.overturemaps.org)) has the box of each file, and a file's
//! footer that of each of its row groups (a few megabytes). Those that meet the box are copied as
//! they are, still compressed, with HTTP range requests; the rows of a group beyond the box are
//! left to [`super::overture::read`].

use std::fs::File;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{Context, Result, bail};
use parquet::column::writer::ColumnCloseResult;
use parquet::errors::ParquetError;
use parquet::file::metadata::{ParquetMetaDataReader, RowGroupMetaData};
use parquet::file::properties::WriterProperties;
use parquet::file::reader::{ChunkReader, FileReader, Length};
use parquet::file::serialized_reader::SerializedFileReader;
use parquet::file::writer::SerializedFileWriter;
use rayon::prelude::*;

use super::overture::{as_f64, as_str, child, group_meets};
use crate::download::{self, Remote};
use crate::vector::geom::Rect;

const STAC: &str = "https://stac.overturemaps.org";
/// How many row groups of a file are asked for at a time.
const AT_ONCE: usize = 32;
/// How an input names a release.
const PREFIX: &str = "overture:";

/// The release an input names (`overture:2026-12-16.0`, `overture:latest`), if it does.
pub fn named(input: &str) -> Option<&str> {
    input.strip_prefix(PREFIX)
}

/// A file of a release: its address, and where it lies in it (`theme=base/type=water/x.parquet`).
#[derive(Debug, Clone, PartialEq)]
pub struct Item {
    pub url: String,
    pub path: PathBuf,
}

impl Item {
    fn kind(&self) -> &str {
        self.path.iter().find_map(|c| c.to_str()?.strip_prefix("type=")).unwrap_or("")
    }
}

/// The files of the index (a release's `collections.parquet`) that meet the box, of `types` (all
/// when none are named).
pub fn items(index: &Path, types: Option<&[&str]>, within: Rect) -> Result<Vec<Item>> {
    let file = SerializedFileReader::new(File::open(index).with_context(|| format!("opening {}", index.display()))?).with_context(|| format!("reading {}", index.display()))?;
    let mut out = vec![];
    for row in file.get_row_iter(None)? {
        let columns = row?.into_columns();
        let get = |name: &str| columns.iter().find(|(n, _)| n == name).map(|(_, f)| f);
        let kind = get("collection").and_then(as_str).context("the index names no `collection`")?;
        if types.is_some_and(|t| !t.contains(&kind)) {
            continue;
        }
        let side = |name| get("bbox").and_then(|b| child(b, name)).and_then(as_f64);
        let (Some(x0), Some(y0), Some(x1), Some(y1)) = (side("xmin"), side("ymin"), side("xmax"), side("ymax")) else { bail!("the index has no box for a file of {kind}") };
        if x0 > within.x1 || x1 < within.x0 || y0 > within.y1 || y1 < within.y0 {
            continue;
        }
        let url = get("assets")
            .and_then(|a| child(a, "aws"))
            .and_then(|a| child(a, "href"))
            .and_then(as_str)
            .with_context(|| format!("the index has no address for a file of {kind}"))?;
        // .../theme=base/type=water/part-00000.parquet
        let parts: Vec<&str> = url.rsplitn(4, '/').collect();
        match parts[..] {
            [name, ty, theme, _] if name.ends_with(".parquet") && ty == format!("type={kind}") && theme.starts_with("theme=") => {
                out.push(Item { url: url.to_string(), path: [theme, ty, name].iter().collect() });
            }
            _ => bail!("a file of {kind} is at an address of another form than expected: {url}"),
        }
    }
    out.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(out)
}

/// The bytes of a file from `at` on.
struct Slice {
    at: u64,
    bytes: bytes::Bytes,
}

impl Length for Slice {
    fn len(&self) -> u64 {
        self.at + self.bytes.len() as u64
    }
}

impl ChunkReader for Slice {
    type T = std::io::Cursor<bytes::Bytes>;
    fn get_read(&self, start: u64) -> parquet::errors::Result<Self::T> {
        Ok(std::io::Cursor::new(self.get_bytes(start, self.len().saturating_sub(start) as usize)?))
    }
    fn get_bytes(&self, start: u64, length: usize) -> parquet::errors::Result<bytes::Bytes> {
        let from = start.checked_sub(self.at).map(|f| f as usize).filter(|f| f + length <= self.bytes.len());
        let from = from.ok_or_else(|| ParquetError::EOF(format!("{length} bytes at {start} are not of the part read")))?;
        Ok(self.bytes.slice(from..from + length))
    }
}

/// The footer of a Parquet file: its last 8 bytes say how long it is.
fn footer(remote: &Remote) -> Result<parquet::file::metadata::ParquetMetaData> {
    // Enough for the footers of most files, to ask once.
    let guess = remote.len.min(1 << 20);
    let mut tail = remote.range(remote.len - guess, guess)?;
    let n = tail.len();
    if n < 12 || tail[n - 4..] != *b"PAR1" {
        bail!("not a Parquet file");
    }
    let size = u64::from(u32::from_le_bytes(tail[n - 8..n - 4].try_into().unwrap())) + 8;
    if size > remote.len {
        bail!("the footer is said to be longer than the file");
    }
    if size > guess {
        tail = remote.range(remote.len - size, size)?;
    }
    let end = tail.len() - 8;
    let start = tail.len() - size as usize;
    Ok(ParquetMetaDataReader::decode_metadata(&tail[start..end])?)
}

/// Copies the row groups of the file at `url` that meet the box to `to`, as they are; the numbers
/// of row groups copied and there are. No file is made when none meets it.
pub fn copy_part(url: &str, to: &Path, within: Rect) -> Result<(usize, usize)> {
    let remote = Remote::open(url)?;
    let meta = footer(&remote).with_context(|| format!("reading the footer of {url}"))?;
    let groups: Vec<_> = meta.row_groups().iter().filter(|g| group_meets(g, within)).collect();
    if groups.is_empty() {
        return Ok((0, meta.num_row_groups()));
    }
    if let Some(d) = to.parent() {
        std::fs::create_dir_all(d).with_context(|| format!("making {}", d.display()))?;
    }
    let part = to.with_extension("part");
    let file = File::create(&part).with_context(|| format!("creating {}", part.display()))?;
    let head = meta.file_metadata();
    let props = WriterProperties::builder().set_key_value_metadata(head.key_value_metadata().cloned()).build();
    let mut w = SerializedFileWriter::new(file, head.schema_descr().root_schema_ptr(), Arc::new(props))?;
    // A group's columns lie one after another: one request for them all.
    let get = |g: &RowGroupMetaData| -> Result<Slice> {
        let ranges = || g.columns().iter().map(|c| c.byte_range());
        let from = ranges().map(|r| r.0).min().unwrap_or(0);
        let end = ranges().map(|r| r.0 + r.1).max().unwrap_or(0);
        Ok(Slice { at: from, bytes: remote.range(from, end - from)?.into() })
    };
    // The bucket is far for most, and slow for each connection: several at a time, written in order.
    for groups in groups.chunks(AT_ONCE) {
        let slices: Vec<Result<Slice>> = std::thread::scope(|s| {
            let running: Vec<_> = groups.iter().map(|&g| s.spawn(|| get(g))).collect();
            running.into_iter().map(|t| t.join().unwrap_or_else(|_| Err(anyhow::anyhow!("a download stopped")))).collect()
        });
        for (g, slice) in groups.iter().zip(slices) {
            let slice = slice?;
            let mut out = w.next_row_group()?;
            for c in g.columns() {
                let close = ColumnCloseResult {
                    bytes_written: c.compressed_size() as u64,
                    rows_written: g.num_rows() as u64,
                    metadata: c.clone(),
                    bloom_filter: None,
                    column_index: None,
                    offset_index: None,
                };
                out.append_column(&slice, close)?;
            }
            out.close()?;
        }
    }
    w.close()?;
    std::fs::rename(&part, to).with_context(|| format!("naming {}", to.display()))?;
    Ok((groups.len(), meta.num_row_groups()))
}

/// The newest release there is.
fn latest() -> Result<String> {
    let catalog = Remote::text(&format!("{STAC}/catalog.json")).context("asking for the latest release of Overture Maps")?;
    let v: serde_json::Value = serde_json::from_str(&catalog).context("reading the catalog of Overture Maps")?;
    Ok(v["latest"].as_str().context("the catalog of Overture Maps names no latest release")?.to_string())
}

/// The folder of what a release has of `types` (all when none are named) within the box, under
/// `dir`; what is not there yet is fetched. A type is whole or not there.
pub fn fetch(dir: &Path, release: &str, types: Option<&[&str]>, within: Rect) -> Result<PathBuf> {
    let release = if release == "latest" { latest()? } else { release.to_string() };
    if release.is_empty() || !release.chars().all(|c| c.is_ascii_alphanumeric() || "-._".contains(c)) || release.starts_with('.') {
        bail!("{PREFIX}{release}: expected a release, as overture:2026-12-16.0, or overture:latest");
    }
    let dir = dir.join("overture").join(&release);
    let index = dir.join("collections.parquet");
    download::fetch(&format!("{STAC}/{release}/collections.parquet"), &index)
        .with_context(|| format!("release {release} of Overture Maps (only the newest ones are kept there)"))?;
    let all = items(&index, types, within)?;
    let whole = dir.join(format!("{},{},{},{}", within.x0, within.y0, within.x1, within.y1));
    // Beside it, so that what is read never holds half a type.
    let parts = whole.with_file_name(format!("{}.part", whole.file_name().and_then(|n| n.to_str()).unwrap_or_default()));
    std::fs::create_dir_all(&parts)?;
    let lock = File::create(parts.join(".lock"))?;
    lock.lock().with_context(|| format!("locking {}", parts.display()))?;
    for items in all.chunk_by(|a, b| a.kind() == b.kind()) {
        let ty = items[0].path.parent().unwrap_or(Path::new(""));
        if whole.join(ty).exists() {
            continue;
        }
        let t = std::time::Instant::now();
        let got: Vec<(usize, usize)> = items
            .par_iter()
            .map(|i| {
                let to = parts.join(&i.path);
                // Of an earlier run that stopped.
                if to.exists() { Ok((0, 0)) } else { copy_part(&i.url, &to, within).with_context(|| format!("downloading {}", i.url)) }
            })
            .collect::<Result<_>>()?;
        std::fs::create_dir_all(parts.join(ty))?;
        std::fs::create_dir_all(whole.join(ty).parent().unwrap_or(&whole))?;
        let bytes: u64 = std::fs::read_dir(parts.join(ty))?.filter_map(|e| e.ok()?.metadata().ok()).map(|m| m.len()).sum();
        std::fs::rename(parts.join(ty), whole.join(ty)).with_context(|| format!("naming {}", whole.join(ty).display()))?;
        eprintln!(
            "downloaded Overture Maps {release} {}: {} of {} row groups of {} files, {:.1} MB in {:.1?}",
            items[0].kind(),
            got.iter().map(|g| g.0).sum::<usize>(),
            got.iter().map(|g| g.1).sum::<usize>(),
            items.len(),
            bytes as f64 / 1e6,
            t.elapsed()
        );
    }
    Ok(whole)
}
