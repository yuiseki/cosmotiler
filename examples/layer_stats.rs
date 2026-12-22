//! Count the features of a PMTiles archive of MLT tiles by layer, zoom and the values of the
//! attributes that classify them, and compare two archives side by side.
//!
//! ```sh
//! cargo run --release --example layer_stats -- ours.pmtiles [theirs.pmtiles] [--keys class,subclass]
//! ```
//!
//! With two archives it prints, per layer, the features at each zoom and of each value of the keys,
//! in both, with the ratio of the first to the second: the measure a schema is brought to agree
//! with another tiler's output by (`--zoom z` for one zoom only; `--length` compares lines by their length in pixels, `--area` polygons by their area in square pixels inside the tile). `--parts` counts the parts of multi-geometries one by one, so
//! that tilers that merge features differently can be compared. Archives of MVT tiles (tile
//! type 1, such as Planetiler writes) are read as well as of MLT.

use std::collections::{BTreeMap, HashMap};
use std::io::Read;

use anyhow::{Context, Result, bail};
use mlt_core::geojson::FeatureCollection;
use mlt_core::{Decoder, Parser};

/// Keys whose values classify features in the schemas we compare.
const KEYS: &[&str] = &["class", "subclass", "kind", "admin_level", "brunnel", "rank", "network", "ramp", "oneway", "level", "layer", "maritime", "disputed", "intermittent", "capital", "iso_a2"];

fn varint(b: &[u8], i: &mut usize) -> Result<u64> {
    let mut v = 0u64;
    for s in (0..64).step_by(7) {
        let c = *b.get(*i).context("truncated varint")?;
        *i += 1;
        v |= u64::from(c & 0x7f) << s;
        if c < 0x80 {
            return Ok(v);
        }
    }
    bail!("varint too long")
}

fn inflate(b: &[u8], compression: u8) -> Result<Vec<u8>> {
    Ok(match compression {
        0 | 1 => b.to_vec(),
        2 => {
            let mut out = vec![];
            flate2::read::GzDecoder::new(b).read_to_end(&mut out)?;
            out
        }
        c => bail!("compression {c} is not read here"),
    })
}

/// A feature as both formats are read into: its properties (with `_layer` and `_extent`) and its
/// geometry in tile coordinates.
struct Feat {
    properties: BTreeMap<String, serde_json::Value>,
    geometry: geo_types::Geometry<i32>,
}

/// The features of an MLT tile.
fn read_mlt(raw: &[u8]) -> Result<Vec<Feat>> {
    let mut parser = Parser::default();
    let mut dec = Decoder::default();
    let layers = parser.parse_layers(raw).map_err(|e| anyhow::anyhow!("{e:?}"))?;
    let parsed: Vec<_> = layers.into_iter().map(|l| l.decode_all(&mut dec)).collect::<Result<_, _>>().map_err(|e| anyhow::anyhow!("{e:?}"))?;
    let fc = FeatureCollection::from_layers(parsed, &mut dec).map_err(|e| anyhow::anyhow!("{e:?}"))?;
    Ok(fc.features.into_iter().map(|f| Feat { properties: f.properties, geometry: f.geometry }).collect())
}

/// Protocol buffer fields of a message: (field, wire type, varint or bytes).
fn fields(b: &[u8]) -> Result<Vec<(u64, u8, u64, &[u8])>> {
    let mut out = vec![];
    let mut i = 0;
    while i < b.len() {
        let key = varint(b, &mut i)?;
        let (field, wire) = (key >> 3, (key & 7) as u8);
        match wire {
            0 => out.push((field, 0, varint(b, &mut i)?, &b[0..0])),
            1 => {
                out.push((field, 1, u64::from_le_bytes(b.get(i..i + 8).context("truncated")?.try_into()?), &b[0..0]));
                i += 8;
            }
            2 => {
                let n = varint(b, &mut i)? as usize;
                out.push((field, 2, 0, b.get(i..i + n).context("truncated")?));
                i += n;
            }
            5 => {
                out.push((field, 5, u32::from_le_bytes(b.get(i..i + 4).context("truncated")?.try_into()?) as u64, &b[0..0]));
                i += 4;
            }
            w => bail!("wire type {w} is not read here"),
        }
    }
    Ok(out)
}

fn packed(b: &[u8]) -> Result<Vec<u32>> {
    let mut i = 0;
    let mut out = vec![];
    while i < b.len() {
        out.push(varint(b, &mut i)? as u32);
    }
    Ok(out)
}

