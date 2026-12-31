// OpenMapTiles' land cover from zoom 7 to 13: polygons of the same class merged where they
// overlap, wood by the number of points its outline has once simplified for the zoom, as
// Planetiler's OpenMapTiles profile does (planetiler-openmaptiles' Landcover.postProcess,
// BSD-3-Clause):
//  - zoom 7: all of a subclass together;
//  - zooms 8 and 9: wood and forest, those under 300 points together and the others together;
//  - zooms 10 to 13: wood and forest under 300 points only.
//
// tests/fixtures/wood-town.osm (make_wood_town.py) has a wood of 400 points in a ring that goes
// 20 m in and out, and two squares of wood and forest that overlap each other; the wood one
// overlaps the ring.

use std::path::Path;

use cosmotiler::core::projection::WebMercator;
use cosmotiler::openmaptiles::{OpenMapTiles, layer};
use cosmotiler::osm;
use cosmotiler::props::{Props, TileProps};
use cosmotiler::schema::Schema;
use cosmotiler::spill::Spill;
use cosmotiler::tiler::{self, FaceFeature, FaceGeom, TileGeom};

const TOWN: &str = "tests/fixtures/wood-town.osm.pbf";

/// The land cover of the town at zoom `z` of a run up to zoom 14, after the schema's work on
/// each tile: (subclass, polygons), sorted. No attribute but `class` and `subclass` is left.
fn woods(z: u8) -> Vec<(String, usize)> {
    let schema = OpenMapTiles::new();
    let schema: &dyn Schema = &schema;
    let dir = tempfile::tempdir().unwrap();
    let mut spill = Spill::create(dir.path()).unwrap();
    let (props, _) = osm::read_schema_with(schema, &WebMercator, Path::new(TOWN), dir.path(), z, 14, vec![], &mut spill).unwrap();
    let mut out = vec![];
    for b in spill.finish().unwrap().iter() {
        let tiler::Tiled { tiles, props: tp } = tiler::group(b.read().unwrap(), &props);
        for (_, fs) in tiles.into_iter().filter(|(key, _)| key.0 == z) {
            let mut tile_props = TileProps::new(&tp);
            for f in schema.tile(z, 14, fs, &mut tile_props).iter().filter(|f| f.layer == layer("landcover")) {
                let p = tile_props.get(f.props);
                assert_eq!(p.attrs.len(), 2, "{p:?}");
                let TileGeom::Polygons(ps) = &f.geom else { panic!("{:?}", f.geom) };
                out.push((p.str("subclass").unwrap().to_string(), ps.len()));
            }
        }
    }
    out.sort();
    out
}

fn total(z: u8, subclass: &str) -> usize {
    woods(z).iter().filter(|(s, _)| s == subclass).map(|(_, n)| n).sum()
}

#[test]
fn from_zoom_10_wood_of_300_points_or_more_stays_apart() {
    // The ring keeps its 400 points: it is left as it is, and the square of wood on it too (the
    // only one of its kind under 300 points; the forest is another subclass).
    for z in [10, 11, 12] {
        assert_eq!(total(z, "wood"), 2, "zoom {z}");
        assert_eq!(total(z, "forest"), 1, "zoom {z}");
    }
}

#[test]
fn at_zoom_9_the_ring_simplified_to_a_few_points_merges_with_the_wood_on_it() {
    assert_eq!(total(9, "wood"), 1);
    assert_eq!(total(9, "forest"), 1);
}

#[test]
fn the_schema_tells_wood_of_few_points_apart_from_zoom_8_to_13() {
    let schema = OpenMapTiles::new();
    let wood = Props::new().with("class", "wood").with("subclass", "wood");
    let few = schema.few_points(layer("landcover"), &wood).expect("wood");
    assert_eq!((few.below, few.min, few.max), (300, 8, 13));
    assert_eq!(few.props.str("subclass"), Some("wood"));
    assert_ne!(few.props, wood);
    let forest = Props::new().with("class", "wood").with("subclass", "forest");
    assert!(schema.few_points(layer("landcover"), &forest).is_some());
    let grass = Props::new().with("class", "grass").with("subclass", "park");
    assert!(schema.few_points(layer("landcover"), &grass).is_none());
    assert!(schema.few_points(layer("landuse"), &wood).is_none());
}

#[test]
fn points_are_counted_after_simplifying_as_planetiler_does_for_the_zoom() {
    // A square of 1/64 of the face with 100 points a side, each 1e-7 off the straight line: all
    // 401 at the full detail, 5 where the tolerance (in pixels of a 256-pixel tile) is wider.
    let side = |a: [f64; 2], b: [f64; 2]| {
        (0..100).map(move |i| {
            let t = i as f64 / 100.0;
            let off = if i % 2 == 1 { 1e-7 } else { 0.0 };
            [a[0] + (b[0] - a[0]) * t + off, a[1] + (b[1] - a[1]) * t + off]
        })
    };
    let (p, q) = (0.25, 0.25 + 1.0 / 64.0);
    let mut ring: Vec<[f64; 2]> = side([p, p], [q, p]).chain(side([q, p], [q, q])).chain(side([q, q], [p, q])).chain(side([p, q], [p, p])).collect();
    ring.push(ring[0]);
    let f = FaceFeature { face: 0, layer: 0, props: 0, min: 0, max: 14, geom: FaceGeom::Polygons(vec![(ring, vec![])]) };
    // At zoom 14, 1e-7 of the face is 0.42 pixels; at zoom 10, 0.026.
    assert_eq!(tiler::simplified_points(&f, 14, 0.1), 401);
    assert_eq!(tiler::simplified_points(&f, 10, 0.1), 5);
}
