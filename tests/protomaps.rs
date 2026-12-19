//! The Protomaps basemap schema against cases of its own tests (`tiles/src/test/java`, BSD-3-Clause,
//! Protomaps LLC and Kelso Cartography): names and scripts, and what objects make in each layer.

use cosmotiler::props::{Props, Val};
use cosmotiler::protomaps::names::{script, segments};
use cosmotiler::protomaps::{LAYERS, Protomaps};
use cosmotiler::qrank::QRank;
use cosmotiler::schema::{Class, Draw, Member, Schema, Shape};

fn in_layer(made: &[(Class, Draw)], layer: &str) -> Vec<(Props, u8, u8, Draw)> {
    let l = LAYERS.iter().position(|x| *x == layer).unwrap() as u8;
    made.iter().filter(|(c, _)| c.layer == l).map(|(c, d)| (c.props.clone(), c.min, c.max, *d)).collect()
}

fn one(v: Vec<(Props, u8, u8, Draw)>) -> (Props, u8, u8, Draw) {
    assert_eq!(v.len(), 1, "{v:?}");
    v.into_iter().next().unwrap()
}

fn s(p: &Props, k: &str) -> Option<String> {
    p.str(k).map(str::to_string)
}

/// A closed way of this many m² (world area for an equator-sized box), at a point.
fn polygon(area_world: f64, at: [f64; 2]) -> Shape {
    Shape { polygon: true, line: true, area_world, bbox_world: area_world, at: Some(at), ..Default::default() }
}

const NOWHERE: [f64; 2] = [0.0, 0.0];
const NEW_YORK: [f64; 2] = [-74.0, 40.7];

#[test]
fn scripts_as_java_names_them() {
    for (text, want) in [
        ("Berlin", "Latin"),
        ("دبي", "Arabic"),
        ("Скопје", "Cyrillic"),
        ("北京", "Han"),
        ("አዲስ አበባ", "Ethiopic"),
        ("서울", "Hangul"),
        ("Αθήνα", "Greek"),
        ("काठमाडौँ", "Devanagari"),
        ("תל אביב", "Hebrew"),
        ("123", "Generic"),
        ("Athens Αθήνα", "Mixed"),
        ("東京とうきょう", "Mixed-Japanese"),
    ] {
        assert_eq!(script(text), want, "{text}");
    }
}

#[test]
fn names_split_by_script() {
    assert_eq!(segments("つつじケ丘五丁目"), ["つつじケ丘五丁目"]);
    assert_eq!(segments("Tazaγart"), ["Tazaγart"]);
    assert_eq!(segments("Æлбортыхъæу"), ["Æлбортыхъæу"]);
    assert_eq!(segments("第2D區 Area 2D"), ["第2D區 Area 2D"]);
    assert_eq!(segments("Quartier 7 / حارة 7"), ["Quartier 7", "حارة 7"]);
    assert_eq!(segments("긴계단 (Gingyedan)"), ["긴계단", "Gingyedan"]);
    assert_eq!(segments("Casablanca ⴰⵏⴼⴰ الدار البيضاء"), ["Casablanca", "ⴰⵏⴼⴰ", "الدار البيضاء"]);
    assert_eq!(segments("Дугинка III"), ["Дугинка III"]);
}

#[test]
fn a_place_name_in_two_scripts_is_written_as_two_names() {
    let pm = Protomaps::new();
    let made = pm.node_at(&[("place", "city"), ("name", "Athens Αθήνα"), ("population", "600000")], NOWHERE);
    let (p, min, _, _) = one(in_layer(&made, "places"));
    assert_eq!(s(&p, "name").as_deref(), Some("Athens"));
    assert_eq!(s(&p, "name2").as_deref(), Some("Αθήνα"));
    assert_eq!(s(&p, "script2").as_deref(), Some("Greek"));
    assert_eq!(p.get("script"), None);
    assert_eq!(s(&p, "kind").as_deref(), Some("locality"));
    assert_eq!(s(&p, "kind_detail").as_deref(), Some("city"));
    assert_eq!(p.int("population_rank"), Some(11));
    assert_eq!(min, 7);
    assert_eq!(p.int("min_zoom"), Some(8));
}

#[test]
fn places_without_population_fall_back_and_come_later() {
    let pm = Protomaps::new();
    let made = pm.node_at(&[("place", "town"), ("name", "T")], NOWHERE);
    let (p, min, _, _) = one(in_layer(&made, "places"));
    assert_eq!(p.int("population"), Some(10000));
    assert_eq!(min, 9);
    // States are places only in some countries.
    assert!(in_layer(&pm.node_at(&[("place", "state"), ("name", "S")], NOWHERE), "places").is_empty());
    let made = pm.node_at(&[("place", "state"), ("name", "New York")], NEW_YORK);
    let (p, min, max, _) = one(in_layer(&made, "places"));
    assert_eq!(s(&p, "kind").as_deref(), Some("region"));
    assert_eq!((min, max), (8, 11));
}

