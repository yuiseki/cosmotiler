//! Reading Overture Maps: a folder of its GeoParquet files as a release has them
//! (`theme=base/type=water/*.parquet`), each row given to the schema ([`Schema::overture`]) with
//! its columns, nested ones too, and its geometry (WKB). One file of several types is read too,
//! by its `type` column, as Protomaps' `download-overture.sh` makes one with DuckDB.

use std::fs::File;
use std::io::Read;
use std::os::unix::fs::FileExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{Context, Result, bail};
use bytes::Bytes;
use parquet::column::reader::ColumnReader;
use parquet::data_type::ByteArray;
use parquet::errors::ParquetError;
use parquet::file::metadata::RowGroupMetaData;
use parquet::file::reader::{ChunkReader, FileReader, Length, RowGroupReader};
use parquet::file::serialized_reader::SerializedFileReader;
use parquet::file::statistics::Statistics;
use parquet::record::Field;
use parquet::schema::types::Type;
use rayon::prelude::*;

use crate::schema::{Class, Draw, Props, PropsInterner, PropsTable, Schema};
use crate::spill::Spill;
use crate::vector::geom::{Feature, Geom, Pt, Rect, area_world};
use crate::vector::sources::osm::{BlockOut, cut_features_within};

/// The columns that are not attributes: the geometry, and the box that finds it.
const GEOMETRY: &str = "geometry";
const BBOX: &str = "bbox";
/// What the folders of a release say, as columns.
const THEME: &str = "theme";
const TYPE: &str = "type";

/// A flat Parquet leaf column (`max_rep_level == 0`) decoded in a single batch for a row group,
/// avoiding `parquet::record::RowIter` per-row `Vec<(String, Field)>` allocations.
pub enum FlatCol {
    Missing,
    Num { vals: Vec<f64>, valid: Vec<u8> },
    Bool(Vec<u8>),
    Bytes { vals: Vec<ByteArray>, idx: Vec<u32> },
}

impl FlatCol {
    #[inline]
    pub fn f64(&self, row: usize) -> Option<f64> {
        match self {
            FlatCol::Num { vals, valid } => {
                if valid.is_empty() || valid[row] != 0 {
                    Some(vals[row])
                } else {
                    None
                }
            }
            _ => None,
        }
    }

    #[inline]
    pub fn bool(&self, row: usize) -> Option<bool> {
        match self {
            FlatCol::Bool(v) => match v[row] {
                0 => Some(false),
                1 => Some(true),
                _ => None,
            },
            _ => None,
        }
    }

    #[inline]
    pub fn bytes(&self, row: usize) -> Option<&[u8]> {
        match self {
            FlatCol::Bytes { vals, idx } => {
                if idx.is_empty() {
                    Some(vals[row].data())
                } else {
                    let i = idx[row];
                    if i == u32::MAX { None } else { Some(vals[i as usize].data()) }
                }
            }
            _ => None,
        }
    }

    #[inline]
    pub fn str(&self, row: usize) -> Option<&str> {
        self.bytes(row).and_then(|b| std::str::from_utf8(b).ok())
    }
}

/// Decodes one flat (`max_rep_level == 0`) Parquet leaf column across all `num_rows` of `group`.
/// Returns `Ok(None)` if the column has an unsupported physical type or repetition level.
fn read_flat_col(group: &dyn RowGroupReader, col_idx: usize, num_rows: usize) -> Result<Option<FlatCol>> {
    let col_descr = group.metadata().schema_descr().column(col_idx);
    if col_descr.max_rep_level() != 0 {
        return Ok(None);
    }
    let max_def = col_descr.max_def_level();
    let reader = group.get_column_reader(col_idx)?;
    macro_rules! read_num {
        ($r:expr, $ty:ty, $conv:expr) => {{
            let mut r = $r;
            let mut raw: Vec<$ty> = Vec::with_capacity(num_rows);
            let mut def: Vec<i16> = if max_def > 0 { Vec::with_capacity(num_rows) } else { Vec::new() };
            let mut read = 0usize;
            while read < num_rows {
                let (recs, _, _) = r.read_records(num_rows - read, if max_def > 0 { Some(&mut def) } else { None }, None, &mut raw)?;
                if recs == 0 {
                    break;
                }
                read += recs;
            }
            if max_def == 0 {
                let vals = raw.into_iter().map($conv).collect();
                Ok(Some(FlatCol::Num { vals, valid: Vec::new() }))
            } else {
                let mut vals = vec![0.0f64; num_rows];
                let mut valid = vec![0u8; num_rows];
                let mut vi = 0usize;
                for (row, &d) in def.iter().enumerate().take(num_rows) {
                    if d == max_def {
                        vals[row] = ($conv)(raw[vi]);
                        valid[row] = 1;
                        vi += 1;
                    }
                }
                Ok(Some(FlatCol::Num { vals, valid }))
            }
        }};
    }
    match reader {
        ColumnReader::Int32ColumnReader(r) => read_num!(r, i32, |v: i32| f64::from(v)),
        ColumnReader::Int64ColumnReader(r) => read_num!(r, i64, |v: i64| v as f64),
        ColumnReader::FloatColumnReader(r) => read_num!(r, f32, |v: f32| f64::from(v)),
        ColumnReader::DoubleColumnReader(r) => read_num!(r, f64, |v: f64| v),
        ColumnReader::BoolColumnReader(mut r) => {
            let mut raw: Vec<bool> = Vec::with_capacity(num_rows);
            let mut def: Vec<i16> = if max_def > 0 { Vec::with_capacity(num_rows) } else { Vec::new() };
            let mut read = 0usize;
            while read < num_rows {
                let (recs, _, _) = r.read_records(num_rows - read, if max_def > 0 { Some(&mut def) } else { None }, None, &mut raw)?;
                if recs == 0 {
                    break;
                }
                read += recs;
            }
            if max_def == 0 {
                Ok(Some(FlatCol::Bool(raw.into_iter().map(u8::from).collect())))
            } else {
                let mut out = vec![2u8; num_rows];
                let mut vi = 0usize;
                for (row, &d) in def.iter().enumerate().take(num_rows) {
                    if d == max_def {
                        out[row] = u8::from(raw[vi]);
                        vi += 1;
                    }
                }
                Ok(Some(FlatCol::Bool(out)))
            }
        }
        ColumnReader::ByteArrayColumnReader(mut r) => {
            let mut vals: Vec<ByteArray> = Vec::with_capacity(num_rows);
            let mut def: Vec<i16> = if max_def > 0 { Vec::with_capacity(num_rows) } else { Vec::new() };
            let mut read = 0usize;
            while read < num_rows {
                let (recs, _, _) = r.read_records(num_rows - read, if max_def > 0 { Some(&mut def) } else { None }, None, &mut vals)?;
                if recs == 0 {
                    break;
                }
                read += recs;
            }
            if max_def == 0 {
                Ok(Some(FlatCol::Bytes { vals, idx: Vec::new() }))
            } else {
                let mut idx = vec![u32::MAX; num_rows];
                let mut vi = 0u32;
                for (row, &d) in def.iter().enumerate().take(num_rows) {
                    if d == max_def {
                        idx[row] = vi;
                        vi += 1;
                    }
                }
                Ok(Some(FlatCol::Bytes { vals, idx }))
            }
        }
        _ => Ok(None),
    }
}

