//! The command on a town of many alike objects (tests/fixtures/make_apart_town.py) against what
//! Planetiler makes of the same file: which features a tile joins, which it leaves out as too
//! small, how large they are and of how many points, by layer, attributes and zoom. It guards the whole way from the
//! PBF to the archive, whatever is made faster between.
//!
//! tests/fixtures/apart-town.tsv is of Planetiler's own archives (0.12.0 `custom` with
//! shortbread.yml, 0.12.0 with its OpenMapTiles profile, and protomaps/basemaps 42ffaaa with
//! 0.10.2; `--tile-format=mlt`). With shortbread.pmtiles, openmaptiles.pmtiles and
//! protomaps.pmtiles in a folder, write it again with
//! `APART_TOWN=folder cargo test --test apart_town -- --ignored`.

use std::collections::BTreeMap;
use std::io::Read;
use std::path::Path;

use mlt_core::geojson::FeatureCollection;
use mlt_core::{Decoder, Parser};
use serde_json::Value;

const TSV: &str = "tests/fixtures/apart-town.tsv";

/// The layers drawn from the file alone, and the zooms compared: below, both leave nearly
/// everything out.
const SCHEMAS: [(&str, u8, &[&str]); 3] = [
    ("shortbread", 14, &["addresses", "bridges", "buildings", "land", "pois", "sites", "street_labels", "streets", "water_lines", "water_polygons"]),
    ("openmaptiles", 14, &["aeroway", "building", "housenumber", "landcover", "landuse", "park", "poi", "transportation", "water", "waterway"]),
    ("protomaps", 15, &["buildings", "landuse", "pois", "roads", "water"]),
];
const FROM_ZOOM: u8 = 9;

/// The attributes features are told apart by here.
const KEYS: [&str; 11] = ["housenumber", "kind", "kind_detail", "class", "subclass", "height", "min_height", "render_height", "colour", "oneway", "layer"];

/// Features, their parts and points, and their length or area in pixels of a 256-pixel tile.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
struct Seen {
    features: usize,
    parts: usize,
    points: usize,
    size: f64,
}

type Table = BTreeMap<(String, u8, String, String), Seen>;

fn gunzip(b: &[u8]) -> Vec<u8> {
    let mut out = vec![];
    flate2::read::GzDecoder::new(b).read_to_end(&mut out).unwrap();
    out
}

/// The tiles of a small archive (its directory all in the root), as (zoom, bytes).
fn tiles(path: &Path) -> Vec<(u8, Vec<u8>)> {
    let b = std::fs::read(path).unwrap();
    let u = |i: usize| u64::from_le_bytes(b[8 + i * 8..16 + i * 8].try_into().unwrap()) as usize;
    let dir = gunzip(&b[u(0)..u(0) + u(1)]);
    let mut at = 0;
    let mut var = || {
        let (mut v, mut s) = (0u64, 0);
        loop {
            let c = dir[at];
            at += 1;
            v |= u64::from(c & 127) << s;
            s += 7;
            if c < 128 {
                return v;
            }
        }
    };
    let n = var() as usize;
    let mut column = || (0..n).map(|_| var()).collect::<Vec<u64>>();
    let (ids, runs, lengths, offsets) = (column(), column(), column(), column());
    let (mut id, mut end, mut out) = (0, 0, vec![]);
    for i in 0..n {
        id += ids[i];
        assert!(runs[i] > 0, "a leaf directory");
        let from = if offsets[i] == 0 { end } else { offsets[i] as usize - 1 };
        end = from + lengths[i] as usize;
        let data = gunzip(&b[u(6) + from..u(6) + end]);
        for k in 0..runs[i] {
            // Tile ids count the tiles of the zooms below first: (4^z - 1) / 3 of them.
            let z = (0..32u8).rev().find(|&z| ((1u64 << (2 * z)) - 1) / 3 <= id + k).unwrap();
            out.push((z, data.clone()));
        }
    }
    out
}

fn points(v: &Value) -> Vec<[f64; 2]> {
    v.as_array().unwrap().iter().map(|p| [p[0].as_f64().unwrap() / 16.0, p[1].as_f64().unwrap() / 16.0]).collect()
}

