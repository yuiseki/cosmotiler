//! Which features of a tile become one: those the profile a schema follows merges, by layer and
//! zoom, and no others. A building, a field or a street stays a feature of its own where
//! Planetiler's profile leaves it one.

use cosmotiler::core::projection::WebMercator;
use cosmotiler::geom::{Geom, one_of};
use cosmotiler::osm::Feature;
use cosmotiler::props::{Props, TileProps};
use cosmotiler::schema::{self, Class};
use cosmotiler::tiler::{self, TileFeature, TileGeom};

/// A square of `d` pixels at (`x`, `y`) pixels.
fn sq(x: f64, y: f64, d: f64) -> TileGeom {
    let u = |v: f64| (v * 16.0).round() as i32;
    TileGeom::Polygons(vec![vec![vec![[u(x), u(y)], [u(x + d), u(y)], [u(x + d), u(y + d)], [u(x), u(y + d)], [u(x), u(y)]]]])
}

fn line(x0: i32, x1: i32) -> TileGeom {
    TileGeom::Lines(vec![vec![[x0 * 16, 800], [x1 * 16, 800]]])
}

/// The features `geoms` of one layer, each with its own properties, are at `zoom` after the
/// tiler and the schema.
fn tiled(schema: &str, layer: &str, zoom: u8, features: Vec<(Props, TileGeom)>) -> Vec<(Props, TileGeom)> {
    let s = schema::by_name(schema).unwrap();
    let layer = schema::layer_index(s, layer).unwrap();
    let props: Vec<Props> = features.iter().map(|(p, _)| p.clone()).collect();
    let pieces = features.into_iter().enumerate().map(|(i, (_, geom))| ((zoom, 0, 5, 5), TileFeature { layer, props: i as u32, geom })).collect();
    let tiler::Tiled { tiles, props } = tiler::group_for(pieces, &props[..], s);
    let mut tp = TileProps::new(&props);
    let fs = s.tile(zoom, 15, tiles.into_values().next().unwrap(), &mut tp);
    fs.into_iter().map(|f| (tp.get(f.props).clone(), f.geom)).collect()
}

/// How many features two far apart of the same properties are.
fn two(schema: &str, layer: &str, zoom: u8, p: Props, a: TileGeom, b: TileGeom) -> usize {
    tiled(schema, layer, zoom, vec![(p.clone(), a), (p, b)]).len()
}

fn squares(schema: &str, layer: &str, zoom: u8, p: Props) -> usize {
    two(schema, layer, zoom, p, sq(10.0, 10.0, 20.0), sq(100.0, 100.0, 20.0))
}

fn lines(schema: &str, layer: &str, zoom: u8, p: Props) -> usize {
    two(schema, layer, zoom, p, line(10, 50), line(50, 90))
}

#[test]
fn protomaps_merges_buildings_below_zoom_15_and_land_use_up_to_6() {
    let building = || Props::new().with("kind", "building");
    assert_eq!(squares("protomaps", "buildings", 15, building()), 2);
    assert_eq!(squares("protomaps", "buildings", 14, building()), 1);
    let park = || Props::new().with("kind", "park");
    assert_eq!(squares("protomaps", "landuse", 15, park()), 2);
    assert_eq!(squares("protomaps", "landuse", 7, park()), 2);
    assert_eq!(squares("protomaps", "landuse", 6, park()), 1);
    for layer in ["water", "earth", "landcover"] {
        assert_eq!(squares("protomaps", layer, 15, park()), 1, "{layer}");
    }
    for layer in ["roads", "boundaries", "water"] {
        assert_eq!(lines("protomaps", layer, 15, park()), 1, "{layer}");
    }
    // Only polygons are merged there.
    assert_eq!(lines("protomaps", "earth", 15, park()), 2);
}

#[test]
fn protomaps_merges_buildings_whose_rounded_heights_are_the_same() {
    let h = |h: f64| Props::new().with("kind", "building").with("height", h);
    // 9 and 11 m are both 10 m at zoom 14 (to 5 m); 0.25 pixels apart, they become one polygon.
    let fs = |z| tiled("protomaps", "buildings", z, vec![(h(9.0), sq(10.0, 10.0, 20.0)), (h(11.0), sq(30.25, 10.0, 20.0)), (h(20.0), sq(100.0, 10.0, 20.0))]);
    let got = fs(14);
    assert_eq!(got.len(), 2, "{got:?}");
    let ten = got.iter().find(|(p, _)| p.float("height") == Some(10.0)).unwrap();
    assert!(matches!(&ten.1, TileGeom::Polygons(ps) if ps.len() == 1), "{ten:?}");
    assert_eq!(fs(15).len(), 3);
}

