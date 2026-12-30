//! `hpxd` elevation tiles against the reference encoder of the EqualTiles repository, and as a
//! whole bundle read back by HPXD.md.

use std::collections::HashMap;
use std::path::Path;

use cosmotiler::raster::hpxd::{self, Options, Version};

const W: u32 = 32;

/// The field of the fixture's maker: slopes, cliffs of up to 20 km, flat ground, and holes.
fn field(k: u64, holes: bool) -> Vec<f32> {
    // JavaScript's numbers: the product is rounded to 53 bits before the remainder.
    let mut s = (12345 + k) as f64;
    (0..W * W)
        .map(|i| {
            let (x, y) = ((i % W) as f64, (i / W) as f64);
            s = (s * 1_103_515_245.0 + 12_345.0) % 2_147_483_648.0;
            let mut v = (x * x * (k + 3) as f64 - y * y * 5.0 + x * y * 2.0 + s % 97.0) / 4.0;
            if x > 20.0 && y < 10.0 {
                v += s % 20_000.0;
            }
            if x < 6.0 && y > 20.0 {
                v = 12.0;
            }
            if holes && (i * 7919 % 13 == 0 || (x < 5.0 && y < 5.0)) { f32::NAN } else { v as f32 }
        })
        .collect()
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|b| format!("{b:02x}")).collect()
}

#[test]
fn tiles_are_the_bytes_of_the_reference_encoder() {
    let mut rows = 0;
    for line in include_str!("fixtures/hpxd.tsv").lines().filter(|l| !l.starts_with('#')) {
        let f: Vec<&str> = line.split('\t').collect();
        let n = |i: usize| f[i].parse::<i32>().unwrap();
        let o = Options { version: if n(0) == 3 { Version::V3 } else { Version::V4 }, exponent: n(2) as i8, gap: n(3) as u8, tolerance: n(4) as u8 };
        let holes = n(1) == 1;
        let (root, decoded) = hpxd::encode(&field(0, holes), None, W, &o).unwrap().unwrap();
        assert_eq!(hex(&root), f[6], "root {:?}", &f[..6]);
        let p = hpxd::predict(&decoded, n(5) as u32, o.gap, W, o.step_m());
        let source = field(1, holes);
        let (child, decoded) = hpxd::encode(&source, Some(&p), W, &o).unwrap().unwrap();
        assert_eq!(hex(&child), f[7], "child {:?}", &f[..6]);
        for (h, d) in source.iter().zip(&decoded) {
            assert_eq!(h.is_nan(), d.is_nan());
            assert!(h.is_nan() || f64::from((h - d).abs()) <= (f64::from(o.tolerance) + 0.5) * o.step_m(), "{h} {d}");
        }
        rows += 1;
    }
    assert_eq!(rows, 16);
}

#[test]
fn an_empty_tile_is_not_stored_and_a_wild_height_is_refused() {
    let o = Options::default();
    assert!(hpxd::encode(&[f32::NAN; 1024], None, W, &o).unwrap().is_none());
    let e = hpxd::encode(&[-3.4e38; 1024], None, W, &o).unwrap_err().to_string();
    assert!(e.contains("nodata"), "{e}");
}

/// A version 3 tile's heights (HPXD.md sections 3 and 6).
fn read_v3(stored: &[u8], prediction: Option<&[f32]>) -> Vec<f32> {
    use std::io::Read;
    let mut b = vec![];
    flate2::read::DeflateDecoder::new(stored).read_to_end(&mut b).unwrap();
    assert_eq!(&b[..3], b"HD\x03");
    let (unit, step) = (2f64.powi((b[7] as i8).into()), 2 * i64::from(b[4]) + 1);
    let n = usize::from(u16::from_le_bytes([b[5], b[6]])).pow(2);
    let masked = b[3] & 1 == 1;
    let mut at = 9 + if masked { n / 8 } else { 0 };
    let heights = (0..n)
        .map(|i| {
            if masked && b[9 + i / 8] >> (i % 8) & 1 == 0 {
                return f32::NAN;
            }
            let (mut z, mut shift) = (0i64, 0);
            loop {
                z |= i64::from(b[at] & 127) << shift;
                shift += 7;
                at += 1;
                if b[at - 1] & 128 == 0 {
                    break;
                }
            }
            let q = if z % 2 == 0 { z / 2 } else { -(z + 1) / 2 };
            let base = prediction.map(|p| f64::from(p[i])).filter(|p| !p.is_nan()).map_or(0.0, |p| p / unit);
            ((base + (q * step) as f64) * unit) as f32
        })
        .collect();
    assert_eq!(at, b.len());
    heights
}

/// 1-degree pixels over the bounds given, a slope in longitude and latitude, as a GeoTIFF.
fn geotiff(path: &Path, west: i32, north: i32, w: u32, h: u32) {
    use tiff::encoder::{TiffEncoder, colortype::Gray32Float};
    use tiff::tags::Tag;
    let mut enc = TiffEncoder::new(std::fs::File::create(path).unwrap()).unwrap();
    let mut img = enc.new_image::<Gray32Float>(w, h).unwrap();
    img.encoder().write_tag(Tag::ModelPixelScaleTag, &[1.0f64, 1.0, 0.0][..]).unwrap();
    img.encoder().write_tag(Tag::ModelTiepointTag, &[0.0f64, 0.0, 0.0, west.into(), north.into(), 0.0][..]).unwrap();
    let data: Vec<f32> = (0..w * h).map(|i| slope(f64::from(west) + f64::from(i % w) + 0.5, f64::from(north) - f64::from(i / w) - 0.5) as f32).collect();
    img.write_data(&data).unwrap();
}

