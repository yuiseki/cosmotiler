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
    assert_eq!(names, ["shortbread", "openmaptiles", "equaltiles"]);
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
fn shortbread_thins_place_labels_below_the_top_zoom_and_others_leave_tiles_alone() {
    use cosmotiler::schema::{EqualTiles, Shortbread};
    use cosmotiler::shortbread::layer;
    use cosmotiler::tiler::{TileFeature, TileGeom};
    // Two towns in the same eighth of the tile: the more populous one stays.
    let props = vec![Props::new().with("population", 100i64), Props::new().with("population", 5000i64)];
    let pl = layer("place_labels");
    let fs = || vec![TileFeature { layer: pl, props: 0, geom: TileGeom::Point([10, 10]) }, TileFeature { layer: pl, props: 1, geom: TileGeom::Point([20, 20]) }];
    let low = Shortbread.tile(10, 14, fs(), &mut TileProps::new(&props));
    assert_eq!(low.len(), 1);
    assert_eq!(low[0].props, 1);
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