/// One row: what a schema makes features of.
pub struct Record<'a> {
    /// Its type (`water`, `segment`, ...).
    pub kind: &'a str,
    /// The columns but the geometry and its box, in the file's order, those without a value too.
    pub columns: &'a [(String, Field)],
    /// What its geometry can be drawn as.
    pub draw: Draw,
    /// In Web Mercator, the world being 1 by 1: a line's length, the square root of a polygon's
    /// area, 0 for a point (Planetiler's size of a source feature).
    pub size: f64,
}

/// A feature a schema makes of a row: its class and, for a line of which it is only a part, from
/// where to where, as fractions of the length.
pub type Part = (Class, Option<[f64; 2]>);

impl Record<'_> {
    /// A column's value; none if it has none.
    pub fn get(&self, name: &str) -> Option<&Field> {
        self.columns.iter().find(|(n, f)| n == name && !matches!(f, Field::Null)).map(|(_, f)| f)
    }
    pub fn str(&self, name: &str) -> Option<&str> {
        self.get(name).and_then(as_str)
    }
}

pub fn as_str(f: &Field) -> Option<&str> {
    match f {
        Field::Str(s) => Some(s),
        _ => None,
    }
}

pub fn as_f64(f: &Field) -> Option<f64> {
    Some(match f {
        Field::Byte(v) => (*v).into(),
        Field::Short(v) => (*v).into(),
        Field::Int(v) => (*v).into(),
        Field::Long(v) => *v as f64,
        Field::Float(v) => (*v).into(),
        Field::Double(v) => *v,
        _ => return None,
    })
}

/// A field of a struct; none if it has no value.
pub fn child<'a>(f: &'a Field, name: &str) -> Option<&'a Field> {
    match f {
        Field::Group(row) => row.get_column_iter().find(|(n, v)| *n == name && !matches!(v, Field::Null)).map(|(_, v)| v),
        _ => None,
    }
}

/// The keys and values of a map.
pub fn entries(f: &Field) -> impl Iterator<Item = (&Field, &Field)> {
    let of = match f {
        Field::MapInternal(m) => m.entries(),
        _ => &[],
    };
    of.iter().map(|(k, v)| (k, v))
}

/// The items of a list.
pub fn items(f: &Field) -> &[Field] {
    match f {
        Field::ListInternal(l) => l.elements(),
        _ => &[],
    }
}

/// A value as JSON, as Planetiler (Jackson) writes one: struct fields in the file's order.
pub fn json(f: &Field) -> String {
    let mut out = String::with_capacity(64);
    write_json(f, &mut out);
    out
}