/// How many polygons of a tile's features cross or touch themselves.
fn crossed(features: &[Value]) -> usize {
    let ring = |r: &Value| r.as_array().unwrap().iter().map(|p| [p[0].as_i64().unwrap() as i32, p[1].as_i64().unwrap() as i32]).collect::<Vec<_>>();
    let polygon = |p: &Value| !cosmotiler::vector::validity::is_plain(&p.as_array().unwrap().iter().map(ring).collect::<Vec<_>>());
    features
        .iter()
        .map(|f| match (f["geometry"]["type"].as_str().unwrap(), &f["geometry"]["coordinates"]) {
            ("Polygon", c) => polygon(c) as usize,
            ("MultiPolygon", c) => c.as_array().unwrap().iter().filter(|p| polygon(p)).count(),
            _ => 0,
        })
        .sum()
}

/// The points of any geometry's coordinates.
fn count(c: &Value) -> usize {
    let c = c.as_array().unwrap();
    if c[0].is_array() { c.iter().map(count).sum() } else { 1 }
}

fn length(l: &Value) -> f64 {
    points(l).windows(2).map(|w| (w[0][0] - w[1][0]).hypot(w[0][1] - w[1][1])).sum()
}

fn area(polygon: &Value) -> f64 {
    let ring = |r: &Value| points(r).windows(2).map(|w| w[0][0] * w[1][1] - w[1][0] * w[0][1]).sum::<f64>().abs() / 2.0;
    let rings = polygon.as_array().unwrap();
    ring(&rings[0]) - rings[1..].iter().map(ring).sum::<f64>()
}

fn seen(schema: &str, layers: &[&str], archive: &Path) -> Table {
    let mut table = Table::new();
    for (z, tile) in tiles(archive).into_iter().filter(|(z, _)| *z >= FROM_ZOOM) {
        let (mut parser, mut dec) = (Parser::default(), Decoder::default());
        let parsed: Vec<_> = parser.parse_layers(&tile).unwrap().into_iter().map(|l| l.decode_all(&mut dec).unwrap()).collect();
        let all = serde_json::to_value(FeatureCollection::from_layers(parsed, &mut dec).unwrap()).unwrap();
        assert_eq!(crossed(all["features"].as_array().unwrap()), 0, "{schema}: polygons that cross themselves at zoom {z} of {}", archive.display());
        for f in all["features"].as_array().unwrap() {
            let p = &f["properties"];
            let layer = p["_layer"].as_str().unwrap();
            if !layers.contains(&layer) {
                continue;
            }
            let value = |v: &Value| match v {
                Value::Number(n) => format!("{}", n.as_f64().unwrap()),
                Value::String(s) => s.clone(),
                other => other.to_string(),
            };
            let attrs: Vec<String> = KEYS.iter().filter(|k| !p[**k].is_null()).map(|k| format!("{k}={}", value(&p[*k]))).collect();
            let s = table.entry((schema.into(), z, layer.into(), attrs.join(","))).or_default();
            let c = &f["geometry"]["coordinates"];
            let many = |of: fn(&Value) -> f64| (c.as_array().unwrap().len(), c.as_array().unwrap().iter().map(of).sum());
            let (parts, size) = match f["geometry"]["type"].as_str().unwrap() {
                "Point" => (1, 0.0),
                "MultiPoint" => (c.as_array().unwrap().len(), 0.0),
                "LineString" => (1, length(c)),
                "MultiLineString" => many(length),
                "Polygon" => (1, area(c)),
                "MultiPolygon" => many(area),
                other => panic!("{other}"),
            };
            s.features += 1;
            s.parts += parts;
            s.points += count(c);
            s.size += size;
        }
    }
    table
}

fn made_by_planetiler() -> Table {
    let text = std::fs::read_to_string(TSV).unwrap();
    text.lines()
        .skip(1)
        .map(|l| {
            let c: Vec<&str> = l.split('\t').collect();
            let s = Seen { features: c[4].parse().unwrap(), parts: c[5].parse().unwrap(), points: c[6].parse().unwrap(), size: c[7].parse().unwrap() };
            ((c[0].into(), c[1].parse().unwrap(), c[2].into(), c[3].into()), s)
        })
        .collect()
}

#[test]
#[ignore = "writes the fixture from Planetiler's archives"]
fn write_what_planetiler_makes() {
    let dir = std::env::var("APART_TOWN").expect("APART_TOWN: the folder of Planetiler's archives");
    let mut out = String::from("schema\tzoom\tlayer\tattributes\tfeatures\tparts\tpoints\tsize\n");
    for (schema, _, layers) in SCHEMAS {
        for ((s, z, layer, attrs), n) in seen(schema, layers, &Path::new(&dir).join(format!("{schema}.pmtiles"))) {
            out += &format!("{s}\t{z}\t{layer}\t{attrs}\t{}\t{}\t{}\t{:.2}\n", n.features, n.parts, n.points, n.size);
        }
    }
    std::fs::write(TSV, out).unwrap();
}

