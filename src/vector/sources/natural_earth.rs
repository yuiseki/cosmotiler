//! Natural Earth: the shapefiles in the zip files Natural Earth publishes (`ne_10m_lakes.zip`
//! and so on), read without other libraries: the zip's central directory, deflate, and the
//! `.shp` and `.dbf` of the one shapefile inside.
//!
//! Each schema names the tables it reads ([`Schema::natural_earth_tables`]) and says what each
//! record gives ([`Schema::natural_earth`]); [`read_for`] reads them from a directory.

use std::path::Path;

use anyhow::{Context, Result, bail, ensure};

use crate::vector::geom::{Feature, Geom, Polygon, Pt, Rect, signed_area};
use crate::vector::schema::{Draw, Schema};

/// One record: its attributes (as text, trimmed) and geometry in longitude/latitude: a point,
/// the parts of a line (each a line of its own), or one area; none for a null shape.
#[derive(Debug, Clone)]
pub struct Record {
    pub attrs: Vec<(String, String)>,
    pub geom: Vec<Geom>,
}

/// `N` bytes at `at`, an error beyond the end.
fn bytes<const N: usize>(b: &[u8], at: usize) -> Result<[u8; N]> {
    b.get(at..).and_then(|b| b.first_chunk()).copied().with_context(|| format!("{N} bytes at {at} are beyond the end of {}", b.len()))
}
fn u16le(b: &[u8], i: usize) -> Result<usize> {
    Ok(u16::from_le_bytes(bytes(b, i)?) as usize)
}
fn u32le(b: &[u8], i: usize) -> Result<usize> {
    Ok(u32::from_le_bytes(bytes(b, i)?) as usize)
}
fn i32le(b: &[u8], i: usize) -> Result<i32> {
    Ok(i32::from_le_bytes(bytes(b, i)?))
}
fn f64le(b: &[u8], i: usize) -> Result<f64> {
    Ok(f64::from_le_bytes(bytes(b, i)?))
}

/// The files of a zip archive, by name, uncompressed (stored or deflated entries).
pub fn unzip(zip: &[u8]) -> Result<Vec<(String, Vec<u8>)>> {
    // The end of central directory record is in the last 64 KiB + 22 bytes.
    let from = zip.len().saturating_sub(65_557);
    let eocd = (from..zip.len().saturating_sub(21)).rev().find(|&i| zip[i..i + 4] == [0x50, 0x4b, 0x05, 0x06]).context("not a zip file")?;
    let entries = u16le(zip, eocd + 10)?;
    let mut at = u32le(zip, eocd + 16)?;
    let mut out = Vec::with_capacity(entries);
    for _ in 0..entries {
        if zip.get(at..at + 4) != Some(&[0x50, 0x4b, 0x01, 0x02]) {
            bail!("bad zip central directory");
        }
        let method = u16le(zip, at + 10)?;
        let csize = u32le(zip, at + 20)?;
        let usize_ = u32le(zip, at + 24)?;
        let (n, e, c) = (u16le(zip, at + 28)?, u16le(zip, at + 30)?, u16le(zip, at + 32)?);
        let local = u32le(zip, at + 42)?;
        let name = String::from_utf8_lossy(zip.get(at + 46..at + 46 + n).context("bad zip central directory")?).into_owned();
        at += 46 + n + e + c;
        let data_at = local + 30 + u16le(zip, local + 26)? + u16le(zip, local + 28)?;
        let data = zip.get(data_at..data_at + csize).context("zip entry out of the file")?;
        let bytes = match method {
            0 => data.to_vec(),
            8 => {
                // Deflate makes at most 1032 bytes of one.
                ensure!(usize_ <= (data.len() + 1) * 1032, "zip entry {name}: {usize_} bytes of {}", data.len());
                let mut buf = vec![0u8; usize_];
                let got = libdeflater::Decompressor::new().deflate_decompress(data, &mut buf).map_err(|e| anyhow::anyhow!("inflating {name}: {e:?}"))?;
                buf.truncate(got);
                buf
            }
            m => bail!("zip entry {name}: compression method {m} not supported"),
        };
        out.push((name, bytes));
    }
    Ok(out)
}

