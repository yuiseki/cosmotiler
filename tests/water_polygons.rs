// The sea from Planetiler's water_polygons.parquet in place of the sea made from an extract's
// coastlines. tests/fixtures/water-polygons.parquet is made by make_water_polygons.py in the same
// layout: a polygon inside the town's bounds (clockwise, with a hole), one half outside them to the
// east, and one far away, one polygon per row group.

use std::collections::BTreeMap;
use std::path::Path;

use cosmotiler::core::projection::WebMercator;
use cosmotiler::geom::{Polygon, Rect, signed_area};
use cosmotiler::osm;
use cosmotiler::schema::{Schema, Shortbread};
use cosmotiler::spill::Spill;
use cosmotiler::tiler;
use cosmotiler::water_polygons;

const FIXTURE: &str = "tests/fixtures/water-polygons.parquet";
const TOWN: &str = "tests/fixtures/shortbread-town.osm.pbf";
const TOWN_BOUNDS: Rect = Rect { x0: 9.99, y0: 49.99, x1: 10.03, y1: 50.03 };

#[test]
fn every_polygon_is_read_without_bounds() {
    let (polys, st) = water_polygons::read(Path::new(FIXTURE), None).unwrap();
    assert_eq!(polys.len(), 3);
    assert_eq!((st.row_groups, st.row_groups_read, st.rows_read), (3, 3, 3));
    assert_eq!(polys[0].1.len(), 1, "the first polygon keeps its hole");
    assert_eq!(polys[0].0.len(), 5);
    assert_eq!(polys[2].0[0], [20.0, 60.0]);
}

#[test]
fn row_groups_outside_the_bounds_are_not_read() {
    let (polys, st) = water_polygons::read(Path::new(FIXTURE), Some(TOWN_BOUNDS)).unwrap();
    assert_eq!(polys.len(), 2);
    assert_eq!((st.row_groups, st.row_groups_read), (3, 2));
    assert!(polys.iter().all(|(o, _)| o.iter().all(|p| p[0] < 11.0)));
}

#[test]
fn exteriors_turn_counter_clockwise_and_holes_clockwise() {
    let (polys, _) = water_polygons::read(Path::new(FIXTURE), None).unwrap();
    for (outer, holes) in &polys {
        assert!(signed_area(outer) > 0.0);
        assert!(holes.iter().all(|h| signed_area(h) < 0.0));
    }
}

/// Features per layer at zoom 14 of the town, with the sea given (or made from its coastlines).
fn layer_counts(ocean: Option<Vec<Polygon>>) -> BTreeMap<&'static str, usize> {
    let schema: &dyn Schema = &Shortbread;
    let dir = tempfile::tempdir().unwrap();
    let mut spill = Spill::create(dir.path()).unwrap();
    let (props, _) = osm::read_schema_with_ocean(schema, &WebMercator, Path::new(TOWN), dir.path(), 14, 14, vec![], ocean, &mut spill).unwrap();
    let mut out = BTreeMap::new();
    for b in spill.finish().unwrap().iter() {
        for fs in tiler::group(b.read().unwrap(), &props).tiles.values() {
            for f in fs {
                *out.entry(schema.layers()[f.layer as usize]).or_insert(0) += 1;
            }
        }
    }
    out
}

#[test]
fn the_town_has_its_coastline_sea_unless_the_sea_is_given() {
    assert!(layer_counts(None).get("ocean").is_some_and(|&n| n > 0));
    assert_eq!(layer_counts(Some(vec![])).get("ocean"), None, "no sea given: no sea, whatever the coastlines say");
}

#[test]
fn the_given_sea_is_drawn_in_the_extracts_tiles_only() {
    let (inside, _) = water_polygons::read(Path::new(FIXTURE), Some(TOWN_BOUNDS)).unwrap();
    assert!(layer_counts(Some(inside)).get("ocean").is_some_and(|&n| n > 0));
    let far = vec![water_polygons::read(Path::new(FIXTURE), None).unwrap().0.remove(2)];
    assert_eq!(layer_counts(Some(far)).get("ocean"), None);
}

/// The area of a layer's polygons at zoom 14 of the town in a schema, in square units of the
/// tiles' grid, with the sea given.
fn polygon_area(schema: &dyn Schema, layer: &str, ocean: Option<Vec<Polygon>>) -> f64 {
    let dir = tempfile::tempdir().unwrap();
    let mut spill = Spill::create(dir.path()).unwrap();
    let (props, _) = osm::read_schema_with_ocean(schema, &WebMercator, Path::new(TOWN), dir.path(), 14, 14, vec![], ocean, &mut spill).unwrap();
    let mut area = 0.0;
    for b in spill.finish().unwrap().iter() {
        for (key, fs) in &tiler::group(b.read().unwrap(), &props).tiles {
            // Tiles next to the extract's are cut too, and not written.
            if !WebMercator::tile_in_bounds(*key, [TOWN_BOUNDS.x0, TOWN_BOUNDS.y0, TOWN_BOUNDS.x1, TOWN_BOUNDS.y1]) {
                continue;
            }
            for f in fs.iter().filter(|f| schema.layers()[f.layer as usize] == layer) {
                let tiler::TileGeom::Polygons(ps) = &f.geom else { continue };
                for ring in ps.iter().flatten() {
                    let n = ring.len();
                    area += (0..n).map(|i| ring[i][0] as f64 * ring[(i + 1) % n][1] as f64 - ring[(i + 1) % n][0] as f64 * ring[i][1] as f64).sum::<f64>() / 2.0;
                }
            }
        }
    }
    area.abs()
}

