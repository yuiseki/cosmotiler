// A made-up town (tests/fixtures/shortbread-town.osm) read with the Shortbread schema: what lands
// in which layer of the zoom-14 tiles, through the whole reader (nodes, ways, relations, coast).

use std::collections::BTreeMap;

use cosmotiler::core::projection::WebMercator;
use cosmotiler::osm;
use cosmotiler::props::{Props, Val};
use cosmotiler::schema::{EqualTiles, Schema, Shortbread};
use cosmotiler::spill::Spill;
use cosmotiler::tiler::{self, TileGeom};

/// Each layer's features at zoom `z`: (geometry kind, properties), from every tile.
fn layers(schema: &dyn Schema, z: u8) -> BTreeMap<&'static str, Vec<(&'static str, Props)>> {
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
                    TileGeom::Points(_) => unreachable!("only house numbers of OpenMapTiles are joined"),
                    TileGeom::Point(_) => "point",
                    TileGeom::Lines(_) => "line",
                    TileGeom::Polygons(_) | TileGeom::Full { .. } => "polygon",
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
    let l = layers(&Shortbread, 14);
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
    let l = layers(&Shortbread, 14);
    let (_, p) = l["water_polygons"].iter().find(|(_, p)| p.str("kind") == Some("water")).unwrap();
    // 0.002 degree of longitude at 50 degrees north by 0.002 of latitude: 143 m by 222 m.
    let a = p.float("way_area").unwrap();
    assert!((a - 143.3 * 222.4).abs() / a < 0.01, "{a}");
}

#[test]
fn below_their_zoom_labels_and_buildings_are_left_out() {
    let l = layers(&Shortbread, 12);
    for gone in ["buildings", "addresses", "pois", "water_polygons_labels"] {
        assert!(!l.contains_key(gone), "{gone} at zoom 12");
    }
    assert!(l.contains_key("streets") && l.contains_key("place_labels"));
    // The ref of the junction from 12, street labels of primary roads from 12 too.
    assert!(has(&l, "street_labels", "line", "name", "Main Street".into()));
}

#[test]
fn the_equaltiles_schema_still_writes_its_own_layers() {
    let l = layers(&EqualTiles, 14);
    let names: Vec<_> = l.keys().copied().collect();
    assert!(names.iter().all(|n| ["earth", "landuse", "water", "roads", "places"].contains(n)), "{names:?}");
    assert!(names.contains(&"roads") && names.contains(&"places"), "{names:?}");
    // Its land (earth) is written up to Norder 9 only.
    assert!(layers(&EqualTiles, 9).contains_key("earth"));
}

#[test]
fn a_glacier_of_two_square_pixels_stays_below_the_highest_zoom() {
    // Planetiler keeps polygons of a pixel square and more below the highest zoom. Cosmotiler
    // left out those under 2 by 2 pixels, and with them the small glaciers and waters of
    // Antarctica from zoom 4 on: 426,450 tiles of the planet that Planetiler wrote were missing.
    use cosmotiler::schema::Shape;
    use cosmotiler::tiler::{FaceFeature, FaceGeom, pieces_of_sized};
    let made = Shortbread.way(&[("natural", "glacier")], Shape::polygon(1e6));
    let class = &made.iter().find(|(c, _)| Shortbread.layers()[c.layer as usize] == "water_polygons").unwrap().0;
    assert_eq!(class.min, 4);
    // A pixel of a 256-pixel tile at zoom 4, in face units.
    let px = 1.0 / 16.0 / 256.0;
    let square = |side: f64| {
        let (x, y) = (5.5 / 16.0, 3.5 / 16.0);
        let ring = vec![[x, y], [x + side * px, y], [x + side * px, y + side * px], [x, y + side * px], [x, y]];
        FaceFeature { face: 0, layer: class.layer, props: 0, min: 4, max: 14, geom: FaceGeom::Polygons(vec![(ring, vec![])]) }
    };
    let at_4 = |f: &FaceFeature, min_px| pieces_of_sized(f, 4, 14, min_px).filter(|(key, _)| key.0 == 4).count();
    // 1.5 pixels square: 2.25 square pixels.
    assert_eq!(at_4(&square(1.5), class.min_px), 1);
    assert_eq!(at_4(&square(1.5), None), 0, "the tiler's own minimum is 2 by 2 pixels");
    // Under a pixel square it goes, as in Planetiler.
    assert_eq!(at_4(&square(0.8), class.min_px), 0);
}
