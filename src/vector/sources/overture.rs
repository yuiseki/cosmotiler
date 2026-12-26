//! Reading Overture Maps: a folder of its GeoParquet files as a release has them
//! (`theme=base/type=water/*.parquet`), each row given to the schema ([`Schema::overture`]) with
//! its columns, nested ones too, and its geometry (WKB). One file of several types is read too,
//! by its `type` column, as Protomaps' `download-overture.sh` makes one with DuckDB.

use std::fs::File;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{Context, Result, bail};
use parquet::file::metadata::RowGroupMetaData;
use parquet::file::reader::FileReader;
use parquet::file::serialized_reader::SerializedFileReader;
use parquet::file::statistics::Statistics;
use parquet::record::Field;
use parquet::schema::types::Type;
use rayon::prelude::*;

use crate::schema::{Class, Draw, Props, PropsInterner, PropsTable, Schema};
use crate::spill::Spill;
use crate::vector::geom::{Feature, Geom, Pt, Rect, area_world};
use crate::vector::sources::osm::{BlockOut, cut_features_within, intern_and_spill};

/// The columns that are not attributes: the geometry, and the box that finds it.
const GEOMETRY: &str = "geometry";
const BBOX: &str = "bbox";
/// What the folders of a release say, as columns.
const THEME: &str = "theme";
const TYPE: &str = "type";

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
    let mut out = String::new();
    write_json(f, &mut out);
    out
}

fn write_json(f: &Field, out: &mut String) {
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
        Field::Float(v) => out.push_str(&java_double(f64::from(*v))),
        Field::Double(v) => out.push_str(&java_double(*v)),
        // Integers of every width.
        v => out.push_str(&v.to_string()),
    }
}

fn write_str(s: &str, out: &mut String) {
    use std::fmt::Write;
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{8}' => out.push_str("\\b"),
            '\u{c}' => out.push_str("\\f"),
            c if c < ' ' => _ = write!(out, "\\u{:04X}", c as u32),
            c => out.push(c),
        }
    }
    out.push('"');
}