/// Text from a `.dbf` field: UTF-8 (Natural Earth's own encoding), else Latin-1; without the
/// spaces or NUL bytes it is padded with (Natural Earth uses both).
fn text(b: &[u8]) -> String {
    let pad = |c: char| c.is_whitespace() || c == '\0';
    match std::str::from_utf8(b) {
        Ok(s) => s.trim_matches(pad).to_string(),
        Err(_) => b.iter().map(|&c| c as char).collect::<String>().trim_matches(pad).to_string(),
    }
}

/// The records of a `.dbf` table: field names (in lower case) and values as text.
pub fn read_dbf(b: &[u8]) -> Result<Vec<Vec<(String, String)>>> {
    if b.len() < 32 {
        bail!("dbf too short");
    }
    let n = u32le(b, 4)?;
    let header = u16le(b, 8)?;
    let len = u16le(b, 10)?;
    let mut fields = vec![];
    let mut at = 32;
    let mut offset = 1; // the deletion flag
    while at + 32 <= header && b.get(at).is_some_and(|&c| c != 0x0d) {
        let field = bytes::<32>(b, at)?;
        // Natural Earth writes some names in capitals (FEATURECLA): all are read in lower case.
        let name = text(field[..11].split(|&c| c == 0).next().unwrap_or_default()).to_ascii_lowercase();
        let width = field[16] as usize;
        fields.push((name, offset, width));
        offset += width;
        at += 32;
    }
    ensure!(offset <= len.max(1), "dbf fields of {offset} bytes in records of {len}");
    // Records of no bytes would be as many as the header likes to say.
    ensure!(len > 0 || n == 0, "dbf records of no bytes");
    let mut out = Vec::with_capacity(n.min(b.len() / len.max(1)));
    for r in 0..n {
        let rec = b.get(header + r * len..header + (r + 1) * len).context("dbf record out of the file")?;
        out.push(fields.iter().map(|(k, o, w)| (k.clone(), text(&rec[*o..*o + *w]))).filter(|(_, v)| !v.is_empty()).collect());
    }
    Ok(out)
}

/// Whether a point is inside a closed ring.
fn inside(p: Pt, ring: &[Pt]) -> bool {
    let mut c = false;
    for w in ring.windows(2) {
        let (a, b) = (w[0], w[1]);
        if (a[1] > p[1]) != (b[1] > p[1]) && p[0] < (b[0] - a[0]) * (p[1] - a[1]) / (b[1] - a[1]) + a[0] {
            c = !c;
        }
    }
    c
}

/// Rings of a shapefile polygon to polygons: clockwise rings are exteriors, the others holes of
/// the exterior they lie in. Exteriors are made counter-clockwise and holes clockwise.
fn polygons(rings: Vec<Vec<Pt>>) -> Vec<Polygon> {
    let mut out: Vec<Polygon> = vec![];
    let mut holes = vec![];
    for r in rings.into_iter().filter(|r| r.len() >= 4) {
        if signed_area(&r) < 0.0 {
            let mut r = r;
            r.reverse();
            out.push((r, vec![]));
        } else {
            holes.push(r);
        }
    }
    for mut h in holes {
        match out.iter().rposition(|(o, _)| inside(h[0], o)) {
            Some(i) => {
                h.reverse();
                out[i].1.push(h);
            }
            // A counter-clockwise ring in no exterior: an exterior written the other way round.
            None => out.push((h, vec![])),
        }
    }
    out
}

