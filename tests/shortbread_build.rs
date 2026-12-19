// A made-up town (tests/fixtures/shortbread-town.osm) read with the Shortbread schema: what lands
// in which layer of the zoom-14 tiles, through the whole reader (nodes, ways, relations, coast).

use std::collections::BTreeMap;

use equaltiles_builder_rs::core::projection::WebMercator;
use equaltiles_builder_rs::osm;
use equaltiles_builder_rs::props::{Props, Val};
use equaltiles_builder_rs::schema::Schema;
use equaltiles_builder_rs::spill::Spill;
use equaltiles_builder_rs::tiler::{self, TileGeom};

/// Each layer's features at zoom `z`: (geometry kind, properties), from every tile.
fn layers(schema: Schema, z: u8) -> BTreeMap<&'static str, Vec<(&'static str, Props)>> {
    let dir = tempfile::tempdir().unwrap();
    let mut spill = Spill::create(dir.path()).unwrap();
    let (props, _) = osm::read_schema(schema, &WebMercator, std::path::Path::new("tests/fixtures/shortbread-town.osm.pbf"), dir.path(), z, z, &mut spill).unwrap();
    let buckets = spill.finish().unwrap();
    let mut out: BTreeMap<&'static str, Vec<(&'static str, Props)>> = BTreeMap::new();
    for b in buckets.iter() {
        let tiler::Tiled { tiles, props: tp } = tiler::group(b.read().unwrap(), &props);
        for fs in tiles.values() {
            for f in fs {
                let g = match f.geom {
                    TileGeom::Point(_) => "point",
                    TileGeom::Lines(_) => "line",
                    TileGeom::Polygons(_) => "polygon",
                };
                out.entry(schema.layers()[f.layer as usize]).or_default().push((g, tp[f.props as usize].clone()));
            }
        }
    }
    out
}

fn has(l: &BTreeMap<&str, Vec<(&str, Props)>>, layer: &str, geom: &str, key: &str, val: Val) -> bool {
    l.get(layer).is_some_and(|fs| fs.iter().any(|(g, p)| *g == geom && p.attrs.iter().any(|a| a.key == key && a.val == val)))
}

#[test]
fn the_town_at_zoom_14_has_each_kind_of_object_in_its_shortbread_layer() {
    let l = layers(Schema::Shortbread, 14);
    let names: Vec<_> = l.keys().copied().collect();
    for want in [
        "addresses",
        "boundaries",
        "boundary_labels",
        "buildings",
        "land",
        "ocean",
        "place_labels",
        "pois",
        "street_labels",
        "street_labels_points",
        "streets",
        "water_polygons",
        "water_polygons_labels",
    ] {
        assert!(names.contains(&want), "no {want} in {names:?}");
    }
    assert!(has(&l, "place_labels", "point", "name", "Testtown".into()));
    assert!(has(&l, "place_labels", "point", "population", 12000i64.into()));
    assert!(has(&l, "pois", "point", "amenity", "cafe".into()));
    assert!(has(&l, "pois", "point", "cuisine", "coffee_shop".into()));
    // An address on a node, and on a building (at its centroid: a square is convex).
    assert!(has(&l, "addresses", "point", "housenumber", "5".into()));
    assert!(has(&l, "addresses", "point", "housenumber", "7".into()));
    assert!(has(&l, "streets", "line", "kind", "primary".into()));
    assert!(has(&l, "streets", "line", "kind", "rail".into()));
    assert!(has(&l, "street_labels", "line", "ref", "B1\nB22".into()));
    assert!(has(&l, "street_labels", "line", "ref_cols", 3i64.into()));
    assert!(has(&l, "street_labels_points", "point", "ref", "3".into()));
    assert!(has(&l, "water_polygons", "polygon", "kind", "water".into()));
    assert!(has(&l, "water_polygons_labels", "point", "name", "Pond".into()));
    // The forest is a multipolygon relation; the boundary a boundary relation, labelled at a
    // point on its surface, and its ways lines.
    assert!(has(&l, "land", "polygon", "kind", "forest".into()));
    assert!(has(&l, "boundary_labels", "point", "name", "State".into()));
    assert!(has(&l, "boundaries", "line", "admin_level", 4i64.into()));
    assert!(l["ocean"].iter().all(|(g, _)| *g == "polygon"));
}

#[test]
fn the_pond_is_about_200_by_220_metres() {
    let l = layers(Schema::Shortbread, 14);
    let (_, p) = l["water_polygons"].iter().find(|(_, p)| p.str("kind") == Some("water")).unwrap();
    // 0.002 degree of longitude at 50 degrees north by 0.002 of latitude: 143 m by 222 m.
    let a = p.float("way_area").unwrap();
    assert!((a - 143.3 * 222.4).abs() / a < 0.01, "{a}");
}

#[test]
fn below_their_zoom_labels_and_buildings_are_left_out() {
    let l = layers(Schema::Shortbread, 12);
    for gone in ["buildings", "addresses", "pois", "water_polygons_labels"] {
        assert!(!l.contains_key(gone), "{gone} at zoom 12");
    }
    assert!(l.contains_key("streets") && l.contains_key("place_labels"));
    // The ref of the junction from 12, street labels of primary roads from 12 too.
    assert!(has(&l, "street_labels", "line", "name", "Main Street".into()));
}

#[test]
fn the_equaltiles_schema_still_writes_its_own_layers() {
    let l = layers(Schema::EqualTiles, 14);
    let names: Vec<_> = l.keys().copied().collect();
    assert!(names.iter().all(|n| ["earth", "landuse", "water", "roads", "places"].contains(n)), "{names:?}");
    assert!(names.contains(&"roads") && names.contains(&"places"), "{names:?}");
    // Its land (earth) is written up to Norder 9 only.
    assert!(layers(Schema::EqualTiles, 9).contains_key("earth"));
}