fn write_json(f: &Field, out: &mut String) {
    use std::fmt::Write;
    match f {
        Field::Null => out.push_str("null"),
        Field::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
        Field::Str(s) => write_str(s, out),
        Field::Group(row) => {
            out.push('{');
            let mut first = true;
            // A field without a value is left out.
            for (k, v) in row.get_column_iter().filter(|(_, v)| !matches!(v, Field::Null)) {
                if !std::mem::take(&mut first) {
                    out.push(',');
                }
                write_str(k, out);
                out.push(':');
                write_json(v, out);
            }
            out.push('}');
        }
        Field::ListInternal(l) => {
            out.push('[');
            for (i, v) in l.elements().iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                write_json(v, out);
            }
            out.push(']');
        }
        Field::MapInternal(m) => {
            out.push('{');
            for (i, (k, v)) in m.entries().iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                match k {
                    Field::Str(s) => write_str(s, out),
                    k => write_str(&k.to_string(), out),
                }
                out.push(':');
                write_json(v, out);
            }
            out.push('}');
        }
        Field::Byte(v) => _ = write!(out, "{v}"),
        Field::Short(v) => _ = write!(out, "{v}"),
        Field::Int(v) => _ = write!(out, "{v}"),
        Field::Long(v) => _ = write!(out, "{v}"),
        Field::UByte(v) => _ = write!(out, "{v}"),
        Field::UShort(v) => _ = write!(out, "{v}"),
        Field::UInt(v) => _ = write!(out, "{v}"),
        Field::ULong(v) => _ = write!(out, "{v}"),
        Field::Float(v) => write_java_double(f64::from(*v), out),
        Field::Double(v) => write_java_double(*v, out),
        v => _ = write!(out, "{v}"),
    }
}

fn write_str(s: &str, out: &mut String) {
    use std::fmt::Write;
    out.push('"');
    let bytes = s.as_bytes();
    let mut start = 0;
    for (i, &b) in bytes.iter().enumerate() {
        if b < 0x20 || b == b'"' || b == b'\\' {
            if start < i {
                out.push_str(&s[start..i]);
            }
            match b {
                b'"' => out.push_str("\\\""),
                b'\\' => out.push_str("\\\\"),
                b'\n' => out.push_str("\\n"),
                b'\r' => out.push_str("\\r"),
                b'\t' => out.push_str("\\t"),
                0x08 => out.push_str("\\b"),
                0x0c => out.push_str("\\f"),
                _ => _ = write!(out, "\\u{:04X}", b),
            }
            start = i + 1;
        }
    }
    if start < bytes.len() {
        out.push_str(&s[start..]);
    }
    out.push('"');
}

/// A double as Java writes it: `1.0`, `0.001`, `1.0E-4`, `1.2345678E7`.
fn write_java_double(v: f64, out: &mut String) {
    use std::fmt::Write;
    if !v.is_finite() {
        out.push_str(if v.is_nan() { "\"NaN\"" } else if v > 0.0 { "\"Infinity\"" } else { "\"-Infinity\"" });
        return;
    }
    if v == 0.0 || (1e-3..1e7).contains(&v.abs()) {
        _ = write!(out, "{v:?}");
        return;
    }
    let start = out.len();
    _ = write!(out, "{v:E}");
    if let Some(rel) = out[start..].find('E') {
        if !out[start..start + rel].contains('.') {
            out.insert_str(start + rel, ".0");
        }
    }
}

#[cfg(test)]
fn java_double(v: f64) -> String {
    let mut s = String::new();
    write_java_double(v, &mut s);
    s
}

/// A file, and the type it is of when its path says it; else each row's `type` does.
#[derive(Debug, Clone, PartialEq)]
pub struct Source {
    pub path: PathBuf,
    pub kind: Option<String>,
}

/// Whether a path is read as Overture Maps: a folder, or one file of Parquet.
pub fn is_overture_path(path: &Path) -> bool {
    path.is_dir() || path.extension().is_some_and(|e| e.eq_ignore_ascii_case("parquet"))
}

/// The Parquet files under `path` in the order of their names, each with the type its path says
/// (`type=water`), if it does; an error when there are none.
pub fn sources(path: &Path) -> Result<Vec<Source>> {
    fn walk(p: &Path, out: &mut Vec<PathBuf>) -> Result<()> {
        if p.is_dir() {
            for e in std::fs::read_dir(p).with_context(|| format!("reading {}", p.display()))? {
                let e = e?;
                // Hidden files are not data: macOS keeps a file's attributes in `._name` beside it.
                if !e.file_name().as_encoded_bytes().starts_with(b".") {
                    walk(&e.path(), out)?;
                }
            }
        } else if p.extension().is_some_and(|e| e.eq_ignore_ascii_case("parquet")) {
            out.push(p.to_path_buf());
        }
        Ok(())
    }
    let mut files = vec![];
    walk(path, &mut files)?;
    files.sort();
    let out: Vec<Source> = files
        .into_iter()
        .map(|path| {
            let kind = path.iter().rev().find_map(|c| c.to_str()?.strip_prefix("type=")).map(str::to_string);
            Source { path, kind }
        })
        .collect();
    if out.is_empty() {
        bail!("{}: no Overture Maps files, which lie in folders such as theme=base/type=water", path.display());
    }
    Ok(out)
}

#[derive(Debug, Default)]
pub struct Stats {
    pub files: usize,
    pub rows: u64,
    pub features: u64,
    pub across_faces: u64,
}

/// Thread-safe Parquet [`ChunkReader`] backed by `pread` (`FileExt::read_at`), so multiple row
/// groups of the same file can be read concurrently without racing on a shared seek offset.
struct PreadFile {
    file: Arc<File>,
    len: u64,
}

struct PreadReader {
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
        let n = self.file.read_at(&mut buf[..max], self.pos)?;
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
    type T = PreadReader;

    fn get_read(&self, start: u64) -> parquet::errors::Result<Self::T> {
        Ok(PreadReader { file: Arc::clone(&self.file), pos: start, len: self.len })
    }