/// The geometry of an MVT feature of type 1 (points), 2 (lines) or 3 (polygons).
fn mvt_geometry(ty: u64, cmds: &[u32]) -> geo_types::Geometry<i32> {
    use geo_types::{Coord, LineString, MultiLineString, MultiPoint, MultiPolygon, Point, Polygon};
    let zz = |v: u32| ((v >> 1) as i32) ^ -((v & 1) as i32);
    let (mut x, mut y) = (0i32, 0i32);
    let mut parts: Vec<Vec<Coord<i32>>> = vec![];
    let mut i = 0;
    while i < cmds.len() {
        let (id, count) = (cmds[i] & 7, cmds[i] >> 3);
        i += 1;
        match id {
            1 | 2 => {
                for k in 0..count as usize {
                    let (Some(dx), Some(dy)) = (cmds.get(i + 2 * k), cmds.get(i + 2 * k + 1)) else { break };
                    x += zz(*dx);
                    y += zz(*dy);
                    if id == 1 {
                        parts.push(vec![]);
                    }
                    if let Some(p) = parts.last_mut() {
                        p.push(Coord { x, y });
                    }
                }
                i += 2 * count as usize;
            }
            7 => {
                if let Some(p) = parts.last_mut()
                    && let Some(f) = p.first().copied()
                {
                    p.push(f);
                }
            }
            _ => break,
        }
    }
    match ty {
        1 => {
            let pts: Vec<Point<i32>> = parts.into_iter().flatten().map(Point).collect();
            if pts.len() == 1 { geo_types::Geometry::Point(pts[0]) } else { geo_types::Geometry::MultiPoint(MultiPoint(pts)) }
        }
        2 => {
            let ls: Vec<LineString<i32>> = parts.into_iter().map(LineString).collect();
            if ls.len() == 1 { geo_types::Geometry::LineString(ls.into_iter().next().unwrap()) } else { geo_types::Geometry::MultiLineString(MultiLineString(ls)) }
        }
        _ => {
            // A ring whose area has the sign of the first starts a polygon; others are its holes.
            let area = |r: &[Coord<i32>]| r.windows(2).map(|w| w[0].x as i64 * w[1].y as i64 - w[1].x as i64 * w[0].y as i64).sum::<i64>();
            let mut polys: Vec<(LineString<i32>, Vec<LineString<i32>>)> = vec![];
            let mut sign = 0i64;
            for r in parts {
                let a = area(&r).signum();
                if a == 0 {
                    continue;
                }
                if sign == 0 {
                    sign = a;
                }
                if a == sign || polys.is_empty() {
                    polys.push((LineString(r), vec![]));
                } else {
                    polys.last_mut().unwrap().1.push(LineString(r));
                }
            }
            let ps: Vec<Polygon<i32>> = polys.into_iter().map(|(e, h)| Polygon::new(e, h)).collect();
            if ps.len() == 1 { geo_types::Geometry::Polygon(ps.into_iter().next().unwrap()) } else { geo_types::Geometry::MultiPolygon(MultiPolygon(ps)) }
        }
    }
}

/// The features of an MVT tile.
fn read_mvt(raw: &[u8]) -> Result<Vec<Feat>> {
    use serde_json::Value as V;
    let mut out = vec![];
    for (f, _, _, layer) in fields(raw)? {
        if f != 3 {
            continue;
        }
        let lf = fields(layer)?;
        let name = lf.iter().find(|x| x.0 == 1).map(|x| String::from_utf8_lossy(x.3).into_owned()).unwrap_or_default();
        let extent = lf.iter().find(|x| x.0 == 5).map_or(4096, |x| x.2);
        let keys: Vec<String> = lf.iter().filter(|x| x.0 == 3).map(|x| String::from_utf8_lossy(x.3).into_owned()).collect();
        let mut values = vec![];
        for v in lf.iter().filter(|x| x.0 == 4) {
            let vf = fields(v.3)?;
            let Some(&(k, _, n, b)) = vf.first() else {
                values.push(V::Null);
                continue;
            };
            values.push(match k {
                1 => V::from(String::from_utf8_lossy(b).into_owned()),
                2 => V::from(f32::from_bits(n as u32) as f64),
                3 => V::from(f64::from_bits(n)),
                4 => V::from(n as i64),
                5 => V::from(n),
                6 => V::from(((n >> 1) as i64) ^ -((n & 1) as i64)),
                7 => V::from(n != 0),
                _ => V::Null,
            });
        }
        for feat in lf.iter().filter(|x| x.0 == 2) {
            let ff = fields(feat.3)?;
            let mut properties = BTreeMap::new();
            properties.insert("_layer".to_string(), V::from(name.clone()));
            properties.insert("_extent".to_string(), V::from(extent));
            let (mut ty, mut cmds) = (0, vec![]);
            for (k, _, n, b) in ff {
                match k {
                    2 => {
                        for t in packed(b)?.chunks(2) {
                            if let [ki, vi] = t
                                && let (Some(key), Some(val)) = (keys.get(*ki as usize), values.get(*vi as usize))
                            {
                                properties.insert(key.clone(), val.clone());
                            }
                        }
                    }
                    3 => ty = n,
                    4 => cmds = packed(b)?,
                    _ => {}
                }
            }
            out.push(Feat { properties, geometry: mvt_geometry(ty, &cmds) });
        }
    }
    Ok(out)
}

