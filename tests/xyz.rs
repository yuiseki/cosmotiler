// Web Mercator output: XYZ tiles (row from the top, y down in a tile, exterior rings clockwise on
// screen as in MVT) in one PMTiles archive.

use cosmotiler::archive::{self, FaceWriters};
use cosmotiler::core::projection::WebMercator;
use cosmotiler::equaltiles::LANDUSE;
use cosmotiler::geojson::{self, Options};
use cosmotiler::schema::EqualTiles;
use cosmotiler::spill::Spill;
use cosmotiler::tiler::{self, EXTENT, TileFeature, TileGeom};

/// Surveyor's formula as MVT has it: positive for an exterior ring (y down).
fn mvt_area(r: &[[i32; 2]]) -> i64 {
    r.windows(2).map(|w| w[0][0] as i64 * w[1][1] as i64 - w[1][0] as i64 * w[0][1] as i64).sum()
}

#[test]
fn xyz_counts_rows_from_the_top_and_flips_the_tile() {
    let e = EXTENT as i32;
    // Counter-clockwise with y up, a clockwise hole: as the pipeline makes them.
    let outer = vec![[0, 0], [100, 0], [100, 100], [0, 100], [0, 0]];
    let hole = vec![[10, 10], [10, 20], [20, 20], [20, 10], [10, 10]];
    let mut fs = vec![
        TileFeature { layer: 0, props: 0, geom: TileGeom::Polygons(vec![vec![outer, hole]]) },
        TileFeature { layer: 0, props: 0, geom: TileGeom::Lines(vec![vec![[0, 0], [5, 100]]]) },
        TileFeature { layer: 0, props: 0, geom: TileGeom::Point([7, 1]) },
    ];
    let key = tiler::to_xyz((3, 0, 2, 0), &mut fs);
    assert_eq!(key, (3, 2, 7));
    let TileGeom::Polygons(ps) = &fs[0].geom else { panic!() };
    assert!(mvt_area(&ps[0][0]) > 0, "{:?}", ps[0][0]);
    assert!(mvt_area(&ps[0][1]) < 0, "{:?}", ps[0][1]);
    assert!(ps[0][0].contains(&[100, e - 100]) && ps[0][0].contains(&[0, e]));
    let TileGeom::Lines(ls) = &fs[1].geom else { panic!() };
    assert_eq!(ls[0], vec![[0, e], [5, e - 100]]);
    let TileGeom::Point(p) = &fs[2].geom else { panic!() };
    assert_eq!(*p, [7, e - 1]);
}