/// The geometries of a `.shp` file, one list per record (see [`Record`]).
pub fn read_shp(b: &[u8]) -> Result<Vec<Vec<Geom>>> {
    if b.len() < 100 {
        bail!("shp too short");
    }
    let mut out = vec![];
    let mut at = 100;
    while at + 8 <= b.len() {
        let len = u32::from_be_bytes(bytes(b, at + 4)?) as usize * 2;
        let c = b.get(at + 8..at + 8 + len).context("shp record out of the file")?;
        at += 8 + len;
        let ty = i32le(c, 0)?;
        let g = match ty {
            0 => vec![],
            1 | 11 | 21 => vec![Geom::Point([f64le(c, 4)?, f64le(c, 12)?])],
            3 | 13 | 23 | 5 | 15 | 25 => {
                let parts = u32le(c, 36)?;
                let points = u32le(c, 40)?;
                let pts_at = 44 + 4 * parts;
                ensure!(pts_at + 16 * points <= c.len(), "shp record of {parts} parts and {points} points in {} bytes", c.len());
                let start = |i: usize| if i < parts { u32le(c, 44 + 4 * i) } else { Ok(points) };
                let pt = |i: usize| -> Result<Pt> { Ok([f64le(c, pts_at + 16 * i)?, f64le(c, pts_at + 16 * i + 8)?]) };
                // Parts follow one another: they would else have more points than there are.
                let starts = (0..=parts).map(start).collect::<Result<Vec<_>>>()?;
                ensure!(starts.is_sorted(), "shp parts out of order");
                let rings = starts.windows(2).map(|w| (w[0]..w[1]).map(pt).collect()).collect::<Result<Vec<Vec<Pt>>>>()?;
                if matches!(ty, 3 | 13 | 23) {
                    rings.into_iter().filter(|l| l.len() >= 2).map(Geom::Line).collect()
                } else {
                    let ps = polygons(rings);
                    if ps.is_empty() { vec![] } else { vec![Geom::Area(ps)] }
                }
            }
            _ => vec![],
        };
        out.push(g);
    }
    Ok(out)
}

/// The records of the shapefile in a Natural Earth zip.
pub fn read_zip(zip: &[u8]) -> Result<Vec<Record>> {
    let files = unzip(zip)?;
    let get = |ext: &str| files.iter().find(|(n, _)| n.to_ascii_lowercase().ends_with(ext)).map(|(_, b)| b.as_slice());
    let shp = read_shp(get(".shp").context("no .shp in the zip")?)?;
    let dbf = read_dbf(get(".dbf").context("no .dbf in the zip")?)?;
    if shp.len() != dbf.len() {
        bail!("{} shapes but {} attribute rows", shp.len(), dbf.len());
    }
    Ok(dbf.into_iter().zip(shp).map(|(attrs, geom)| Record { attrs, geom }).collect())
}

fn bbox_of(gs: &[Geom]) -> Option<Rect> {
    let mut r = Rect { x0: f64::MAX, y0: f64::MAX, x1: f64::MIN, y1: f64::MIN };
    let mut add = |p: &Pt| {
        r.x0 = r.x0.min(p[0]);
        r.y0 = r.y0.min(p[1]);
        r.x1 = r.x1.max(p[0]);
        r.y1 = r.y1.max(p[1]);
    };
    for g in gs {
        match g {
            Geom::Point(p) => add(p),
            Geom::Line(l) => l.iter().for_each(&mut add),
            Geom::Lines(ls) => ls.iter().flatten().for_each(&mut add),
            Geom::Area(ps) => ps.iter().flat_map(|(o, _)| o).for_each(&mut add),
        }
    }
    (r.x0 <= r.x1).then_some(r)
}

/// Whether a record's box is outside `within`.
fn outside(geom: &[Geom], within: Option<Rect>) -> bool {
    matches!((within, bbox_of(geom)), (Some(w), Some(b)) if b.x1 < w.x0 || b.x0 > w.x1 || b.y1 < w.y0 || b.y0 > w.y1)
}

/// The features drawn from records, each with what `made` gives for its attributes; with
/// `within`, only records whose box overlaps it.
pub fn draw_records(records: Vec<Record>, within: Option<Rect>, made: &dyn Fn(&[(&str, &str)], &[Geom]) -> crate::vector::schema::Made) -> Vec<Feature> {
    let mut out = vec![];
    for r in records {
        if r.geom.is_empty() || outside(&r.geom, within) {
            continue;
        }
        let tags: Vec<(&str, &str)> = r.attrs.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
        for (class, draw) in made(&tags, &r.geom) {
            let drawn = r.geom.iter().filter(|g| matches!((draw, g), (Draw::Polygon, Geom::Area(_)) | (Draw::Line, Geom::Line(_)) | (Draw::Point, Geom::Point(_))));
            out.extend(crate::vector::geom::one_of(drawn.cloned().collect()).into_iter().map(|geom| Feature { class: class.clone(), geom }));
        }
    }
    out
}

/// Whether a path names a GeoPackage (`.gpkg`) rather than a folder of zipped shapefiles.
pub fn is_gpkg(path: &Path) -> bool {
    path.extension().is_some_and(|e| e.eq_ignore_ascii_case("gpkg"))
}

