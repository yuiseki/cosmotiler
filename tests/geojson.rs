use std::path::PathBuf;

use cosmotiler::geojson::{self, Options};
use cosmotiler::geom::signed_area;
use cosmotiler::osm::Geom;
use cosmotiler::equaltiles::{LANDUSE, WATER};
use cosmotiler::schema::EqualTiles;
use cosmotiler::spill::Spill;
use cosmotiler::{archive, tiler};
use serde_json::json;

fn temp_dir(tag: &str) -> PathBuf {
    static N: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let n = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let p = std::env::temp_dir().join(format!("equaltiles-geojson-{tag}-{}-{n}", std::process::id()));
    std::fs::create_dir_all(&p).unwrap();
    p
}

#[test]
fn classify_maps_landcover_classes_and_overrides() {
    let opts = Options { layer: LANDUSE, kind: Some("fallback".into()), ..Options::for_schema(&EqualTiles) };

    // Daylight / ESA WorldCover class="tree" -> kind="forest", kind_detail="tree"
    let p = json!({"class": "tree", "NAME": "Amazon"}).as_object().unwrap().clone();
    let c = geojson::classify(Some(&p), 0, 5, &opts);
    assert_eq!(c.layer, LANDUSE);
    assert_eq!(c.props.str("kind"), Some("forest"));
    assert_eq!(c.props.str("kind_detail"), Some("tree"));
    assert_eq!(c.props.str("name"), Some("Amazon"));
    assert_eq!((c.min, c.max), (0, 5));

    // class="shrub" -> kind="grass", kind_detail="shrub"
    let p = json!({"class": "shrub"}).as_object().unwrap().clone();
    let c = geojson::classify(Some(&p), 0, 5, &opts);
    assert_eq!(c.props.str("kind"), Some("grass"));
    assert_eq!(c.props.str("kind_detail"), Some("shrub"));

    // class="grass" -> kind="grass", kind_detail=None
    let p = json!({"class": "grass"}).as_object().unwrap().clone();
    let c = geojson::classify(Some(&p), 0, 5, &opts);
    assert_eq!(c.props.str("kind"), Some("grass"));
    assert_eq!(c.props.str("kind_detail"), None);

    // Explicit layer and kind override options and class
    let p = json!({"layer": "water", "kind": "lake", "class": "tree", "min_order": 2, "max_order": 4})
        .as_object()
        .unwrap()
        .clone();
    let c = geojson::classify(Some(&p), 0, 5, &opts);
    assert_eq!(c.layer, WATER);
    assert_eq!(c.props.str("kind"), Some("lake"));
    assert_eq!((c.min, c.max), (2, 4));

    // Missing properties fall back to opts.kind
    let c = geojson::classify(None, 0, 5, &opts);
    assert_eq!(c.layer, LANDUSE);
    assert_eq!(c.props.str("kind"), Some("fallback"));
}

#[test]
fn parse_geometry_normalizes_polygon_winding_and_closure() {
    // Clockwise outer ring (unclosed) and counter-clockwise hole
    let geom = json!({
        "type": "Polygon",
        "coordinates": [
            [[0.0, 0.0], [0.0, 10.0], [10.0, 10.0], [10.0, 0.0]],
            [[2.0, 2.0], [8.0, 2.0], [8.0, 8.0], [2.0, 8.0], [2.0, 2.0]]
        ]
    });
    let parsed = geojson::parse_geometry(&geom);
    assert_eq!(parsed.len(), 1);
    let Geom::Area(polys) = &parsed[0] else { panic!("expected Area") };
    assert_eq!(polys.len(), 1);
    let (outer, holes) = &polys[0];
    assert_eq!(outer.first(), outer.last());
    assert!(signed_area(outer) > 0.0, "outer ring must be CCW");
    assert_eq!(holes.len(), 1);
    assert_eq!(holes[0].first(), holes[0].last());
    assert!(signed_area(&holes[0]) < 0.0, "hole ring must be CW");
}

#[test]
fn read_feature_collection_and_encode_tiles() {
    let dir = temp_dir("fc");
    let input = dir.join("forest.geojson");
    // A large forest polygon crossing multiple HEALPix faces near the equator & prime meridian
    let fc = json!({
        "type": "FeatureCollection",
        "features": [
            {
                "type": "Feature",
                "properties": {"class": "tree"},
                "geometry": {
                    "type": "Polygon",
                    "coordinates": [[
                        [20.0, -20.0], [70.0, -20.0], [70.0, 20.0], [20.0, 20.0], [20.0, -20.0]
                    ]]
                }
            },
            {
                "type": "Feature",
                "properties": {"class": "grass"},
                "geometry": {
                    "type": "MultiPolygon",
                    "coordinates": [
                        [[[135.0, 32.0], [142.0, 32.0], [142.0, 38.0], [135.0, 38.0], [135.0, 32.0]]]
                    ]
                }
            }
        ]
    });
    std::fs::write(&input, fc.to_string()).unwrap();

    let cache = dir.join("cache");
    let out_dir = dir.join("out");
    std::fs::create_dir_all(&out_dir).unwrap();
    let mut spill = Spill::create(&cache).unwrap();
    let (props, st) = geojson::read(&input, 0, 2, &Options::default(), &mut spill).unwrap();
    assert_eq!(st.features_in, 2);
    assert_eq!(st.skipped, 0);
    assert!(st.across_faces >= 1, "large equatorial polygon should cross face edges");
    assert_eq!(props.len(), 2);

    let buckets = spill.finish().unwrap();
    assert!(!buckets.is_empty());

    let mut writers = archive::FaceWriters::new(&out_dir, &cache, 0, 2, "Test Attribution").unwrap();
    let mut total_tiles = 0usize;
    for b in buckets.iter() {
        let tiled = tiler::group(b.read().unwrap(), &props);
        for ((k, face, ix, iy), fs) in &tiled.tiles {
            let mlt = tiler::encode(fs, &tiled.props).unwrap();
            assert!(!mlt.is_empty());
            writers.add(*face, *k, *ix, *iy, &archive::gzip(&mlt).unwrap()).unwrap();
            total_tiles += 1;
        }
    }
    let summary = writers.finish().unwrap();
    assert!(total_tiles > 0);
    assert!(summary.len() >= 2, "expected tiles on multiple HEALPix faces");

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn read_geojsonseq_with_record_separator() {
    let dir = temp_dir("seq");
    let input = dir.join("landcover.geojsonl");
    let f1 = json!({
        "type": "Feature",
        "properties": {"class": "tree"},
        "geometry": {
            "type": "Polygon",
            "coordinates": [[[130.0, 30.0], [145.0, 30.0], [145.0, 45.0], [130.0, 45.0], [130.0, 30.0]]]
        }
    });
    let f2 = json!({
        "type": "Feature",
        "properties": {"class": "shrub"},
        "geometry": null
    });
    let content = format!("\u{1e}{f1}\n\u{1e}{f2}\n");
    std::fs::write(&input, content).unwrap();

    let cache = dir.join("cache");
    let mut spill = Spill::create(&cache).unwrap();
    let (props, st) = geojson::read(&input, 0, 2, &Options::default(), &mut spill).unwrap();
    assert_eq!(st.features_in, 2);
    assert_eq!(st.skipped, 1);
    assert_eq!(props.len(), 1);
    let p0 = props.get(0);
    assert_eq!(p0.str("kind"), Some("forest"));
    assert_eq!(p0.str("kind_detail"), Some("tree"));
    assert!(spill.pieces > 0);

    let _ = std::fs::remove_dir_all(&dir);
}