fn compare(schema: &str) {
    let (_, max, layers) = SCHEMAS.into_iter().find(|s| s.0 == schema).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let archive = dir.path().join("town.pmtiles");
    let none = ["--natural-earth", "none", "--landcover", "none", "--qrank", "none", "--water-polygons", "none", "--lake-centerlines", "none"];
    let read = |s: &str| match s {
        "protomaps" => 0..8,
        "openmaptiles" => 0..10,
        _ => 6..8,
    };
    let none: Vec<&str> = if schema == "openmaptiles" { [&none[..2], &none[6..]].concat() } else { none[read(schema)].to_vec() };
    let o = std::process::Command::new(env!("CARGO_BIN_EXE_cosmotiler"))
        .args(["vector", "tests/fixtures/apart-town.osm.pbf"])
        .arg(&archive)
        .args(["--schema", schema, "--projection", "mercator", "--min-zoom", "0", "--max-zoom", &max.to_string(), "--cache"])
        .arg(dir.path().join("cache"))
        .args(none)
        .output()
        .unwrap();
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    let ours = seen(schema, layers, &archive);
    let theirs: Table = made_by_planetiler().into_iter().filter(|(k, _)| k.0 == schema).collect();
    let mut wrong = vec![];
    let keys: std::collections::BTreeSet<_> = ours.keys().chain(theirs.keys()).collect();
    for k in keys {
        let (a, b) = (theirs.get(k).copied().unwrap_or_default(), ours.get(k).copied().unwrap_or_default());
        // Which points stay is close at some, and Planetiler keeps nodes less precisely; sizes differ
        // by rounding.
        if (a.features, a.parts) != (b.features, b.parts) || a.points.abs_diff(b.points) > a.points / 8 + 2 || (a.size - b.size).abs() > 0.02 * a.size + 1.0 {
            wrong.push(format!("z{} {} [{}]: Planetiler {a:?}, here {b:?}", k.1, k.2, k.3));
        }
    }
    assert!(wrong.is_empty(), "{schema}: {} of {} differ\n{}", wrong.len(), theirs.len(), wrong.join("\n"));
}

#[test]
fn shortbread_makes_the_features_planetiler_makes() {
    compare("shortbread");
}

#[test]
fn openmaptiles_makes_the_features_planetiler_makes() {
    compare("openmaptiles");
}

#[test]
fn protomaps_makes_the_features_planetiler_makes() {
    compare("protomaps");
}

/// A strip 2 to 11 m wide that bends for 3 km: rounded, its two sides meet at most zooms.
#[test]
fn a_thin_crooked_area_does_not_cross_itself() {
    let dir = tempfile::tempdir().unwrap();
    let at = |i: usize, off: f64| {
        let i = i as f64;
        [10.03 + i * 0.0001, 50.035 + (i / 5.0).sin() * 0.0006 + (i * 2.3).sin() * 0.00004 + off]
    };
    let mut ring: Vec<[f64; 2]> = (0..420).map(|i| at(i, 0.0)).chain((0..420).rev().map(|i| at(i, 0.00006 + (i as f64 * 1.7).sin() * 0.00004))).collect();
    ring.push(ring[0]);
    let input = dir.path().join("strip.geojson");
    std::fs::write(&input, serde_json::json!({"type": "FeatureCollection", "features": [{"type": "Feature", "properties": {"kind": "forest"}, "geometry": {"type": "Polygon", "coordinates": [ring]}}]}).to_string()).unwrap();
    let archive = dir.path().join("strip.pmtiles");
    let o = std::process::Command::new(env!("CARGO_BIN_EXE_cosmotiler"))
        .arg(&input)
        .arg(&archive)
        .args(["--schema", "shortbread", "--layer", "land", "--projection", "mercator", "--min-zoom", "8", "--max-zoom", "14"])
        .output()
        .unwrap();
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    let zooms: std::collections::BTreeSet<u8> = seen("shortbread", &["land"], &archive).keys().map(|k| k.1).collect();
    assert!(zooms.contains(&12) && zooms.contains(&14), "{zooms:?}");
}