    fn get_bytes(&self, start: u64, length: usize) -> parquet::errors::Result<Bytes> {
        if start.saturating_add(length as u64) > self.len {
            return Err(ParquetError::EOF(format!("expected {length} bytes at {start}, file len is {}", self.len)));
        }
        let mut buf = vec![0u8; length];
        let mut filled = 0;
        while filled < length {
            let n = self.file.read_at(&mut buf[filled..], start + filled as u64)?;
            if n == 0 {
                return Err(ParquetError::EOF(format!("unexpected EOF at {}", start + filled as u64)));
            }
            filled += n;
        }
        Ok(Bytes::from(buf))
    }
}

fn open(path: &Path) -> Result<SerializedFileReader<PreadFile>> {
    let file = File::open(path).with_context(|| format!("opening {}", path.display()))?;
    let len = file.metadata().with_context(|| format!("stat {}", path.display()))?.len();
    SerializedFileReader::new(PreadFile { file: Arc::new(file), len }).with_context(|| format!("reading {} as Parquet", path.display()))
}

/// Pre-encoded output of cutting a chunk of features: properties are already serialized and
/// hashed on worker threads so the ordered spill thread only interns and appends bytes.
struct EncodedBlock {
    pieces: Vec<crate::vector::tiler::Piece>,
    prop_bytes: Vec<u8>,
    prop_ends: Vec<u32>,
    prop_hashes: Vec<u64>,
    across_faces: u64,
}

fn encode_block(mut o: BlockOut) -> EncodedBlock {
    // Coalesce adjacent identical Props within the block (e.g. millions of heightless buildings
    // sharing `kind="building", sort_rank=400`) before serializing and hashing.
    let mut prop_bytes = Vec::with_capacity(o.props.len().min(64) * 32);
    let mut prop_ends = Vec::with_capacity(o.props.len());
    let mut prop_hashes = Vec::with_capacity(o.props.len());
    let mut remap: Vec<u32> = Vec::with_capacity(o.props.len());
    let mut prev: Option<(&Props, u32)> = None;
    for p in &o.props {
        if let Some((last_p, last_id)) = prev
            && last_p == p
        {
            remap.push(last_id);
            continue;
        }
        let start = prop_bytes.len();
        crate::vector::props::encode(p, &mut prop_bytes);
        let h = crate::vector::props::hash_encoded(&prop_bytes[start..]);
        let id = prop_ends.len() as u32;
        prop_ends.push(prop_bytes.len() as u32);
        prop_hashes.push(h);
        remap.push(id);
        prev = Some((p, id));
    }
    if prop_ends.len() < o.props.len() {
        for (_, f) in &mut o.pieces {
            f.props = remap[f.props as usize];
        }
    }
    EncodedBlock { pieces: o.pieces, prop_bytes, prop_ends, prop_hashes, across_faces: o.across_faces }
}

fn intern_and_spill_encoded(interner: &mut PropsInterner, mut b: EncodedBlock, out: &mut Spill) -> Result<()> {
    let mut map = Vec::with_capacity(b.prop_ends.len());
    let mut start = 0usize;
    for (&end, &h) in b.prop_ends.iter().zip(&b.prop_hashes) {
        let end = end as usize;
        map.push(interner.intern_encoded(&b.prop_bytes[start..end], h));
        start = end;
    }
    for (_, f) in &mut b.pieces {
        f.props = map[f.props as usize];
    }
    out.add(b.pieces)
}