/// A double as Java writes it: `1.0`, `0.001`, `1.0E-4`, `1.2345678E7`.
fn java_double(v: f64) -> String {
    if !v.is_finite() {
        return if v.is_nan() { "\"NaN\"" } else if v > 0.0 { "\"Infinity\"" } else { "\"-Infinity\"" }.to_string();
    }
    if v == 0.0 || (1e-3..1e7).contains(&v.abs()) {
        return format!("{v:?}");
    }
    let s = format!("{v:E}");
    match s.split_once('E') {
        Some((m, e)) if !m.contains('.') => format!("{m}.0E{e}"),
        _ => s,
    }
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
                walk(&e?.path(), out)?;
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

fn open(path: &Path) -> Result<SerializedFileReader<File>> {
    let file = File::open(path).with_context(|| format!("opening {}", path.display()))?;
    SerializedFileReader::new(file).with_context(|| format!("reading {} as Parquet", path.display()))
}

/// Read every file under `path` and cut what the schema makes of its rows into tile pieces of
/// zoom `min` to `max`, spilled to `out`, after `extra`, features from elsewhere (Natural Earth).
/// With `within`, only the rows whose box meets it.
#[allow(clippy::too_many_arguments)]
pub fn read(schema: &dyn Schema, proj: &dyn crate::core::projection::TileProjection, path: &Path, min: u8, max: u8, extra: Vec<Feature>, within: Option<Rect>, out: &mut Spill) -> Result<(PropsTable, Stats)> {
    let mut sources = sources(path)?;
    let wanted = |kind: &str| schema.overture_types().is_none_or(|t| t.contains(&kind));
    sources.retain(|s| s.kind.as_deref().is_none_or(wanted));
    let mut groups: Vec<(&Source, usize)> = vec![];
    let mut unknown = std::collections::BTreeSet::new();
    for s in &sources {
        let file = open(&s.path)?;
        groups.extend((0..file.num_row_groups()).filter(|&g| within.is_none_or(|b| group_meets(file.metadata().row_group(g), b))).map(|g| (s, g)));
        let columns = file.metadata().file_metadata().schema().get_fields();
        if s.kind.is_none() && !columns.iter().any(|c| c.name() == TYPE) {
            bail!("{}: not Overture Maps: neither a folder of its path (type=water) nor a column `{TYPE}` says of what type it is", s.path.display());
        }
        let known = |n: &str| [GEOMETRY, BBOX, THEME, TYPE].contains(&n) || key(n).is_some();
        unknown.extend(columns.iter().map(|c| c.name()).filter(|n| !known(n)).map(|n| s.kind.as_ref().map_or(n.to_string(), |k| format!("{k}.{n}"))));
    }
    if !unknown.is_empty() {
        eprintln!("warning: columns Cosmotiler does not know are left out: {}", unknown.into_iter().collect::<Vec<_>>().join(", "));
    }
    let mut stats = Stats { files: sources.len(), ..Default::default() };
    // Most features have properties of their own: more than fits in memory, for a country.
    let mut interner = PropsInterner::on_disk(out.dir()).context("making the table of properties")?;
    // Tiles of other projections are not left out by a box.
    let tiles = within.filter(|_| proj.faces() == 1).map(|r| [r.x0, r.y0, r.x1, r.y1]);
    let cut = |fs: &[Feature]| -> Vec<BlockOut> {
        fs.par_chunks(512)
            .map(|fs| {
                let mut o = BlockOut::default();
                cut_features_within(schema, proj, fs, min, max, tiles, &mut o);
                o
            })
            .collect()
    };
    for o in cut(&extra) {
        stats.across_faces += o.across_faces;
        intern_and_spill(&mut interner, o.pieces, o.props, out)?;
    }
    drop(extra);
    // As many row groups at a time as there are threads, added in the files' order: the same
    // input gives the same tiles.
    for window in groups.chunks(rayon::current_num_threads().max(1)) {
        let read: Vec<(Vec<BlockOut>, u64)> = window
            .par_iter()
            .map(|(s, g)| {
                let (features, rows) = read_group(schema, s, *g, within).with_context(|| format!("in {}, row group {g}", s.path.display()))?;
                Ok((cut(&features), rows))
            })
            .collect::<Result<_>>()?;
        for (outs, rows) in read {
            stats.rows += rows;
            for o in outs {
                stats.across_faces += o.across_faces;
                intern_and_spill(&mut interner, o.pieces, o.props, out)?;
            }
        }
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

/// The features the schema makes of a row group's rows, and the number of rows.
fn read_group(schema: &dyn Schema, s: &Source, g: usize, within: Option<Rect>) -> Result<(Vec<Feature>, u64)> {
    let file = open(&s.path)?;
    let group = file.get_row_group(g)?;
    let root = file.metadata().file_metadata().schema();
    let fields: Vec<Arc<Type>> = root.get_fields().iter().filter(|f| f.name() != BBOX || within.is_some()).cloned().collect();
    let wanted = Type::group_type_builder(root.name()).with_fields(fields).build()?;
    let mut out = vec![];
    let mut rows = 0;
    for row in group.get_row_iter(Some(wanted))? {
        let mut columns = row?.into_columns();
        let bbox = columns.iter().position(|(n, _)| n == BBOX).map(|at| columns.remove(at).1);
        if let (Some(b), Some(bbox)) = (within, bbox) {
            let side = |name| child(&bbox, name).and_then(as_f64);
            if let (Some(x0), Some(y0), Some(x1), Some(y1)) = (side("xmin"), side("ymin"), side("xmax"), side("ymax"))
                && (x0 > b.x1 || x1 < b.x0 || y0 > b.y1 || y1 < b.y0)
            {
                continue;
            }
        }
        rows += 1;
        let Some(at) = columns.iter().position(|(n, _)| n == GEOMETRY) else { bail!("no column `{GEOMETRY}`") };
        let Field::Bytes(wkb) = columns.remove(at).1 else { continue };
        let geoms = crate::vector::sources::gpkg::wkb(wkb.data())?;
        let own = columns.iter().position(|(n, _)| n == TYPE).map(|at| columns.remove(at).1);
        columns.retain(|(n, _)| n != THEME);
        let Some(kind) = s.kind.as_deref().or(own.as_ref().and_then(as_str)) else { continue };
        let (draw, size) = match geoms.first() {
            None => continue,
            Some(Geom::Point(_)) => (Draw::Point, 0.0),
            Some(Geom::Line(_)) => (Draw::Line, geoms.iter().map(|g| if let Geom::Line(l) = g { length_world(l) } else { 0.0 }).sum()),
            Some(Geom::Area(ps)) => (Draw::Polygon, area_world(ps).sqrt()),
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
pub fn key(name: &str) -> Option<&'static str> {
    crate::vector::props::KEYS.iter().find(|k| **k == name).copied()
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