#[test]
fn protomaps_measures_the_land_use_it_drops_by_the_box_of_the_whole_feature() {
    let u = |v: f64| (v * 16.0).round() as i32;
    let ring = |x: f64, d: f64| vec![vec![[u(x), u(10.0)], [u(x + d), u(10.0)], [u(x + d), u(10.0 + d)], [u(x), u(10.0 + d)], [u(x), u(10.0)]]];
    // Two squares of one pixel, each under the 1.56 square pixels of a feature kept, but far
    // apart: the box of the two is larger.
    let wood = Props::new().with("kind", "wood");
    let both = TileGeom::Polygons(vec![ring(10.0, 1.0), ring(60.0, 1.0)]);
    let got = tiled("protomaps", "landuse", 10, vec![(wood.clone(), both.clone()), (wood, TileGeom::Polygons(vec![ring(90.0, 1.0)]))]);
    assert_eq!(got.into_iter().map(|(_, g)| g).collect::<Vec<_>>(), [both]);
}

#[test]
fn openmaptiles_merges_what_its_profile_merges() {
    let class = |c: &str| Props::new().with("class", c);
    let sub = |c: &str, s: &str| Props::new().with("class", c).with("subclass", s);
    assert_eq!(squares("openmaptiles", "building", 14, Props::new()), 1);
    assert_eq!(squares("openmaptiles", "water", 14, class("lake")), 1);
    assert_eq!(squares("openmaptiles", "landuse", 14, class("residential")), 1);
    assert_eq!(squares("openmaptiles", "landuse", 14, class("school")), 2);
    assert_eq!(squares("openmaptiles", "park", 4, class("national_park")), 1);
    assert_eq!(squares("openmaptiles", "park", 5, class("national_park")), 2);
    assert_eq!(squares("openmaptiles", "landcover", 14, sub("wood", "wood")), 2);
    assert_eq!(squares("openmaptiles", "landcover", 12, sub("wood", "wood")), 2);
    assert_eq!(squares("openmaptiles", "landcover", 12, sub("wood", "wood").with("_few_points", 1i64)), 1);
    assert_eq!(squares("openmaptiles", "landcover", 9, sub("wood", "wood")), 1);
    assert_eq!(squares("openmaptiles", "landcover", 9, sub("grass", "park")), 2);
    assert_eq!(squares("openmaptiles", "landcover", 7, sub("grass", "park")), 1);
    assert_eq!(squares("openmaptiles", "aeroway", 14, class("apron")), 2);
    assert_eq!(lines("openmaptiles", "waterway", 14, class("river")), 2);
    assert_eq!(lines("openmaptiles", "waterway", 11, class("river")), 1);
    assert_eq!(lines("openmaptiles", "boundary", 14, Props::new().with("admin_level", 4i64)), 1);
    assert_eq!(lines("openmaptiles", "transportation", 14, class("minor")), 1);
    // One-way roads are never joined to another.
    assert_eq!(lines("openmaptiles", "transportation", 14, class("minor").with("oneway", 1i64)), 2);
    assert_eq!(lines("openmaptiles", "transportation", 14, class("minor").with("oneway", -1i64)), 2);
}

#[test]
fn shortbread_and_overture_merge_nothing_but_the_sea() {
    let kind = || Props::new().with("kind", "x");
    for (schema, polygons, line) in [("shortbread", "buildings", "streets"), ("overture", "building", "segment")] {
        for zoom in [8, 14] {
            assert_eq!(squares(schema, polygons, zoom, kind()), 2, "{schema}");
            assert_eq!(lines(schema, line, zoom, kind()), 2, "{schema}");
        }
    }
    // Cut into pieces to be drawn in parallel: not features of their own.
    assert_eq!(squares("shortbread", "ocean", 14, Props::new()), 1);
}

