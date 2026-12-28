// Schemas are plug-ins of equal standing: the reader, the GeoJSON source, the encoder and the
// command know them only through the Schema trait. Shortbread is the default and listed first.

use std::collections::BTreeMap;

use cosmotiler::core::projection::WebMercator;
use cosmotiler::osm;
use cosmotiler::props::{Props, TileProps, Val};
use cosmotiler::schema::{self, Class, Draw, Made, Schema, Shape};
use cosmotiler::spill::Spill;
use cosmotiler::tiler;

#[test]
fn shortbread_comes_first_and_is_the_default() {
    let names: Vec<_> = schema::all().iter().map(|s| s.name()).collect();
    assert_eq!(names, ["shortbread", "openmaptiles", "protomaps", "equaltiles", "overture"]);
    assert_eq!(schema::default_schema().name(), "shortbread");
    for s in schema::all() {
        assert_eq!(schema::by_name(s.name()).unwrap().name(), s.name());
    }
    assert!(schema::by_name("no-such-schema").is_none());
}

#[test]
fn every_schema_names_its_layers_once_and_points_into_them() {
    for s in schema::all() {
        let layers = s.layers();
        let mut seen = layers.to_vec();
        seen.sort();
        seen.dedup();
        assert_eq!(seen.len(), layers.len(), "{}: a layer named twice", s.name());
        for c in [s.land(), s.ocean()].into_iter().flatten() {
            assert!((c.layer as usize) < layers.len(), "{}", s.name());
        }
        assert!(schema::layer_index(s, s.geojson_layer()).is_some(), "{}", s.name());
    }
}

/// A schema made here and nowhere else: if the reader handles it, it handles any schema.
struct Named;

const NAMED_LAYERS: [&str; 3] = ["land", "sea", "named"];

fn named(t: &[(&str, &str)], draw: Draw) -> Made {
    let Some(n) = t.iter().find(|(k, _)| *k == "name").map(|(_, v)| *v) else { return vec![] };
    vec![(Class { layer: 2, props: Props::new().with("name", n), min: 0, max: u8::MAX, min_px: None }, draw)]
}

impl Schema for Named {
    fn name(&self) -> &'static str {
        "named"
    }
    fn layers(&self) -> &'static [&'static str] {
        &NAMED_LAYERS
    }
    fn node(&self, t: &[(&str, &str)]) -> Made {
        named(t, Draw::Point)
    }
    fn way(&self, t: &[(&str, &str)], shape: Shape) -> Made {
        if shape.polygon { named(t, Draw::PointOnSurface) } else { named(t, Draw::Line) }
    }
    fn relation(&self, t: &[(&str, &str)], _: Shape) -> Made {
        named(t, Draw::Centroid)
    }
    fn land(&self) -> Option<Class> {
        Some(Class { layer: 0, props: Props::new(), min: 0, max: u8::MAX, min_px: None })
    }
    fn ocean(&self) -> Option<Class> {
        Some(Class { layer: 1, props: Props::new(), min: 0, max: u8::MAX, min_px: None })
    }
    fn geojson_layer(&self) -> &'static str {
        "named"
    }
}

#[test]
fn a_schema_made_outside_the_crate_reads_the_town() {
    let dir = tempfile::tempdir().unwrap();
    let mut spill = Spill::create(dir.path()).unwrap();
    let path = std::path::Path::new("tests/fixtures/shortbread-town.osm.pbf");
    let (props, _) = osm::read_schema(&Named, &WebMercator, path, dir.path(), 14, 14, &mut spill).unwrap();
    let mut found: BTreeMap<&str, Vec<Props>> = BTreeMap::new();
    for b in spill.finish().unwrap().iter() {
        let tiler::Tiled { tiles, props: tp } = tiler::group(b.read().unwrap(), &props);
        for f in tiles.values().flatten() {
            found.entry(NAMED_LAYERS[f.layer as usize]).or_default().push(tp[f.props as usize].clone());
        }
    }
    assert!(found.contains_key("land") && found.contains_key("sea"), "{:?}", found.keys());
    let names: Vec<_> = found["named"].iter().filter_map(|p| p.str("name")).collect();
    // A node, a way, a closed way, a multipolygon and a boundary relation.
    for n in ["Testtown", "Main Street", "Pond", "Wood", "State"] {
        assert!(names.contains(&n), "{n} not in {names:?}");
    }
    assert!(found["named"].iter().all(|p| matches!(p.attrs[0].val, Val::Str(_))));
}

#[test]
fn shortbread_keeps_every_place_label_at_every_zoom_as_planetiler_does() {
    use cosmotiler::schema::{EqualTiles, Shortbread};
    use cosmotiler::shortbread::layer;
    use cosmotiler::tiler::{TileFeature, TileGeom};
    // Two towns in the same eighth of the tile: shortbread.yml has no label grid, so Planetiler
    // writes both, and so does Cosmotiler (it used to keep the more populous one only).
    let props = vec![Props::new().with("population", 100i64), Props::new().with("population", 5000i64)];
    let pl = layer("place_labels");
    let fs = || vec![TileFeature { layer: pl, props: 0, geom: TileGeom::Point([10, 10]) }, TileFeature { layer: pl, props: 1, geom: TileGeom::Point([20, 20]) }];
    assert_eq!(Shortbread.tile(10, 14, fs(), &mut TileProps::new(&props)).len(), 2);
    assert_eq!(Shortbread.tile(14, 14, fs(), &mut TileProps::new(&props)).len(), 2);
    assert_eq!(EqualTiles.tile(10, 14, fs(), &mut TileProps::new(&props)).len(), 2);
    assert_eq!(Named.tile(10, 14, fs(), &mut TileProps::new(&props)).len(), 2);
}

