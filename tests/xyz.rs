// Web Mercator output: XYZ tiles (row from the top, y down in a tile, exterior rings clockwise on
// screen as in MVT) in one PMTiles archive.

use equaltiles_builder_rs::archive::{self, FaceWriters};
use equaltiles_builder_rs::core::projection::WebMercator;
use equaltiles_builder_rs::geojson::{self, Options};
use equaltiles_builder_rs::schema::LANDUSE;
use equaltiles_builder_rs::spill::Spill;
use equaltiles_builder_rs::tiler::{self, EXTENT, TileFeature, TileGeom};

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
    let opts = Options { layer: LANDUSE, kind: None };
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