fn slope(lon: f64, lat: f64) -> f64 {
    10.0 * lon + 40.0 * lat
}

fn dem(dir: &Path, tif: &Path, out: &str, extra: &[&str]) -> std::process::Output {
    std::process::Command::new(env!("CARGO_BIN_EXE_cosmotiler"))
        .arg("dem")
        .arg(tif)
        .arg(dir.join(out))
        .arg("--cache")
        .arg(dir.join("cache"))
        .args(["--projection", "healpix", "--format", "hpxd", "--tile-size", "16"])
        .args(extra)
        .output()
        .unwrap()
}

#[test]
fn a_bundle_reads_back_from_the_coarsest_order_down() {
    use cosmotiler::core::projection::{HealpixAuthalic, TileProjection};
    let dir = tempfile::tempdir().unwrap();
    let tif = dir.path().join("in.tif");
    geotiff(&tif, 100, 60, 60, 80); // Asia: two faces and more, with nothing outside it.
    let o = dem(dir.path(), &tif, "b", &["--encoding", "hpxd-v3", "--min-zoom", "1", "--max-zoom", "5", "--order-step", "2", "--height-step", "0.25", "--tolerance", "1"]);
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    let index: serde_json::Value = serde_json::from_slice(&std::fs::read(dir.path().join("b/index.json")).unwrap()).unwrap();
    let expected = serde_json::json!({"kind": "raster-dem", "format": "hpxd", "encoding": "hpxd-v3", "width": 16, "minOrder": 1, "rootOrder": 1, "maxOrder": 5, "orderStep": 2, "tol": 1, "units": {"1": 0.25, "3": 0.25, "5": 0.25}, "lat": "authalic"});
    for (k, v) in expected.as_object().unwrap() {
        assert_eq!(&index[k], v, "{k}");
    }
    assert!(index.get("levels").is_none());

    let proj = HealpixAuthalic::new(&cosmotiler::core::body::Wgs84);
    let mut tiles = HashMap::new();
    let (mut seen, mut holes, mut worst) = (0, 0, 0.0f64);
    for face in index["faces"].as_array().unwrap() {
        let f = face["face"].as_u64().unwrap() as u8;
        let archive = pmtiles::PmTilesReader::new_with_path(dir.path().join("b").join(face["file"].as_str().unwrap())).unwrap();
        for z in 1..=5u8 {
            let n = 1u32 << z;
            for (x, y) in (0..n).flat_map(|x| (0..n).map(move |y| (x, y))) {
                let Some(t) = archive.get_tile(pmtiles::TileCoord::new(z, x, y).unwrap()).unwrap() else { continue };
                assert!(z % 2 == 1, "order {z} is not kept");
                let prediction = (z > 1).then(|| {
                    let ancestor: &Vec<f32> = tiles.get(&(f, z - 2, x >> 2, y >> 2)).expect("the ancestor of a tile is stored");
                    let sub = ((x >> 1 & 1) + 2 * (y >> 1 & 1)) * 4 + (x & 1) + 2 * (y & 1);
                    hpxd::predict(ancestor, sub, 2, 16, 0.25)
                });
                let h = read_v3(&t, prediction.as_deref());
                for (i, v) in h.iter().enumerate() {
                    let at = |t: u32, p: usize| (t as f64 + (p as f64 + 0.5) / 16.0) / n as f64;
                    let (lon, lat) = proj.to_lon_lat(f, at(x, i % 16), at(y, i / 16));
                    if v.is_nan() {
                        holes += 1;
                    } else if z == 5 && (101.0..159.0).contains(&lon) && (-19.0..59.0).contains(&lat) {
                        worst = worst.max((f64::from(*v) - slope(lon, lat)).abs());
                        seen += 1;
                    }
                }
                tiles.insert((f, z, x, y), h);
            }
        }
    }
    assert_eq!(tiles.len() as u64, index["tiles"].as_u64().unwrap());
    assert!(seen > 5_000 && holes > 100, "{seen} {holes}");
    // One step off, and half a step of rounding.
    assert!(worst <= 0.375 + 0.01, "{worst}");
}

#[test]
fn hpxd_is_for_equaltiles_and_its_options_are_checked() {
    let dir = tempfile::tempdir().unwrap();
    let tif = dir.path().join("in.tif");
    geotiff(&tif, 100, 60, 20, 20);
    let o = dem(dir.path(), &tif, "d", &["--max-zoom", "2"]);
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    let index: serde_json::Value = serde_json::from_slice(&std::fs::read(dir.path().join("d/index.json")).unwrap()).unwrap();
    assert_eq!((&index["encoding"], &index["orderStep"], &index["units"]["2"]), (&"hpxd-v4".into(), &1.into(), &1.0.into()));
    for (bad, says) in [
        (&["--projection", "mercator"][..], "hpxd"),
        (&["--encoding", "terrarium"], "terrarium"),
        (&["--height-step", "3"], "power"),
        (&["--order-step", "5", "--max-zoom", "5"], "1 to 4"),
        (&["--order-step", "2", "--max-zoom", "3"], "--order-step"),
        (&["--tile-size", "100"], "power of 2"),
        (&["--format", "webp", "--tolerance", "1"], "--tolerance"),
        (&["--format", "webp", "--encoding", "hpxd-v4"], "hpxd"),
    ] {
        let o = dem(dir.path(), &tif, if bad[1] == "mercator" { "x.pmtiles" } else { "x" }, bad);
        let e = String::from_utf8_lossy(&o.stderr);
        assert!(!o.status.success() && e.contains(says), "{bad:?}: {e}");
    }
}