/// Read every file under `path` and cut what the schema makes of its rows into tile pieces of
/// zoom `min` to `max`, spilled to `out`, after `extra`, features from elsewhere (Natural Earth).
/// With `within`, only the rows whose box meets it.
#[allow(clippy::too_many_arguments)]
pub fn read(schema: &dyn Schema, proj: &dyn crate::core::projection::TileProjection, path: &Path, min: u8, max: u8, extra: Vec<Feature>, within: Option<Rect>, out: &mut Spill) -> Result<(PropsTable, Stats)> {
    let mut sources = sources(path)?;
    let wanted = |kind: &str| schema.overture_types().is_none_or(|t| t.contains(&kind));
    sources.retain(|s| s.kind.as_deref().is_none_or(wanted));
    let mut readers: Vec<Arc<SerializedFileReader<PreadFile>>> = Vec::with_capacity(sources.len());
    let mut groups: Vec<(usize, usize)> = vec![];
    let mut unknown = std::collections::BTreeSet::new();
    for (si, s) in sources.iter().enumerate() {
        let file = Arc::new(open(&s.path)?);
        groups.extend((0..file.num_row_groups()).filter(|&g| within.is_none_or(|b| group_meets(file.metadata().row_group(g), b))).map(|g| (si, g)));
        let columns = file.metadata().file_metadata().schema().get_fields();
        if s.kind.is_none() && !columns.iter().any(|c| c.name() == TYPE) {
            bail!("{}: not Overture Maps: neither a folder of its path (type=water) nor a column `{TYPE}` says of what type it is", s.path.display());
        }
        let known = |n: &str| [GEOMETRY, BBOX, THEME, TYPE].contains(&n) || key(n).is_some();
        unknown.extend(columns.iter().map(|c| c.name()).filter(|n| !known(n)).map(|n| s.kind.as_ref().map_or(n.to_string(), |k| format!("{k}.{n}"))));
        readers.push(file);
    }
    if !unknown.is_empty() {
        eprintln!("warning: columns Cosmotiler does not know are left out: {}", unknown.into_iter().collect::<Vec<_>>().join(", "));
    }
    let mut stats = Stats { files: sources.len(), ..Default::default() };
    // Most features have properties of their own: more than fits in memory, for a country.
    let mut interner = PropsInterner::on_disk(out.dir()).context("making the table of properties")?;
    let est_rows: usize = groups.iter().map(|&(si, g)| readers[si].metadata().row_group(g).num_rows().max(0) as usize).sum();
    interner.reserve(est_rows.min(1 << 20));
    // Tiles of other projections are not left out by a box.
    let tiles = within.filter(|_| proj.faces() == 1).map(|r| [r.x0, r.y0, r.x1, r.y1]);
    let cut_encode = |fs: &[Feature]| -> Vec<EncodedBlock> {
        fs.par_chunks(512)
            .map(|fs| {
                let mut o = BlockOut::default();
                cut_features_within(schema, proj, fs, min, max, tiles, &mut o);
                encode_block(o)
            })
            .collect()
    };
    for o in cut_encode(&extra) {
        stats.across_faces += o.across_faces;
        intern_and_spill_encoded(&mut interner, o, out)?;
    }
    drop(extra);
    // Pipeline row groups across worker threads with a dedicated ordered spill thread so workers
    // never stall on a window barrier or on serial interning/spilling, while preserving exact
    // file/row-group order for deterministic output.
    let n_groups = groups.len();
    if n_groups > 0 {
        let threads = rayon::current_num_threads().max(1);
        let max_in_flight = (threads * 2).max(4);
        let (tx, rx) = std::sync::mpsc::channel::<(usize, Result<(Vec<EncodedBlock>, u64)>)>();
        let gate = (std::sync::Mutex::new(0usize), std::sync::Condvar::new());
        let next_dispatch = std::sync::atomic::AtomicUsize::new(0);
        let aborted = std::sync::atomic::AtomicBool::new(false);
        let groups_ref = &groups;
        let sources_ref = &sources;
        let readers_ref = &readers;
        let gate_ref = &gate;
        let next_ref = &next_dispatch;
        let aborted_ref = &aborted;

        let spill_res: Result<()> = std::thread::scope(|sc| {
            let n_workers = threads.min(n_groups);
            let mut workers = Vec::with_capacity(n_workers);
            for _ in 0..n_workers {
                let tx = tx.clone();
                workers.push(sc.spawn(move || {
                    loop {
                        if aborted_ref.load(std::sync::atomic::Ordering::Relaxed) {
                            break;
                        }
                        let idx = next_ref.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                        if idx >= n_groups {
                            break;
                        }
                        // Backpressure: keep at most `max_in_flight` row groups ahead of the
                        // committed frontier so reorder memory stays bounded and deadlock-free.
                        {
                            let mut committed = gate_ref.0.lock().unwrap();
                            while idx >= *committed + max_in_flight && !aborted_ref.load(std::sync::atomic::Ordering::Relaxed) {
                                committed = gate_ref.1.wait(committed).unwrap();
                            }
                        }
                        if aborted_ref.load(std::sync::atomic::Ordering::Relaxed) {
                            break;
                        }
                        let (si, g) = groups_ref[idx];
                        let s = &sources_ref[si];
                        let res = read_group(schema, &readers_ref[si], s, g, within)
                            .with_context(|| format!("in {}, row group {g}", s.path.display()))
                            .map(|(features, rows)| {
                                // Already running `n_workers` threads across row groups; cut on
                                // this thread in 512-feature blocks to avoid oversubscribing
                                // Rayon's thread pool (only fan out when few groups remain).
                                let blocks = if n_groups < threads && features.len() > 2048 {
                                    cut_encode(&features)
                                } else {
                                    features
                                        .chunks(512)
                                        .map(|fs| {
                                            let mut o = BlockOut::default();
                                            cut_features_within(schema, proj, fs, min, max, tiles, &mut o);
                                            encode_block(o)
                                        })
                                        .collect()
                                };
                                (blocks, rows)
                            });
                        if tx.send((idx, res)).is_err() {
                            break;
                        }
                    }
                }));
            }
            drop(tx);

            let mut pending: std::collections::BTreeMap<usize, (Vec<EncodedBlock>, u64)> = std::collections::BTreeMap::new();
            let mut next_commit = 0usize;
            let mut err: Option<anyhow::Error> = None;
            for (idx, res) in rx {
                if err.is_some() {
                    continue;
                }
                match res {
                    Ok(item) => {
                        pending.insert(idx, item);
                        let mut advanced = false;
                        while let Some((outs, rows)) = pending.remove(&next_commit) {
                            stats.rows += rows;
                            for o in outs {
                                stats.across_faces += o.across_faces;
                                if let Err(e) = intern_and_spill_encoded(&mut interner, o, out) {
                                    err = Some(e);
                                    aborted_ref.store(true, std::sync::atomic::Ordering::Relaxed);
                                    break;
                                }
                            }
                            if err.is_some() {
                                break;
                            }
                            next_commit += 1;
                            advanced = true;
                        }
                        if advanced || err.is_some() {
                            *gate_ref.0.lock().unwrap() = next_commit;
                            gate_ref.1.notify_all();
                        }
                    }
                    Err(e) => {
                        err = Some(e);
                        aborted_ref.store(true, std::sync::atomic::Ordering::Relaxed);
                        gate_ref.1.notify_all();
                    }
                }
            }
            for w in workers {
                w.join().unwrap();
            }
            match err {
                Some(e) => Err(e),
                None => Ok(()),
            }
        });
        spill_res?;
    }
    stats.features = interner.len() as u64;
    Ok((interner.into_table(), stats))
}