fn zoom_of(id: u64) -> u8 {
    let (mut z, mut acc) = (0u8, 0u64);
    while acc + (1u64 << (2 * z)) <= id {
        acc += 1u64 << (2 * z);
        z += 1;
    }
    z
}

/// A PMTiles tile id's (z, x, y): Hilbert order within each zoom.
fn zxy(id: u64) -> (u8, u64, u64) {
    let z = zoom_of(id);
    let base: u64 = (0..z).map(|k| 1u64 << (2 * k)).sum();
    let (n, mut t) = (1u64 << z, id - base);
    let (mut x, mut y) = (0u64, 0u64);
    let mut s = 1u64;
    while s < n {
        let rx = 1 & (t / 2);
        let ry = 1 & (t ^ rx);
        if ry == 0 {
            if rx == 1 {
                x = s - 1 - x;
                y = s - 1 - y;
            }
            std::mem::swap(&mut x, &mut y);
        }
        x += s * rx;
        y += s * ry;
        t /= 4;
        s *= 2;
    }
    (z, x, y)
}

/// Every tile of the archive: (tile id, offset, length).
fn tile_ids(b: &[u8]) -> Result<Vec<(u64, u64, u64)>> {
    let mut out = vec![];
    walk(b, &mut |id, off, len| out.push((id, off, len)))?;
    Ok(out)
}

/// Every tile of the archive: (zoom, offset, length), one per tile id.
fn tiles(b: &[u8]) -> Result<(Vec<(u8, u64, u64)>, u8, u64, bool)> {
    let mut out = vec![];
    walk(b, &mut |id, off, len| out.push((zoom_of(id), off, len)))?;
    Ok((out, b[98], u64::from_le_bytes(b[56..64].try_into().unwrap()), b[99] == 1))
}

fn walk(b: &[u8], each: &mut dyn FnMut(u64, u64, u64)) -> Result<()> {
    if &b[..7] != b"PMTiles" || b[7] != 3 {
        bail!("not a PMTiles v3 archive");
    }
    let u = |o: usize| u64::from_le_bytes(b[o..o + 8].try_into().unwrap());
    let (root, root_len, leaf) = (u(8), u(16), u(40));
    let internal = b[97];
    let mut stack = vec![(root, root_len)];
    let mut first = true;
    while let Some((off, len)) = stack.pop() {
        let base = if first { 0 } else { leaf };
        first = false;
        let d = inflate(&b[(base + off) as usize..(base + off + len) as usize], internal)?;
        let mut i = 0;
        let n = varint(&d, &mut i)? as usize;
        let mut ids = Vec::with_capacity(n);
        let mut last = 0;
        for _ in 0..n {
            last += varint(&d, &mut i)?;
            ids.push(last);
        }
        let runs: Vec<u64> = (0..n).map(|_| varint(&d, &mut i)).collect::<Result<_>>()?;
        let lens: Vec<u64> = (0..n).map(|_| varint(&d, &mut i)).collect::<Result<_>>()?;
        let mut offs = Vec::with_capacity(n);
        for k in 0..n {
            let v = varint(&d, &mut i)?;
            offs.push(if v == 0 && k > 0 { offs[k - 1] + lens[k - 1] } else { v.saturating_sub(1) });
        }
        for k in 0..n {
            if runs[k] == 0 {
                stack.push((offs[k], lens[k]));
            } else {
                for r in 0..runs[k] {
                    each(ids[k] + r, offs[k], lens[k]);
                }
            }
        }
    }
    Ok(())
}

