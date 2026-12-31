// The fast MLT encoding writes the same features as the default (web) one: only how the streams
// are coded differs.

use cosmotiler::schema::Props;
use cosmotiler::tiler::{self, MltProfile, TileFeature, TileGeom};
use mlt_core::geojson::FeatureCollection;
use mlt_core::{Decoder, Parser};

fn decode(bytes: &[u8]) -> FeatureCollection {
    let mut parser = Parser::default();
    let mut dec = Decoder::default();
    let layers = parser.parse_layers(bytes).unwrap();
    let parsed: Vec<_> = layers.into_iter().map(|l| l.decode_all(&mut dec).unwrap()).collect();
    FeatureCollection::from_layers(parsed, &mut dec).unwrap()
}

fn props(i: usize) -> Props {
    let mut p = Props::new().with("kind", ["primary", "residential", "water", "forest"][i % 4]);
    if i.is_multiple_of(3) {
        p.set("kind_detail", format!("detail{}", i % 5), 0);
    }
    if i.is_multiple_of(2) {
        p.set("name", format!("通り {i}"), 0);
    }
    if i.is_multiple_of(7) {
        p.set("ref", format!("R{i}"), 0);
    }
    if i.is_multiple_of(5) {
        p.set("layer", i as i64 % 3 - 1, 0);
    }
    if i.is_multiple_of(11) {
        p.set("is_bridge", true, 0);
    }
    if i.is_multiple_of(13) {
        p.set("is_tunnel", true, 0);
    }
    if i.is_multiple_of(17) {
        p.set("way_area", i as f64 * 1.5, 0);
    }
    p
}

fn features(n: usize) -> (Vec<TileFeature>, Vec<Props>) {
    let mut fs = vec![];
    for i in 0..n {
        let x = (i * 37 % 4000) as i32;
        let geom = match i % 4 {
            0 => TileGeom::Point([x, 4096 - x]),
            1 => TileGeom::Lines(vec![vec![[x, 0], [x + 10, 50], [x - 3, 4000]]]),
            2 => TileGeom::Lines(vec![vec![[0, x], [100, x]], vec![[200, x], [300, x + 1]]]),
            _ => TileGeom::Polygons(vec![vec![
                vec![[x, 10], [x + 80, 10], [x + 80, 90], [x, 90], [x, 10]],
                vec![[x + 10, 20], [x + 10, 30], [x + 20, 30], [x + 20, 20], [x + 10, 20]],
            ]]),
        };
        fs.push(TileFeature { layer: (i % 5) as u8, props: i as u32, geom });
    }
    (fs, (0..n).map(props).collect())
}

#[test]
fn fast_and_web_tiles_hold_the_same_features() {
    for n in [1, 7, 300] {
        let (fs, ps) = features(n);
        let web = tiler::encode_with(&fs, &ps, MltProfile::Web).unwrap();
        let fast = tiler::encode_with(&fs, &ps, MltProfile::Fast).unwrap();
        assert_eq!(tiler::encode(&fs, &ps).unwrap(), fast, "encode is the fast profile");
        let (a, b) = (decode(&web), decode(&fast));
        assert_eq!(a.features.len(), n);
        assert!(a.equals(&b).unwrap(), "n = {n}");
    }
}

#[test]
fn layers_are_named_from_the_schema_given() {
    let fs = vec![TileFeature { layer: 25, props: 0, geom: TileGeom::Point([1, 2]) }];
    let props = vec![Props::new().with("amenity", "cafe")];
    let layers = cosmotiler::schema::Schema::layers(&cosmotiler::schema::Shortbread);
    let fc = decode(&tiler::encode_layers(&fs, &props, MltProfile::Fast, layers).unwrap());
    let v = serde_json::to_value(&fc).unwrap();
    assert_eq!(v["features"][0]["properties"]["_layer"], "pois", "{v}");
}