/// Whether a row group may hold rows that meet the box: unless its statistics show it beyond.
pub(crate) fn group_meets(g: &RowGroupMetaData, b: Rect) -> bool {
    let bound = |name: &str, min: bool| -> Option<f64> {
        let c = g.columns().iter().find(|c| matches!(c.column_path().parts(), [b, n] if b == BBOX && n == name))?;
        match c.statistics()? {
            Statistics::Float(s) => if min { s.min_opt() } else { s.max_opt() }.map(|v| f64::from(*v)),
            Statistics::Double(s) => if min { s.min_opt() } else { s.max_opt() }.copied(),
            _ => None,
        }
    };
    !(bound("xmin", true).is_some_and(|v| v > b.x1)
        || bound("xmax", false).is_some_and(|v| v < b.x0)
        || bound("ymin", true).is_some_and(|v| v > b.y1)
        || bound("ymax", false).is_some_and(|v| v < b.y0))
}

/// Fast columnar path for flat Overture types (`Schema::overture_flat_specs`).
/// Returns `Ok(None)` to fall back to `RowIter` if any required leaf column has an unsupported type.
fn read_group_flat(
    schema: &dyn Schema,
    group: &dyn RowGroupReader,
    kind: &str,
    specs: &[&[&str]],
    within: Option<Rect>,
) -> Result<Option<(Vec<Feature>, u64)>> {
    let num_rows = group.metadata().num_rows().max(0) as usize;
    if num_rows == 0 {
        return Ok(Some((vec![], 0)));
    }
    let descr = group.metadata().schema_descr();
    let find_leaf = |path: &[&str]| -> Option<usize> {
        (0..descr.num_columns()).find(|&ci| {
            let col = descr.column(ci);
            let parts = col.path().parts();
            parts.len() == path.len() && parts.iter().zip(path).all(|(a, b)| a == b)
        })
    };
    let Some(geom_ci) = find_leaf(&[GEOMETRY]) else { return Ok(None) };
    if descr.column(geom_ci).max_rep_level() != 0 {
        return Ok(None);
    }

    // Read bbox columns first when filtering by `within`: if no row meets the box, skip decoding
    // geometry and all attribute columns completely.
    let mut keep_mask: Vec<u8> = Vec::new();
    let mut kept_rows = num_rows;
    if let Some(b) = within {
        let bbox_cis = [
            find_leaf(&[BBOX, "xmin"]),
            find_leaf(&[BBOX, "ymin"]),
            find_leaf(&[BBOX, "xmax"]),
            find_leaf(&[BBOX, "ymax"]),
        ];
        if let [Some(c0), Some(c1), Some(c2), Some(c3)] = bbox_cis {
            let (Some(x0c), Some(y0c), Some(x1c), Some(y1c)) = (
                read_flat_col(group, c0, num_rows)?,
                read_flat_col(group, c1, num_rows)?,
                read_flat_col(group, c2, num_rows)?,
                read_flat_col(group, c3, num_rows)?,
            ) else {
                return Ok(None);
            };
            keep_mask = vec![0u8; num_rows];
            kept_rows = 0;
            for r in 0..num_rows {
                let outside = matches!((x0c.f64(r), y0c.f64(r), x1c.f64(r), y1c.f64(r)), (Some(x0), Some(y0), Some(x1), Some(y1)) if x0 > b.x1 || x1 < b.x0 || y0 > b.y1 || y1 < b.y0);
                if !outside {
                    keep_mask[r] = 1;
                    kept_rows += 1;
                }
            }
            if kept_rows == 0 {
                return Ok(Some((vec![], 0)));
            }
        }
    }

    let Some(geom_col) = read_flat_col(group, geom_ci, num_rows)? else { return Ok(None) };
    let mut cols: Vec<FlatCol> = Vec::with_capacity(specs.len());
    for &path in specs {
        match find_leaf(path) {
            Some(ci) => {
                let Some(c) = read_flat_col(group, ci, num_rows)? else { return Ok(None) };
                cols.push(c);
            }
            None => cols.push(FlatCol::Missing),
        }
    }

    let mut out = Vec::with_capacity(kept_rows);
    let mut rows = 0u64;
    for r in 0..num_rows {
        if !keep_mask.is_empty() && keep_mask[r] == 0 {
            continue;
        }
        rows += 1;
        let Some(wkb) = geom_col.bytes(r) else { continue };
        let geoms = crate::vector::sources::gpkg::wkb(wkb)?;
        let draw = match geoms.first() {
            None => continue,
            Some(Geom::Point(_)) => Draw::Point,
            Some(Geom::Line(_)) => Draw::Line,
            Some(Geom::Area(_)) => Draw::Polygon,
        };
        let made = schema.overture_flat(kind, draw, &cols, r);
        if made.len() == 1 && geoms.len() == 1 && made[0].1.is_none() {
            let class = made.into_iter().next().unwrap().0;
            let geom = geoms.into_iter().next().unwrap();
            out.push(Feature { class, geom });
        } else {
            for (class, part) in made {
                out.extend(geoms.iter().filter_map(|g| {
                    let geom = match (part, g) {
                        (Some([a, b]), Geom::Line(l)) => Geom::Line(part_of_line(l, a, b)?),
                        _ => g.clone(),
                    };
                    Some(Feature { class: class.clone(), geom })
                }));
            }
        }
    }
    Ok(Some((out, rows)))
}