#[test]
fn landuse_kinds_by_the_last_rule() {
    let pm = Protomaps::new();
    let kind = |t: &[(&str, &str)]| {
        in_layer(&pm.way(t, polygon(1e-9, NOWHERE)), "landuse").first().map(|(p, min, _, _)| (s(p, "kind").unwrap(), *min))
    };
    assert_eq!(kind(&[("aeroway", "aerodrome"), ("landuse", "industrial")]), Some(("aerodrome".into(), 2)));
    assert_eq!(kind(&[("area:aeroway", "runway")]), Some(("runway".into(), 2)));
    assert_eq!(kind(&[("landuse", "brownfield")]), Some(("industrial".into(), 2)));
    assert_eq!(kind(&[("landuse", "military"), ("military", "naval_base")]), Some(("naval_base".into(), 2)));
    assert_eq!(kind(&[("boundary", "national_park"), ("protect_class", "2")]), Some(("national_park".into(), 2)));
    assert_eq!(kind(&[("boundary", "national_park"), ("protect_class", "2"), ("protection_title", "State Park")]), Some(("park".into(), 2)));
    assert_eq!(kind(&[("highway", "pedestrian"), ("area", "yes")]), Some(("pedestrian".into(), 2)));
    assert_eq!(kind(&[("building", "yes")]), None);
}

#[test]
fn roads_by_kind_with_their_zooms() {
    let pm = Protomaps::new();
    let line = Shape { line: true, at: Some(NOWHERE), ..Default::default() };
    let road = |t: &[(&str, &str)]| in_layer(&pm.way(t, line), "roads").into_iter().next().unwrap();
    let (p, min, _, _) = road(&[("highway", "motorway"), ("ref", "A1"), ("name", "Autoroute")]);
    assert_eq!((s(&p, "kind").as_deref(), min), (Some("highway"), 3));
    assert_eq!(p.min_of("ref"), Some(7));
    assert_eq!(p.min_of("name"), Some(11));
    let (p, min, _, _) = road(&[("highway", "service"), ("service", "driveway")]);
    assert_eq!((s(&p, "kind").as_deref(), s(&p, "kind_detail").as_deref(), min), (Some("minor_road"), Some("service"), 13));
    let (p, min, _, _) = road(&[("highway", "footway"), ("footway", "sidewalk")]);
    assert_eq!((s(&p, "kind").as_deref(), s(&p, "kind_detail").as_deref(), min), (Some("path"), Some("sidewalk"), 14));
    let (p, _, _, _) = road(&[("highway", "primary_link"), ("bridge", "yes")]);
    assert_eq!(p.get("is_link"), Some(&Val::Bool(true)));
    assert_eq!(p.min_of("is_bridge"), Some(12));
    let (_, min, _, _) = road(&[("highway", "residential"), ("access", "private")]);
    assert_eq!(min, 15);
    let (p, min, _, _) = road(&[("railway", "tram")]);
    assert_eq!((s(&p, "kind").as_deref(), s(&p, "kind_detail").as_deref(), min), (Some("rail"), Some("tram"), 14));
    let (_, min, _, _) = road(&[("railway", "rail"), ("service", "yard")]);
    assert_eq!(min, 13);
    assert!(in_layer(&pm.way(&[("highway", "construction")], line), "roads").is_empty());
}

#[test]
fn us_routes_bring_roads_forward_and_order_their_shields() {
    let pm = Protomaps::new();
    let line = Shape { line: true, at: Some(NEW_YORK), ..Default::default() };
    let us = [("type", "route"), ("route", "road"), ("network", "US:US"), ("ref", "1")];
    let i = [("type", "route"), ("route", "road"), ("network", "US:I"), ("ref", "95")];
    let rels = [Member { id: 1, role: "", tags: &us }, Member { id: 2, role: "", tags: &i }];
    let made = pm.way_in(&[("highway", "primary")], line, &rels);
    let (p, min, _, _) = in_layer(&made, "roads").into_iter().next().unwrap();
    assert_eq!(min, 3);
    assert_eq!(s(&p, "network").as_deref(), Some("US:I"));
    assert_eq!(s(&p, "shield_text").as_deref(), Some("95"));
    assert_eq!(s(&p, "network_2").as_deref(), Some("US:US"));
    assert_eq!(s(&p, "shield_text_2").as_deref(), Some("1"));
}