#[test]
fn geojson_in_web_mercator_lands_in_the_slippy_map_tile() {
    let dir = tempfile::tempdir().unwrap();
    let input = dir.path().join("tokyo.geojson");
    std::fs::write(&input, r#"{"type":"Feature","properties":{"kind":"park"},"geometry":{"type":"Point","coordinates":[139.6917,35.6895]}}"#).unwrap();
    let mut spill = Spill::create(dir.path()).unwrap();
    let opts = Options { layer: LANDUSE, kind: None, ..Options::for_schema(&EqualTiles) };
    geojson::read_with(&WebMercator, &input, 12, 12, &opts, &mut spill).unwrap();
    let buckets = spill.finish().unwrap();
    let mut keys = vec![];
    for b in buckets.iter() {
        for (key, f) in b.read().unwrap() {
            let mut fs = vec![f];
            keys.push(tiler::to_xyz(key, &mut fs));
        }
    }
    assert_eq!(keys, vec![(12, 3637, 1612)]);
}

#[test]
fn xyz_writer_makes_one_archive_without_healpix_metadata() {
    let out = tempfile::tempdir().unwrap();
    let cache = tempfile::tempdir().unwrap();
    let path = out.path().join("world.pmtiles");
    let mut w = FaceWriters::xyz(&path, cache.path(), archive::BundleSpec::vector_mlt(0, 2, "Test")).unwrap();
    let m = w.metadata(0);
    assert!(m.get("healpix").is_none(), "{m}");
    assert_eq!(m["format"], "mlt");
    assert_eq!(m["name"], "world");
    w.add(0, 2, 3, 1, &archive::gzip(b"b").unwrap()).unwrap();
    w.add(0, 0, 0, 0, &archive::gzip(b"a").unwrap()).unwrap();
    let summary = w.finish().unwrap();
    assert_eq!(summary.len(), 1);
    assert_eq!(summary[0].file, "world.pmtiles");
    assert_eq!(summary[0].tiles, 2);
    let data = std::fs::read(&path).unwrap();
    assert_eq!(&data[..7], b"PMTiles");
    assert_eq!(std::fs::read_dir(out.path()).unwrap().count(), 1);
    assert_eq!(std::fs::read_dir(cache.path()).unwrap().count(), 0);
}

#[test]
fn xyz_writer_writes_bounds_and_center_into_pmtiles_header() {
    let out = tempfile::tempdir().unwrap();
    let cache = tempfile::tempdir().unwrap();
    let path = out.path().join("tokyo.pmtiles");
    let spec = archive::BundleSpec::vector_mlt(0, 14, "Test").with_bounds([139.55, 35.53, 139.92, 35.82]);
    let mut w = FaceWriters::xyz(&path, cache.path(), spec).unwrap();
    w.add(0, 10, 909, 403, &archive::gzip(b"x").unwrap()).unwrap();
    w.finish().unwrap();

    // PMTiles v3 header: min_lon_e7 @ 102, min_lat_e7 @ 106, max_lon_e7 @ 110, max_lat_e7 @ 114,
    // center_zoom @ 118, center_lon_e7 @ 119, center_lat_e7 @ 123.
    let data = std::fs::read(&path).unwrap();
    let i32_at = |off: usize| i32::from_le_bytes(data[off..off + 4].try_into().unwrap());
    assert!((i32_at(102) as f64 * 1e-7 - 139.55).abs() < 1e-5);
    assert!((i32_at(106) as f64 * 1e-7 - 35.53).abs() < 1e-5);
    assert!((i32_at(110) as f64 * 1e-7 - 139.92).abs() < 1e-5);
    assert!((i32_at(114) as f64 * 1e-7 - 35.82).abs() < 1e-5);
    assert!((i32_at(119) as f64 * 1e-7 - 139.735).abs() < 1e-4);
    assert!((i32_at(123) as f64 * 1e-7 - 35.675).abs() < 1e-4);
    let cz = data[118];
    assert!((8..=12).contains(&cz), "expected center zoom around 10, got {cz}");
}

#[test]
fn web_mercator_tile_range_matches_tokyo_bounds() {
    // At z14, Tokyo 23 wards (139.55..139.92, 35.53..35.82) covers ~17 x 17 tiles (~289 tiles),
    // and z0..=14 total is ~449 tiles (matching Planetiler).
    let bounds = [139.55, 35.53, 139.92, 35.82];
    let mut total = 0u64;
    for z in 0u8..=14 {
        let (ix0, ix1, iy0, iy1) = WebMercator::tile_range(z, bounds);
        total += (ix1 - ix0 + 1) as u64 * (iy1 - iy0 + 1) as u64;
    }
    assert!((400..=500).contains(&total), "expected ~449 tiles in z0..=14, got {total}");
    // Tokyo Station (139.767, 35.681) must be inside z14 range; Osaka (135.5, 34.7) must be outside.
    assert!(WebMercator::tile_in_bounds((14, 0, 14552, (1 << 14) - 1 - 6451), bounds));
    assert!(!WebMercator::tile_in_bounds((14, 0, 14358, (1 << 14) - 1 - 6506), bounds));
}

/// `go-pmtiles verify` refuses an archive whose header names zooms that hold no tile.
#[test]
fn an_archive_names_the_zooms_that_hold_tiles() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("a.pmtiles");
    let spec = archive::BundleSpec::vector_mlt(0, 14, "Test").with_bounds([139.0, 35.0, 140.0, 36.0]).with_center(139.5, 35.5, Some(1));
    let mut w = FaceWriters::xyz(&path, dir.path(), spec).unwrap();
    for (z, x, y) in [(6, 56, 25), (4, 14, 6), (5, 28, 12)] {
        w.add(0, z, x, y, &archive::gzip(&[z]).unwrap()).unwrap();
    }
    w.finish().unwrap();
    let data = std::fs::read(&path).unwrap();
    // min_zoom, max_zoom, center_zoom.
    assert_eq!((data[100], data[101], data[118]), (4, 6, 4));
    let at = |o: usize| u64::from_le_bytes(data[o..o + 8].try_into().unwrap()) as usize;
    let mut json = String::new();
    std::io::Read::read_to_string(&mut flate2::read::GzDecoder::new(&data[at(24)..at(24) + at(32)]), &mut json).unwrap();
    let m: serde_json::Value = serde_json::from_str(&json).unwrap();
    assert_eq!((&m["minzoom"], &m["maxzoom"]), (&4.into(), &6.into()));
    assert_eq!((&m["vector_layers"][0]["minzoom"], &m["vector_layers"][0]["maxzoom"]), (&4.into(), &6.into()));
}