/// The features the schema makes of a row group's rows, and the number of rows.
fn read_group(schema: &dyn Schema, file: &SerializedFileReader<PreadFile>, s: &Source, g: usize, within: Option<Rect>) -> Result<(Vec<Feature>, u64)> {
    let group = file.get_row_group(g)?;
    if let Some(kind) = s.kind.as_deref()
        && !schema.overture_needs_size()
        && let Some(specs) = schema.overture_flat_specs(kind)
        && let Some(res) = read_group_flat(schema, group.as_ref(), kind, specs, within)?
    {
        return Ok(res);
    }
    let root = file.metadata().file_metadata().schema();
    let proj_cols = s.kind.as_deref().and_then(|k| schema.overture_columns(k));
    let needs_size = schema.overture_needs_size();
    let fields: Vec<Arc<Type>> = root
        .get_fields()
        .iter()
        .filter(|f| {
            let n = f.name();
            if n == BBOX {
                return within.is_some();
            }
            if n == GEOMETRY {
                return true;
            }
            if n == TYPE {
                return s.kind.is_none();
            }
            if n == THEME {
                return false;
            }
            proj_cols.is_none_or(|cols| cols.contains(&n))
        })
        .cloned()
        .collect();
    let wanted = Type::group_type_builder(root.name()).with_fields(fields).build()?;
    let wanted_fields = wanted.get_fields();
    let bbox_idx = if within.is_some() { wanted_fields.iter().position(|f| f.name() == BBOX) } else { None };
    let geom_idx = wanted_fields.iter().position(|f| f.name() == GEOMETRY).with_context(|| format!("no column `{GEOMETRY}`"))?;
    let type_idx = if s.kind.is_none() { wanted_fields.iter().position(|f| f.name() == TYPE) } else { None };
    let mut out = vec![];
    let mut rows = 0;
    for row in group.get_row_iter(Some(wanted))? {
        let mut columns = row?.into_columns();
        if let (Some(b), Some(bi)) = (within, bbox_idx) {
            let bbox = &columns[bi].1;
            let side = |name| child(bbox, name).and_then(as_f64);
            if let (Some(x0), Some(y0), Some(x1), Some(y1)) = (side("xmin"), side("ymin"), side("xmax"), side("ymax"))
                && (x0 > b.x1 || x1 < b.x0 || y0 > b.y1 || y1 < b.y0)
            {
                continue;
            }
        }
        rows += 1;
        let geom_field = std::mem::replace(&mut columns[geom_idx].1, Field::Null);
        let Field::Bytes(wkb) = geom_field else { continue };
        let geoms = crate::vector::sources::gpkg::wkb(wkb.data())?;
        let own = type_idx.map(|ti| std::mem::replace(&mut columns[ti].1, Field::Null));
        if let Some(bi) = bbox_idx {
            columns[bi].1 = Field::Null;
        }
        let Some(kind) = s.kind.as_deref().or(own.as_ref().and_then(as_str)) else { continue };
        let (draw, size) = match geoms.first() {
            None => continue,
            Some(Geom::Point(_)) => (Draw::Point, 0.0),
            Some(Geom::Line(_)) => (
                Draw::Line,
                if needs_size {
                    geoms.iter().map(|g| if let Geom::Line(l) = g { length_world(l) } else { 0.0 }).sum()
                } else {
                    0.0
                },
            ),
            Some(Geom::Area(ps)) => (Draw::Polygon, if needs_size { area_world(ps).sqrt() } else { 0.0 }),
        };
        let made = schema.overture(&Record { kind, columns: &columns, draw, size });
        for (class, part) in made {
            out.extend(geoms.iter().filter_map(|g| {
                let geom = match (part, g) {
                    (Some([a, b]), Geom::Line(l)) => Geom::Line(part_of_line(l, a, b)?),
                    _ => g.clone(),
                };
                Some(Feature { class: class.clone(), geom })
            }));
        }
    }
    Ok((out, rows))
}

/// A line from `a` to `b`, fractions of its length in degrees (as Protomaps, with JTS, measures
/// it); none when nothing of it is between them.
fn part_of_line(l: &[Pt], a: f64, b: f64) -> Option<Vec<Pt>> {
    let step = |w: &[Pt]| (w[1][0] - w[0][0]).hypot(w[1][1] - w[0][1]);
    let total: f64 = l.windows(2).map(step).sum();
    let (from, to) = (a.max(0.0) * total, b.min(1.0) * total);
    let mut out: Vec<Pt> = vec![];
    let mut add = |p: Pt| {
        if out.last() != Some(&p) {
            out.push(p);
        }
    };
    let mut at = 0.0;
    for w in l.windows(2) {
        let len = step(w);
        let (s, e) = (from.max(at), if b >= 1.0 { at + len } else { to.min(at + len) });
        if len > 0.0 && s < e {
            let on = |d: f64| {
                let t = (d - at) / len;
                [w[0][0] + (w[1][0] - w[0][0]) * t, w[0][1] + (w[1][1] - w[0][1]) * t]
            };
            add(if s <= at { w[0] } else { on(s) });
            add(if e >= at + len { w[1] } else { on(e) });
        }
        at += len;
    }
    (out.len() >= 2).then_some(out)
}