/// Read the schema's Natural Earth tables from `path`: a folder of `<table>.zip` shapefiles, or
/// a GeoPackage of them all (`natural_earth_vector.gpkg`). The schema keeps what it joins with
/// OpenStreetMap, and the features it draws are returned. With `within` (longitude/latitude: an
/// extract's bounds), only records whose box overlaps it are read, as Planetiler does: a record
/// whole, all parts of a line for one.
pub fn read_for(schema: &dyn Schema, path: &Path, within: Option<Rect>) -> Result<(Vec<Feature>, usize)> {
    let map;
    let db = if is_gpkg(path) {
        let file = std::fs::File::open(path).with_context(|| format!("opening {}", path.display()))?;
        // SAFETY: read only, and the file is not expected to change while it is read.
        map = unsafe { memmap2::Mmap::map(&file)? };
        Some(crate::vector::sources::gpkg::Db::new(&map).with_context(|| format!("in {}", path.display()))?)
    } else {
        None
    };
    let mut out = vec![];
    let mut records = 0;
    for table in schema.natural_earth_tables() {
        let recs = match &db {
            Some(db) => crate::vector::sources::gpkg::records(db, table).with_context(|| format!("reading {table} in {}", path.display()))?,
            None => {
                let zip_path = path.join(format!("{table}.zip"));
                let zip = std::fs::read(&zip_path).with_context(|| format!("reading Natural Earth {}", zip_path.display()))?;
                read_zip(&zip).with_context(|| format!("in {}", zip_path.display()))?
            }
        };
        records += recs.len();
        out.extend(draw_records(recs, within, &|tags, geom| schema.natural_earth(table, tags, geom)));
    }
    Ok((out, records))
}

/// Read land cover polygons (every feature table of a GeoPackage, such as Daylight's) for the
/// schema: the features it draws, and how many records were read.
pub fn read_landcover(schema: &dyn Schema, path: &Path, within: Option<Rect>) -> Result<(Vec<Feature>, usize)> {
    let file = std::fs::File::open(path).with_context(|| format!("opening {}", path.display()))?;
    // SAFETY: read only, and the file is not expected to change while it is read.
    let map = unsafe { memmap2::Mmap::map(&file)? };
    let db = crate::vector::sources::gpkg::Db::new(&map).with_context(|| format!("in {}", path.display()))?;
    let mut out = vec![];
    let mut records = 0;
    for (table, _) in db.feature_tables()? {
        let recs = crate::vector::sources::gpkg::records(&db, &table).with_context(|| format!("reading {table} in {}", path.display()))?;
        records += recs.len();
        out.extend(draw_records(recs, within, &|tags, _| schema.landcover(tags)));
    }
    Ok((out, records))
}

/// A GeoPackage given zipped (`natural_earth_vector.gpkg.zip`), unzipped into `dir` once (again
/// when the zip is newer); a `.gpkg` or a folder is returned as it is.
pub fn unzipped_gpkg(path: &Path, dir: &Path) -> Result<std::path::PathBuf> {
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
    let Some(stem) = name.strip_suffix(".zip").filter(|s| s.to_ascii_lowercase().ends_with(".gpkg")) else {
        return Ok(path.to_path_buf());
    };
    let target = dir.join(stem);
    let newer = |a: &Path, b: &Path| -> bool {
        match (std::fs::metadata(a).and_then(|m| m.modified()), std::fs::metadata(b).and_then(|m| m.modified())) {
            (Ok(x), Ok(y)) => x > y,
            _ => true,
        }
    };
    if target.exists() && !newer(path, &target) {
        return Ok(target);
    }
    let zip = std::fs::read(path).with_context(|| format!("reading {}", path.display()))?;
    let files = unzip(&zip).with_context(|| format!("in {}", path.display()))?;
    let (_, bytes) = files.into_iter().find(|(n, _)| n.to_ascii_lowercase().ends_with(".gpkg")).with_context(|| format!("no .gpkg in {}", path.display()))?;
    std::fs::create_dir_all(dir)?;
    let part = dir.join(format!("{stem}.part"));
    std::fs::write(&part, &bytes)?;
    std::fs::rename(&part, &target)?;
    Ok(target)
}