/// The area of a ring cut to the square from 0 to `e` (not cut when `e` is `f64::MAX`).
fn ring_area_within(r: &geo_types::LineString<i32>, e: f64) -> f64 {
    let mut pts: Vec<[f64; 2]> = r.0.iter().map(|c| [c.x as f64, c.y as f64]).collect();
    if pts.first() == pts.last() {
        pts.pop();
    }
    if e != f64::MAX {
        // Sutherland-Hodgman against each side of the tile.
        for (axis, bound, keep_below) in [(0, 0.0, false), (0, e, true), (1, 0.0, false), (1, e, true)] {
            let inside = |p: &[f64; 2]| if keep_below { p[axis] <= bound } else { p[axis] >= bound };
            let mut out = Vec::with_capacity(pts.len() + 4);
            for i in 0..pts.len() {
                let (a, b) = (pts[i], pts[(i + 1) % pts.len()]);
                if inside(&a) {
                    out.push(a);
                }
                if inside(&a) != inside(&b) {
                    let t = (bound - a[axis]) / (b[axis] - a[axis]);
                    out.push([a[0] + t * (b[0] - a[0]), a[1] + t * (b[1] - a[1])]);
                }
            }
            pts = out;
        }
    }
    let n = pts.len();
    ((0..n).map(|i| pts[i][0] * pts[(i + 1) % n][1] - pts[(i + 1) % n][0] * pts[i][1]).sum::<f64>() / 2.0).abs()
}

#[derive(Default)]
struct Stats {
    /// layer -> zoom -> features
    by_zoom: BTreeMap<String, BTreeMap<u8, u64>>,
    /// layer -> "key=value" -> features, all zooms
    by_value: BTreeMap<String, BTreeMap<String, u64>>,
}