/// A line's length in Web Mercator, the world being 1 by 1.
fn length_world(l: &[Pt]) -> f64 {
    use crate::vector::schemas::openmaptiles::natural_earth::world;
    l.windows(2)
        .map(|w| {
            let (a, b) = (world(w[0]), world(w[1]));
            (a[0] - b[0]).hypot(a[1] - b[1])
        })
        .sum()
}

/// The zoom from which something of this size is at least `px` pixels (of a 256-pixel tile)
/// large, at most `at_most` (Planetiler's `getMinZoomForPixelSize`, clamped).
pub fn zoom_for_size(size: f64, px: f64, at_most: u8) -> u8 {
    if size <= 0.0 {
        return at_most;
    }
    (px / (size * 256.0)).log2().ceil().clamp(0.0, f64::from(at_most)) as u8
}

/// The attribute a column is written as, if there is one of its name.
#[inline]
pub fn key(name: &str) -> Option<&'static str> {
    crate::vector::props::key_id_opt(name).map(|i| crate::vector::props::KEYS[i as usize])
}

/// A value as an attribute's: text, numbers and booleans as they are, nested ones as JSON.
pub fn set(p: &mut Props, key: &'static str, f: &Field, min: u8) {
    match f {
        Field::Null => {}
        Field::Bool(b) => p.set(key, *b, min),
        Field::Str(s) => p.set(key, s.as_str(), min),
        Field::Byte(v) => p.set(key, i64::from(*v), min),
        Field::Short(v) => p.set(key, i64::from(*v), min),
        Field::Int(v) => p.set(key, i64::from(*v), min),
        Field::Long(v) => p.set(key, *v, min),
        Field::Float(v) => p.set(key, f64::from(*v), min),
        Field::Double(v) => p.set(key, *v, min),
        nested => p.set(key, json(nested), min),
    }
}

/// Same as [`set`], appending directly when `key` is known not yet present in `p`.
#[inline]
pub fn set_new(p: &mut Props, key: &'static str, f: &Field, min: u8) {
    match f {
        Field::Null => {}
        Field::Bool(b) => p.push_new(key, *b, min),
        Field::Str(s) => p.push_new(key, s.as_str(), min),
        Field::Byte(v) => p.push_new(key, i64::from(*v), min),
        Field::Short(v) => p.push_new(key, i64::from(*v), min),
        Field::Int(v) => p.push_new(key, i64::from(*v), min),
        Field::Long(v) => p.push_new(key, *v, min),
        Field::Float(v) => p.push_new(key, f64::from(*v), min),
        Field::Double(v) => p.push_new(key, *v, min),
        nested => p.push_new(key, json(nested), min),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn doubles_are_written_as_java_does() {
        for (v, s) in [(1.0, "1.0"), (0.0, "0.0"), (0.77, "0.77"), (0.001, "0.001"), (0.0001, "1.0E-4"), (0.00012, "1.2E-4"), (12345678.0, "1.2345678E7"), (9999999.0, "9999999.0"), (-2.5, "-2.5")] {
            assert_eq!(java_double(v), s);
        }
    }

    #[test]
    fn a_part_of_a_line_keeps_the_points_between() {
        let l = [[0.0, 0.0], [1.0, 0.0], [1.0, 1.0], [1.0, 4.0]];
        assert_eq!(part_of_line(&l, 0.0, 1.0).unwrap(), l);
        assert_eq!(part_of_line(&l, 0.1, 0.5).unwrap(), [[0.5, 0.0], [1.0, 0.0], [1.0, 1.0], [1.0, 1.5]]);
        assert_eq!(part_of_line(&l, 0.0, 0.2).unwrap(), l[..2]);
        assert_eq!(part_of_line(&l, 0.6, 1.0).unwrap(), [[1.0, 2.0], [1.0, 4.0]]);
        assert_eq!(part_of_line(&l, 0.5, 0.5), None);
        assert_eq!(part_of_line(&[[1.0, 1.0], [1.0, 1.0]], 0.0, 0.5), None);
    }

    #[test]
    fn text_is_escaped() {
        let mut s = String::new();
        write_str("a\"b\\c\nd\u{1}é", &mut s);
        assert_eq!(s, "\"a\\\"b\\\\c\\nd\\u0001é\"");
    }

    #[test]
    fn the_zoom_something_is_large_enough_from() {
        // A quarter of the world is 64 pixels at zoom 0.
        assert_eq!(zoom_for_size(0.25, 16.0, 14), 0);
        assert_eq!(zoom_for_size(1.0 / 256.0, 16.0, 14), 4);
        assert_eq!(zoom_for_size(1.0 / 257.0, 16.0, 14), 5);
        assert_eq!(zoom_for_size(0.0, 16.0, 13), 13);
        assert_eq!(zoom_for_size(1e-9, 16.0, 13), 13);
    }
}