#[test]
fn openmaptiles_reads_lengths_names_and_house_numbers_as_planetiler_does() {
    use cosmotiler::openmaptiles::util::{meters, names, only_latin, remove_latin};
    use cosmotiler::openmaptiles::housenumber::display;
    assert_eq!(meters("12"), Some(12.0));
    assert_eq!(meters("12 m"), Some(12.0));
    assert_eq!(meters("1.5km"), Some(1500.0));
    assert_eq!(meters("10 ft"), Some(3.048));
    assert!((meters("15'3\"").unwrap() - (15.0 * 0.3048 + 3.0 * 0.0254)).abs() < 1e-9);
    assert_eq!(meters("about 30m"), Some(30.0));
    assert_eq!(meters("tall"), None);
    assert!(only_latin("Rue de l'Église 12"));
    assert!(!only_latin("東京駅"));
    assert_eq!(remove_latin("東京 (Tokyo)").as_deref(), Some("東京"));
    assert_eq!(display("1;3;5"), "1–5");
    assert_eq!(display("2a;2c"), "2a–2c");
    assert_eq!(display("7"), "7");
    let mut p = Props::new();
    names(&mut p, &[("name", "東京"), ("name:en", "Tokyo"), ("name:ja", "東京"), ("name:xx-bad", "x")]);
    assert_eq!(p.str("name_en"), Some("Tokyo"));
    assert_eq!(p.str("name_de"), Some("東京"));
    assert_eq!(p.str("name:latin"), Some("Tokyo"));
    assert_eq!(p.str("name:nonlatin"), Some("東京"));
    assert_eq!(p.str("name_int"), Some("Tokyo"));
    assert_eq!(p.str("name:ja"), Some("東京"));
}

#[test]
fn openmaptiles_reads_ways_with_their_route_and_boundary_relations() {
    use cosmotiler::openmaptiles::{OpenMapTiles, layer};
    use cosmotiler::schema::Member;
    let of = |made: &Made, name: &str| -> Vec<(Props, u8)> { made.iter().filter(|(c, _)| c.layer == layer(name)).map(|(c, _)| (c.props.clone(), c.min)).collect() };
    let s = OpenMapTiles::new();

    // A motorway of the Interstate network: network and ref from the relation, from zoom 4;
    // layer only from zoom 9 (the road is long enough).
    let route = [("type", "route"), ("route", "road"), ("network", "US:I"), ("ref", "95")];
    assert!(s.reads_members(&route));
    let rels = [Member { id: 1, role: "", tags: &route }];
    let made = s.way_in(&[("highway", "motorway"), ("ref", "I 95"), ("layer", "1"), ("oneway", "yes")], Shape { length_world: 0.01, ..Shape::line() }, &rels);
    let roads = of(&made, "transportation");
    assert_eq!(roads.len(), 1);
    let (p, min) = &roads[0];
    assert_eq!(*min, 4);
    assert_eq!(p.str("class"), Some("motorway"));
    assert_eq!(p.str("network"), Some("us-interstate"));
    assert!(p.at(8).get("layer").is_none());
    assert_eq!(p.at(9).get("layer"), Some(&Val::Int(1)));
    assert!(p.at(11).get("oneway").is_none());
    assert_eq!(p.at(12).get("oneway"), Some(&Val::Int(1)));
    let names = of(&made, "transportation_name");
    assert_eq!(names.len(), 1);
    assert_eq!(names[0].0.str("ref"), Some("95"));
    assert_eq!(names[0].0.str("route_1_network"), Some("US:I"));
    assert_eq!(names[0].1, 6);
    // A name line of any size is kept to be merged with those it meets (Planetiler's
    // setMinPixelSize(0)): a way shorter than a unit of the tile's grid still joins its
    // neighbours, which otherwise end a unit apart and are dropped as too short one by one.
    let (class, _) = made.iter().find(|(c, _)| c.layer == cosmotiler::openmaptiles::layer("transportation_name")).unwrap();
    assert_eq!(class.min_px.map(|t| t.iter().all(|(_, px)| *px == 0.0)), Some(true));

    // A path: zoom 14 alone, 13 with a name, 12 in a regional hiking route.
    let path = |t: &[(&str, &str)], rels: &[Member<'_>]| of(&s.way_in(t, Shape::line(), rels), "transportation")[0].1;
    assert_eq!(path(&[("highway", "path")], &[]), 14);
    assert_eq!(path(&[("highway", "path"), ("name", "Sentier")], &[]), 13);
    let hiking = [("type", "route"), ("route", "hiking"), ("network", "rwn")];
    assert_eq!(path(&[("highway", "path")], &[Member { id: 2, role: "", tags: &hiking }]), 12);

    // A border of a state and a city: the lowest admin level, from zoom 5.
    let state = [("type", "boundary"), ("boundary", "administrative"), ("admin_level", "4")];
    let city = [("type", "boundary"), ("boundary", "administrative"), ("admin_level", "8")];
    assert!(s.reads_members(&state));
    let made = s.way_in(&[], Shape::line(), &[Member { id: 3, role: "outer", tags: &city }, Member { id: 4, role: "outer", tags: &state }]);
    let borders = of(&made, "boundary");
    assert_eq!(borders.len(), 1);
    assert_eq!(borders[0].0.get("admin_level"), Some(&Val::Int(4)));
    assert_eq!(borders[0].1, 5);
    // Not a member of any: no border.
    assert!(of(&s.way(&[], Shape::line()), "boundary").is_empty());
}