fn stats(path: &str, keys: &[String], parts: bool, buffer: bool, zoom: Option<u8>, length: bool, area: bool) -> Result<Stats> {
    let b = std::fs::read(path).with_context(|| format!("reading {path}"))?;
    let (ts, comp, data, mvt) = tiles(&b)?;
    let mut decoded: HashMap<u64, Vec<Feat>> = HashMap::new();
    let mut s = Stats::default();
    for (z, off, len) in ts {
        if zoom.is_some_and(|only| only as u64 != z as u64) {
            continue;
        }
        // Repeated tiles (sea, land) are small: only those are kept, so that a country's archive
        // fits in memory.
        let fresh;
        let feats = match decoded.get(&off) {
            Some(fs) => fs,
            None => {
                let raw = inflate(&b[(data + off) as usize..(data + off + len) as usize], comp)?;
                let fs = if mvt { read_mvt(&raw)? } else { read_mlt(&raw)? };
                if len <= 4096 {
                    decoded.entry(off).or_insert(fs)
                } else {
                    fresh = fs;
                    &fresh
                }
            }
        };
        for f in feats {
            let layer = f.properties.get("_layer").and_then(|v| v.as_str()).unwrap_or("?").to_string();
            let extent = f.properties.get("_extent").and_then(|v| v.as_f64()).unwrap_or(4096.0) as i32;
            // Whether a part's bounding box overlaps the tile itself.
            let inside = |cs: &mut dyn Iterator<Item = geo_types::Coord<i32>>| {
                if buffer {
                    return true;
                }
                let (mut x0, mut y0, mut x1, mut y1) = (i32::MAX, i32::MAX, i32::MIN, i32::MIN);
                for c in cs {
                    (x0, y0, x1, y1) = (x0.min(c.x), y0.min(c.y), x1.max(c.x), y1.max(c.y));
                }
                if x0 == x1 && y0 == y1 {
                    return (0..extent).contains(&x0) && (0..extent).contains(&y0);
                }
                x1 > 0 && x0 < extent && y1 > 0 && y0 < extent
            };
            use geo_types::Geometry as G;
            let counted: Vec<bool> = match &f.geometry {
                G::Point(p) => vec![inside(&mut std::iter::once(p.0))],
                G::MultiPoint(m) => m.0.iter().map(|p| inside(&mut std::iter::once(p.0))).collect(),
                G::LineString(l) => vec![inside(&mut l.0.iter().copied())],
                G::MultiLineString(m) => m.0.iter().map(|l| inside(&mut l.0.iter().copied())).collect(),
                G::Polygon(p) => vec![inside(&mut p.exterior().0.iter().copied())],
                G::MultiPolygon(m) => m.0.iter().map(|p| inside(&mut p.exterior().0.iter().copied())).collect(),
                _ => vec![true],
            };
            let k = counted.iter().filter(|c| **c).count() as u64;
            if k == 0 {
                continue;
            }
            // With --length, lines count by their length in pixels inside the tile (each segment
            // by its middle), and other geometries not at all.
            let seg_px = |l: &geo_types::LineString<i32>| -> f64 {
                l.0.windows(2)
                    .filter(|w| {
                        let (mx, my) = ((w[0].x + w[1].x) / 2, (w[0].y + w[1].y) / 2);
                        buffer || ((0..extent).contains(&mx) && (0..extent).contains(&my))
                    })
                    .map(|w| (((w[1].x - w[0].x) as f64).powi(2) + ((w[1].y - w[0].y) as f64).powi(2)).sqrt() * 256.0 / extent as f64)
                    .sum()
            };
            // With --area, polygons count by their area in square pixels inside the tile (holes
            // taken off), and other geometries not at all.
            let poly_px2 = |p: &geo_types::Polygon<i32>| -> f64 {
                let e = extent as f64;
                let ring = |r: &geo_types::LineString<i32>| ring_area_within(r, if buffer { f64::MAX } else { e }) * (256.0 / e).powi(2);
                (ring(p.exterior()) - p.interiors().iter().map(ring).sum::<f64>()).max(0.0)
            };
            let n = if area {
                match &f.geometry {
                    G::Polygon(p) => poly_px2(p).round() as u64,
                    G::MultiPolygon(m) => m.0.iter().map(poly_px2).sum::<f64>().round() as u64,
                    _ => continue,
                }
            } else if length {
                match &f.geometry {
                    G::LineString(l) => seg_px(l).round() as u64,
                    G::MultiLineString(m) => m.0.iter().map(seg_px).sum::<f64>().round() as u64,
                    _ => continue,
                }
            } else if parts {
                k
            } else {
                1
            };
            *s.by_zoom.entry(layer.clone()).or_default().entry(z).or_default() += n;
            let vals = s.by_value.entry(layer).or_default();
            for k in keys {
                if let Some(v) = f.properties.get(k.as_str()) {
                    let v = v.as_str().map(str::to_string).unwrap_or_else(|| v.to_string());
                    *vals.entry(format!("{k}={v}")).or_default() += n;
                }
            }
        }
    }
    Ok(s)
}

/// Print a tile's features of a layer: the attributes asked for, and each part's points, ends
/// and length in pixels.
fn dump(path: &str, z: u8, x: u64, y: u64, layer: &str, keys: &[String]) -> Result<()> {
    let b = std::fs::read(path).with_context(|| format!("reading {path}"))?;
    let data = u64::from_le_bytes(b[56..64].try_into().unwrap());
    let (comp, mvt) = (b[98], b[99] == 1);
    let Some((_, off, len)) = tile_ids(&b)?.into_iter().find(|t| zxy(t.0) == (z, x, y)) else {
        println!("{path}: no tile {z}/{x}/{y}");
        return Ok(());
    };
    let raw = inflate(&b[(data + off) as usize..(data + off + len) as usize], comp)?;
    let fs = if mvt { read_mvt(&raw)? } else { read_mlt(&raw)? };
    println!("== {path} {z}/{x}/{y}");
    for f in fs.iter().filter(|f| f.properties.get("_layer").and_then(|v| v.as_str()) == Some(layer)) {
        let attrs: Vec<String> = keys.iter().filter_map(|k| f.properties.get(k.as_str()).map(|v| format!("{k}={v}"))).collect();
        let extent = f.properties.get("_extent").and_then(|v| v.as_f64()).unwrap_or(4096.0);
        let parts: Vec<Vec<geo_types::Coord<i32>>> = match &f.geometry {
            geo_types::Geometry::LineString(l) => vec![l.0.clone()],
            geo_types::Geometry::MultiLineString(m) => m.0.iter().map(|l| l.0.clone()).collect(),
            geo_types::Geometry::Polygon(p) => vec![p.exterior().0.clone()],
            geo_types::Geometry::MultiPolygon(m) => m.0.iter().map(|p| p.exterior().0.clone()).collect(),
            _ => vec![],
        };
        println!("{} ({} parts)", attrs.join(" "), parts.len());
        for p in parts {
            let s = 4096.0 / extent;
            let px: f64 = p.windows(2).map(|w| (((w[1].x - w[0].x) as f64).powi(2) + ((w[1].y - w[0].y) as f64).powi(2)).sqrt()).sum::<f64>() * 256.0 / extent;
            let (a, e) = (p[0], p[p.len() - 1]);
            println!("   {} pts, {:.1} px, ({:.0},{:.0}) .. ({:.0},{:.0})", p.len(), px, a.x as f64 * s, a.y as f64 * s, e.x as f64 * s, e.y as f64 * s);
        }
    }
    Ok(())
}