#[test]
fn pois_by_kind_size_and_qrank() {
    let pm = Protomaps::new();
    let poi = |t: &[(&str, &str)]| in_layer(&pm.node_at(t, NOWHERE), "pois").into_iter().next();
    let (p, min, _, _) = poi(&[("amenity", "hospital"), ("name", "H")]).unwrap();
    assert_eq!((s(&p, "kind").as_deref(), min, p.int("min_zoom")), (Some("hospital"), 12, Some(13)));
    let (p, min, _, _) = poi(&[("highway", "bus_stop")]).unwrap();
    assert_eq!((s(&p, "kind").as_deref(), min, p.int("min_zoom")), (Some("bus_stop"), 15, Some(18)));
    let (p, _, _, _) = poi(&[("natural", "peak"), ("ele", "569 m"), ("name", "P")]).unwrap();
    assert_eq!(p.int("elevation"), Some(569));
    let (p, _, _, _) = poi(&[("amenity", "restaurant"), ("cuisine", "pizza"), ("name", "R")]).unwrap();
    assert_eq!(s(&p, "kind_detail").as_deref(), Some("pizza"));
    assert!(poi(&[("barrier", "gate")]).is_none());
    // A named park of about 2 km² (box area over 70 m²: ~28,600): zoom 11.
    let park = 2e6 / (40_075_016.685_578_49f64 * 40_075_016.685_578_49);
    let made = pm.way(&[("leisure", "park"), ("name", "Park")], polygon(park, NOWHERE));
    let (_, min, _, d) = in_layer(&made, "pois").into_iter().next().unwrap();
    assert_eq!((min, d), (11, Draw::PointOnSurface));
    // QRank brings a station forward.
    pm.keep_qrank(QRank::from_csv("Entity,QRank\nQ8888,100000\n", 0).unwrap());
    let (_, min, _, _) = poi(&[("railway", "station"), ("name", "S"), ("wikidata", "Q8888")]).unwrap();
    assert_eq!(min, 10);
}

#[test]
fn water_lines_polygons_and_labels() {
    let pm = Protomaps::new();
    let line = Shape { line: true, ..Default::default() };
    let made = pm.way(&[("waterway", "river"), ("name", "R")], line);
    let (p, min, _, d) = in_layer(&made, "water").into_iter().next().unwrap();
    assert_eq!((s(&p, "kind").as_deref(), min, d), (Some("river"), 9, Draw::Line));
    // A named lake: its polygon from 6, its label by area.
    let lake = 5e6 / (40_075_016.685_578_49f64 * 40_075_016.685_578_49);
    let made = pm.way(&[("natural", "water"), ("water", "pond"), ("name", "L")], polygon(lake, NOWHERE));
    let w = in_layer(&made, "water");
    assert_eq!(w.len(), 2);
    assert_eq!((w[0].1, w[0].3, s(&w[0].0, "kind_detail").as_deref()), (6, Draw::Polygon, Some("lake")));
    // 5 km² is about 71 times 70,000 m²: past 4³ (zoom 12).
    assert_eq!((w[1].1, w[1].3), (12, Draw::PointOnSurface));
    assert!(in_layer(&pm.way(&[("natural", "water"), ("covered", "yes")], polygon(lake, NOWHERE)), "water").is_empty());
}

#[test]
fn buildings_heights_and_parts() {
    let pm = Protomaps::new();
    let made = pm.way(&[("building", "yes"), ("building:levels", "3"), ("addr:housenumber", "12")], polygon(1e-12, NOWHERE));
    let b = in_layer(&made, "buildings");
    assert_eq!(b.len(), 2);
    assert_eq!((b[0].0.float("height"), b[0].1), (Some(11.0), 11));
    assert_eq!((s(&b[1].0, "kind").as_deref(), b[1].1, b[1].3), (Some("address"), 15, Draw::Centroid));
    let made = pm.way(&[("building:part", "roof"), ("height", "10,5"), ("min_height", "4")], polygon(1e-12, NOWHERE));
    let (p, min, _, _) = in_layer(&made, "buildings").into_iter().next().unwrap();
    assert_eq!((s(&p, "kind").as_deref(), min, p.float("height"), p.float("min_height")), (Some("building_part"), 14, Some(10.5), Some(4.0)));
}