#[test]
fn equaltiles_merges_everything() {
    let s = schema::by_name("equaltiles").unwrap();
    for (layer, name) in s.layers().iter().enumerate() {
        assert!(!s.keeps_apart(layer as u8, 14, &Props::new(), &sq(0.0, 0.0, 1.0)), "{name}");
    }
}

#[test]
fn an_object_of_many_lines_is_one_feature() {
    let geoms = vec![Geom::Line(vec![[10.0, 10.0], [10.001, 10.0]]), Geom::Line(vec![[10.002, 10.0], [10.003, 10.0]])];
    let geoms = one_of(geoms);
    assert_eq!(geoms.len(), 1);
    let class = Class { layer: 0, props: Props::new(), min: 10, max: 10, min_px: None };
    let (fs, _) = tiler::project_one_with(&WebMercator, &Feature { class, geom: geoms.into_iter().next().unwrap() }, 0);
    let pieces: Vec<_> = fs.iter().flat_map(|f| tiler::pieces_of(f, 10, 10)).collect();
    assert!(matches!(pieces.as_slice(), [(_, TileFeature { geom: TileGeom::Lines(ls), .. })] if ls.len() == 2), "{pieces:?}");
}

#[test]
fn openmaptiles_drops_lines_and_areas_as_small_as_its_profile_does() {
    use cosmotiler::schema::Shape;
    let s = schema::by_name("openmaptiles").unwrap();
    let min_px = |t: &[(&str, &str)], shape| s.way(t, shape)[0].0.min_px.unwrap();
    assert_eq!(min_px(&[("waterway", "stream")], Shape::line()), [(11, 0.0), (u8::MAX, 1.0)]);
    assert_eq!(min_px(&[("aeroway", "taxiway")], Shape::line()), [(u8::MAX, 1.0)]);
    assert_eq!(min_px(&[("aeroway", "apron")], Shape::polygon(1.0)), [(u8::MAX, 2.0)]);
    assert_eq!(min_px(&[("building", "yes")], Shape::polygon(1.0)), [(u8::MAX, 0.1)]);
}

/// The features of the one tile `cosmotiler vector` makes of two streets end to end.
fn from_the_command(args: &[&str]) -> usize {
    let dir = tempfile::tempdir().unwrap();
    let input = dir.path().join("in.geojsonl");
    let street = |x0: f64, x1: f64| {
        format!(r#"{{"type":"Feature","properties":{{"layer":"streets","kind":"x"}},"geometry":{{"type":"LineString","coordinates":[[{x0},0.001],[{x1},0.001]]}}}}"#)
    };
    std::fs::write(&input, format!("{}\n{}\n", street(0.001, 0.005), street(0.005, 0.01))).unwrap();
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_cosmotiler"))
        .arg("vector")
        .arg(&input)
        .arg(dir.path().join("out.pmtiles"))
        .args(["--projection", "mercator", "--min-zoom", "14", "--max-zoom", "14", "--cache"])
        .arg(dir.path().join("cache"))
        .args(args)
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&out.stderr).into_owned() + &String::from_utf8_lossy(&out.stdout);
    assert!(out.status.success(), "{text}");
    let words: Vec<&str> = text.split_whitespace().collect();
    let at = words.iter().rposition(|w| *w == "features,").unwrap_or_else(|| panic!("{text}"));
    words[at - 1].parse().unwrap_or_else(|_| panic!("{text}"))
}

#[test]
fn join_features_makes_those_of_the_same_attributes_one() {
    assert_eq!(from_the_command(&[]), 2);
    assert_eq!(from_the_command(&["--join-features"]), 1);
}

#[test]
fn openmaptiles_tells_waters_apart_by_their_id() {
    use cosmotiler::schema::Shape;
    let s = schema::by_name("openmaptiles").unwrap();
    let pond = |id| {
        let made = s.way(&[("natural", "water")], Shape { id, ..Shape::polygon(1.0) });
        made.into_iter().find(|(c, _)| c.layer == schema::layer_index(s, "water").unwrap()).unwrap().0.props
    };
    assert_eq!(pond(7).int("id"), Some(7));
    let of = |a, b| tiled("openmaptiles", "water", 14, vec![(pond(a), sq(10.0, 10.0, 20.0)), (pond(b), sq(100.0, 100.0, 20.0))]).len();
    assert_eq!((of(7, 8), of(7, 7)), (2, 1));
}
