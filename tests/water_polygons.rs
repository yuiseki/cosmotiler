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
fn the_given_sea_is_drawn_within_the_extract_only() {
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
        for fs in tiler::group(b.read().unwrap(), &props).tiles.values() {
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
fn with_the_sea_given_the_land_is_what_it_leaves_of_the_extract() {
    // Protomaps draws the land (`earth`). The town's coastline encloses little of its bounds; the
    // land made from it would end there. With the sea given, the land is the bounds less the sea:
    // all of them when no sea is given, and less by the sea's area with the fixture's sea.
    let schema = cosmotiler::schema::by_name("protomaps").unwrap();
    let all = polygon_area(schema, "earth", Some(vec![]));
    let (sea, _) = water_polygons::read(Path::new(FIXTURE), Some(TOWN_BOUNDS)).unwrap();
    let left = polygon_area(schema, "earth", Some(sea.clone()));
    // The fixture's sea in the bounds: 0.02 x 0.02 degrees less a hole of 0.005 x 0.005, and
    // 0.01 x 0.02 east of it, of bounds of 0.04 x 0.04.
    let sea_share = (0.02 * 0.02 - 0.005 * 0.005 + 0.01 * 0.02) / (0.04 * 0.04);
    assert!(all > 0.0);
    let share = 1.0 - left / all;
    assert!((share - sea_share).abs() < 0.02, "the sea takes {share} of the land, not {sea_share}");
    // A schema without land draws none, given sea or not.
    assert_eq!(polygon_area(&Shortbread, "land", Some(sea)), polygon_area(&Shortbread, "land", None));
}