fn ratio(a: u64, b: u64) -> String {
    if b == 0 { if a == 0 { "".into() } else { "new".into() } } else { format!("{:.2}", a as f64 / b as f64) }
}

fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut keys: Vec<String> = KEYS.iter().map(|s| s.to_string()).collect();
    let mut files = vec![];
    let mut parts = false;
    let mut buffer = false;
    let mut zoom: Option<u8> = None;
    let mut length = false;
    let mut area = false;
    let mut dump_at: Option<(u8, u64, u64, String)> = None;
    let mut i = 0;
    while i < args.len() {
        if args[i] == "--parts" {
            parts = true;
        } else if args[i] == "--with-buffer" {
            buffer = true;
        } else if args[i] == "--area" {
            area = true;
        } else if args[i] == "--length" {
            length = true;
        } else if args[i] == "--zoom" {
            zoom = Some(args.get(i + 1).context("--zoom z")?.parse()?);
            i += 1;
        } else if args[i] == "--dump" {
            // --dump z/x/y/layer: print that tile's features of the layer.
            let v: Vec<String> = args.get(i + 1).context("--dump z/x/y/layer")?.split('/').map(str::to_string).collect();
            let [z, x, y, l] = v.as_slice() else { bail!("--dump z/x/y/layer") };
            dump_at = Some((z.parse()?, x.parse()?, y.parse()?, l.clone()));
            i += 1;
        } else if args[i] == "--keys" {
            keys = args.get(i + 1).context("--keys a,b")?.split(',').map(str::to_string).collect();
            i += 1;
        } else {
            files.push(args[i].clone());
        }
        i += 1;
    }
    if let Some((z, x, y, l)) = dump_at {
        for f in &files {
            dump(f, z, x, y, &l, &keys)?;
        }
        return Ok(());
    }
    let a = stats(files.first().context("usage: layer_stats a.pmtiles [b.pmtiles] [--keys k1,k2] [--parts] [--with-buffer] [--zoom z] [--length] [--area]")?, &keys, parts, buffer, zoom, length, area)?;
    let b = match files.get(1) {
        Some(p) => stats(p, &keys, parts, buffer, zoom, length, area)?,
        None => Stats::default(),
    };
    let layers: std::collections::BTreeSet<&String> = a.by_zoom.keys().chain(b.by_zoom.keys()).collect();
    let empty = BTreeMap::new();
    let empty_v = BTreeMap::new();
    println!("{:<44} {:>10} {:>10} {:>6}", "layer / zoom / value", "a", "b", "a/b");
    for l in layers {
        let (za, zb) = (a.by_zoom.get(l).unwrap_or(&empty), b.by_zoom.get(l).unwrap_or(&empty));
        let (ta, tb): (u64, u64) = (za.values().sum(), zb.values().sum());
        println!("{:<44} {:>10} {:>10} {:>6}", l, ta, tb, ratio(ta, tb));
        let zs: std::collections::BTreeSet<&u8> = za.keys().chain(zb.keys()).collect();
        for z in zs {
            let (x, y) = (*za.get(z).unwrap_or(&0), *zb.get(z).unwrap_or(&0));
            println!("  z{:<41} {:>10} {:>10} {:>6}", z, x, y, ratio(x, y));
        }
        let (va, vb) = (a.by_value.get(l).unwrap_or(&empty_v), b.by_value.get(l).unwrap_or(&empty_v));
        let vs: std::collections::BTreeSet<&String> = va.keys().chain(vb.keys()).collect();
        for v in vs {
            let (x, y) = (*va.get(v).unwrap_or(&0), *vb.get(v).unwrap_or(&0));
            println!("  {:<42} {:>10} {:>10} {:>6}", v, x, y, ratio(x, y));
        }
    }
    Ok(())
}