#[test]
fn boundaries_take_the_lowest_admin_level_of_their_relations() {
    let pm = Protomaps::new();
    let line = Shape { line: true, ..Default::default() };
    let r4 = [("type", "boundary"), ("boundary", "administrative"), ("admin_level", "4")];
    let r8 = [("type", "boundary"), ("boundary", "administrative"), ("admin_level", "8")];
    let rels = [Member { id: 1, role: "outer", tags: &r8 }, Member { id: 2, role: "outer", tags: &r4 }];
    let made = pm.way_in(&[], line, &rels);
    let (p, min, _, _) = in_layer(&made, "boundaries").into_iter().next().unwrap();
    assert_eq!((s(&p, "kind").as_deref(), p.int("kind_detail"), min), (Some("region"), Some(4), 6));
    assert!(in_layer(&pm.way_in(&[("natural", "coastline")], line, &rels), "boundaries").is_empty());
}

#[test]
fn natural_earth_draws_low_zooms() {
    use cosmotiler::geom::Geom;
    let pm = Protomaps::new();
    let line = [Geom::Line(vec![[0.0, 0.0], [1.0, 1.0]])];
    let made = pm.natural_earth("ne_10m_admin_0_boundary_lines_land", &[("featurecla", "International boundary (verify)"), ("min_zoom", "2.0"), ("brk_a3", "FRA")], &line);
    let (p, min, max, _) = in_layer(&made, "boundaries").into_iter().next().unwrap();
    assert_eq!((s(&p, "kind").as_deref(), min, max, s(&p, "brk_a3").as_deref()), (Some("country"), 1, 5, Some("FRA")));
    let area = [Geom::Area(vec![(vec![[0.0, 0.0], [1.0, 0.0], [1.0, 1.0], [0.0, 0.0]], vec![])])];
    let made = pm.natural_earth("ne_50m_lakes", &[("featurecla", "Lake"), ("min_zoom", "1.7")], &area);
    let (_, min, max, _) = in_layer(&made, "water").into_iter().next().unwrap();
    assert_eq!((min, max), (2, 4));
    let made = pm.natural_earth("ne_10m_land", &[], &area);
    assert_eq!(in_layer(&made, "earth").into_iter().map(|x| (x.1, x.2)).collect::<Vec<_>>(), [(5, 5)]);
}

#[test]
fn boundary_relations_are_areas_as_in_planetiler() {
    let pm = Protomaps::new();
    let area = 1e-9;
    for ty in ["multipolygon", "boundary", "land_area"] {
        let made = pm.relation(&[("type", ty), ("boundary", "administrative"), ("admin_level", "8"), ("name", "Monaco")], polygon(area, NOWHERE));
        let pois = in_layer(&made, "pois");
        assert_eq!(pois.len(), 1, "{ty}");
        assert_eq!(s(&pois[0].0, "kind").as_deref(), Some("administrative"), "{ty}");
    }
    assert!(pm.relation(&[("type", "route"), ("route", "bus"), ("name", "1")], polygon(area, NOWHERE)).is_empty());
}

#[test]
fn small_polygons_and_holes_go_as_planetiler_extracts_them() {
    use cosmotiler::protomaps::filter_polygons;
    use cosmotiler::tiler::{TileFeature, TileGeom};
    // Squares of side d pixels (16 units each).
    let sq = |x: i32, d: i32| vec![[x, 0], [x + d * 16, 0], [x + d * 16, d * 16], [x, d * 16], [x, 0]];
    let water = LAYERS.iter().position(|l| *l == "water").unwrap() as u8;
    let roads = LAYERS.iter().position(|l| *l == "roads").unwrap() as u8;
    let fs = vec![
        TileFeature { layer: water, props: 0, geom: TileGeom::Polygons(vec![(sq(0, 4)), sq(200, 1)].into_iter().map(|o| vec![o]).collect()) },
        TileFeature { layer: water, props: 1, geom: TileGeom::Polygons(vec![vec![sq(400, 1)]]) },
        TileFeature { layer: roads, props: 2, geom: TileGeom::Polygons(vec![vec![sq(600, 1)]]) },
        // A hole of 1 px² is not larger than 1: it goes; one of 4 px² stays.
        TileFeature { layer: water, props: 3, geom: TileGeom::Polygons(vec![vec![sq(1000, 10), sq(1016, 1), sq(1100, 2)]]) },
    ];
    let out = filter_polygons(fs, "water", 1.0);
    assert_eq!(out.len(), 3);
    let TileGeom::Polygons(ps) = &out[0].geom else { panic!() };
    assert_eq!(ps.len(), 1);
    assert_eq!(out[1].layer, roads);
    let TileGeom::Polygons(ps) = &out[2].geom else { panic!() };
    assert_eq!(ps[0].len(), 2);
}