#[test]
fn with_the_sea_given_the_land_is_what_it_leaves_of_the_extracts_tiles() {
    // Protomaps draws the land (`earth`). The town's coastline encloses little of its bounds; the
    // land made from it would end there. With the sea given, the land is the town's tiles less the
    // sea: all of them when no sea is given, and less by the sea's area with the fixture's sea.
    let schema = cosmotiler::schema::by_name("protomaps").unwrap();
    let all = polygon_area(schema, "earth", Some(vec![]));
    let (sea, _) = water_polygons::read(Path::new(FIXTURE), Some(TOWN_BOUNDS)).unwrap();
    let left = polygon_area(schema, "earth", Some(sea.clone()));
    // The fixture's sea: 0.02 x 0.02 degrees less a hole of 0.005 x 0.005, and 0.02 x 0.02 of which
    // half is east of the bounds, but in their tiles.
    let (x0, x1, y0, y1) = WebMercator::tile_range(14, [TOWN_BOUNDS.x0, TOWN_BOUNDS.y0, TOWN_BOUNDS.x1, TOWN_BOUNDS.y1]);
    let tile = 360.0 / 16384.0;
    let tiles = f64::from(x1 - x0 + 1) * tile * f64::from(y1 - y0 + 1) * tile * 50.01f64.to_radians().cos();
    let sea_share = (0.02 * 0.02 - 0.005 * 0.005 + 0.02 * 0.02) / tiles;
    assert!(all > 0.0);
    let share = 1.0 - left / all;
    assert!((share - sea_share).abs() < 0.02, "the sea takes {share} of the land, not {sea_share}");
    // A schema without land draws none, given sea or not.
    assert_eq!(polygon_area(&Shortbread, "land", Some(sea)), polygon_area(&Shortbread, "land", None));
}

/// The box of a layer's polygons over the tiles of one zoom, in the world of 1 by 1 (y up).
fn reach(schema: &dyn Schema, layer: &str, z: u8, ocean: Vec<Polygon>) -> [f64; 4] {
    let dir = tempfile::tempdir().unwrap();
    let mut spill = Spill::create(dir.path()).unwrap();
    let (props, _) = osm::read_schema_with_ocean(schema, &WebMercator, Path::new(TOWN), dir.path(), z, z, vec![], Some(ocean), &mut spill).unwrap();
    let (n, mut r) = ((1u32 << z) as f64, [f64::MAX, f64::MAX, f64::MIN, f64::MIN]);
    for b in spill.finish().unwrap().iter() {
        for ((_, _, ix, iy), fs) in &tiler::group(b.read().unwrap(), &props).tiles {
            for f in fs.iter().filter(|f| schema.layers()[f.layer as usize] == layer) {
                let tiler::TileGeom::Polygons(ps) = &f.geom else { continue };
                for p in ps.iter().flatten().flatten() {
                    // What lies in a tile's buffer is not counted.
                    let at = |t: u32, v: i32| (f64::from(t) + f64::from(v.clamp(0, 4096)) / 4096.0) / n;
                    let (x, y) = (at(*ix, p[0]), at(*iy, p[1]));
                    r = [r[0].min(x), r[1].min(y), r[2].max(x), r[3].max(y)];
                }
            }
        }
    }
    r
}

/// As with Planetiler, the tiles of low zooms have sea and land beyond the extract, up to the edge
/// of the squares of zoom 7 the water polygons are split into.
#[test]
fn at_low_zooms_sea_and_land_reach_the_edge_of_their_square() {
    let b = water_polygons::squares(&TOWN_BOUNDS);
    // 10 degrees east is in the square from 8.4375 to 11.25; 50 north in the one of 48.92 to 50.74.
    assert_eq!((b.x0, b.x1), (8.4375, 11.25));
    assert!((b.y0 - 48.922499).abs() < 1e-6 && (b.y1 - 50.736455).abs() < 1e-6, "{b:?}");
    let world = Rect { x0: -180.0, y0: -90.0, x1: 180.0, y1: 90.0 };
    let w = water_polygons::squares(&world);
    assert_eq!((w.x0, w.y0, w.x1, w.y1), (-180.0, -90.0, 180.0, 90.0));

    // The east half of the square is sea.
    let sea: Polygon = (vec![[10.0, b.y0], [b.x1, b.y0], [b.x1, b.y1], [10.0, b.y1], [10.0, b.y0]], vec![]);
    let world = |lon: f64| lon / 360.0 + 0.5;
    let close = |a: f64, b: f64| assert!((a - b).abs() < 1e-5, "{a} {b}");
    let pm = cosmotiler::schema::by_name("protomaps").unwrap();
    let (s, l) = (reach(&Shortbread, "ocean", 7, vec![sea.clone()]), reach(pm, "earth", 7, vec![sea]));
    close(s[0], world(10.0));
    close(s[2], world(11.25));
    close(l[0], world(8.4375));
    close(l[2], world(10.0));
    close(s[3] - s[1], 1.0 / 128.0);
    close(l[3] - l[1], 1.0 / 128.0);
}
