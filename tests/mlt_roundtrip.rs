//! Whatever a tile holds comes back from its bytes, in both encodings, whichever codes the encoder
//! picks: LeanGeodesy proves it of the format (`MapLibre/Layer.lean`, `readBody_of`), with any mixture
//! of shapes (`decode_encode`) and values missing (`fill_present`). And which ring is a hole is
//! written down, not read off the way it goes round (`decode_map`): rings of no area come back in
//! their places, and those turned over are turned back for readers that do go by it.

use std::collections::BTreeMap;

use cosmotiler::props::{KEYS, Val};
use cosmotiler::schema::Props;
use cosmotiler::tiler::{self, MltProfile, TileFeature, TileGeom};
use mlt_core::geo_types::{Coord, Geometry, LineString, MultiLineString, MultiPoint, MultiPolygon, Point, Polygon};
use mlt_core::geojson::FeatureCollection;
use mlt_core::{Decoder, Parser};
use proptest::prelude::*;
use proptest::test_runner::RngSeed;
use serde_json::Value;

type Q = [i32; 2];
/// A feature as it comes back: its layer, its shape and its values.
type Read = (String, Geometry<i32>, BTreeMap<String, Value>);

fn config() -> ProptestConfig {
    let var = |name: &str| std::env::var(name).ok().and_then(|s| s.parse().ok());
    ProptestConfig {
        cases: var("PROPTEST_CASES").unwrap_or(1_500),
        rng_seed: RngSeed::Fixed(u64::from(var("LAWS_SEED").unwrap_or(1))),
        failure_persistence: None,
        ..Default::default()
    }
}

fn decode(bytes: &[u8]) -> Vec<Read> {
    let mut dec = Decoder::default();
    let layers: Vec<_> = Parser::default().parse_layers(bytes).unwrap().into_iter().map(|l| l.decode_all(&mut dec).unwrap()).collect();
    FeatureCollection::from_layers(layers, &mut dec)
        .unwrap()
        .features
        .into_iter()
        .map(|f| {
            let mut values: BTreeMap<String, Value> = f.properties.into_iter().filter(|(k, v)| k != "_extent" && !v.is_null()).collect();
            let layer = values.remove("_layer").unwrap();
            (layer.as_str().unwrap().to_string(), f.geometry, values)
        })
        .collect()
}

/// Mostly within a tile and its buffer, often the same as others', at times as far as it goes.
fn point() -> impl Strategy<Value = Q> {
    let v = || prop_oneof![4 => -64..4161i32, 3 => prop::sample::select(vec![0, 4096, 2048, -64]), 1 => prop::sample::select(vec![-(1 << 28), (1 << 28) - 1])];
    prop_oneof![9 => (v(), v()).prop_map(|(x, y)| [x, y]), 1 => Just([7, 7])]
}

fn ring() -> impl Strategy<Value = Vec<Q>> {
    prop::collection::vec(point(), 3..9).prop_map(|mut r| {
        r.push(r[0]);
        r
    })
}

fn geom() -> impl Strategy<Value = TileGeom> {
    let line = || prop::collection::vec(point(), 2..12);
    let polygon = || prop::collection::vec(ring(), 1..4);
    prop_oneof![
        point().prop_map(TileGeom::Point),
        prop::collection::vec(point(), 1..6).prop_map(TileGeom::Points),
        prop::collection::vec(line(), 1..4).prop_map(TileGeom::Lines),
        prop::collection::vec(polygon(), 1..4).prop_map(TileGeom::Polygons),
        Just(tiler::full_square(64)),
    ]
}

fn text() -> impl Strategy<Value = String> {
    prop_oneof![4 => prop::sample::select(vec!["", "primary", "residential", "通り", "a\0b", "🗺"]).prop_map(str::to_string), 1 => "\\PC{0,40}", 1 => (0..50u32).prop_map(|i| format!("名前 {i}"))]
}

fn number() -> impl Strategy<Value = i64> {
    prop_oneof![3 => -3..200i64, 1 => any::<i64>(), 1 => prop::sample::select(vec![i64::MIN, i64::MAX, 0])]
}

fn fraction() -> impl Strategy<Value = f64> {
    prop_oneof![3 => (0..400i32).prop_map(|i| f64::from(i) / 10.0), 1 => any::<f64>().prop_filter("a number", |v| v.is_finite())]
}

/// Values of a kind for each key, some missing, as the schemas have them.
fn props() -> impl Strategy<Value = Props> {
    let some = |s: BoxedStrategy<Val>| prop::option::weighted(0.6, s);
    let key = |i: usize| -> &'static str { public()[i] };
    (
        some(text().prop_map(|s| Val::Str(s.into())).boxed()),
        some(text().prop_map(|s| Val::Str(s.into())).boxed()),
        some(number().prop_map(Val::Int).boxed()),
        some(any::<bool>().prop_map(Val::Bool).boxed()),
        some(fraction().prop_map(Val::Float).boxed()),
    )
        .prop_map(move |(a, b, c, d, e)| {
            let mut p = Props::new();
            for (i, v) in [a, b, c, d, e].into_iter().enumerate() {
                if let Some(v) = v {
                    p.set(key(i * 7), v, 0);
                }
            }
            p
        })
}

/// The keys that are written: those with a `_` before them are not.
fn public() -> Vec<&'static str> {
    KEYS.iter().copied().filter(|k| !k.starts_with('_')).collect()
}

fn shape(g: &TileGeom) -> Geometry<i32> {
    let line = |l: &Vec<Q>| LineString(l.iter().map(|p| Coord { x: p[0], y: p[1] }).collect());
    // Rings are written going round as their part asks: those of no area as they are.
    let ring = |r: &Vec<Q>, outer: bool| {
        let area: i128 = r.windows(2).map(|w| i128::from(w[0][0]) * i128::from(w[1][1]) - i128::from(w[1][0]) * i128::from(w[0][1])).sum();
        let mut l = line(r);
        if area != 0 && (area > 0) != outer {
            l.0.reverse();
        }
        l
    };
    let polygon = |p: &Vec<Vec<Q>>| Polygon::new(ring(&p[0], true), p[1..].iter().map(|h| ring(h, false)).collect());
    match g {
        TileGeom::Point(p) => Geometry::Point(Point::new(p[0], p[1])),
        TileGeom::Points(ps) => Geometry::MultiPoint(MultiPoint(ps.iter().map(|p| Point::new(p[0], p[1])).collect())),
        TileGeom::Lines(ls) if ls.len() == 1 => Geometry::LineString(line(&ls[0])),
        TileGeom::Lines(ls) => Geometry::MultiLineString(MultiLineString(ls.iter().map(line).collect())),
        TileGeom::Polygons(ps) if ps.len() == 1 => Geometry::Polygon(polygon(&ps[0])),
        TileGeom::Polygons(ps) => Geometry::MultiPolygon(MultiPolygon(ps.iter().map(polygon).collect())),
        TileGeom::Full { .. } => unreachable!("unfolded before"),
    }
}

fn value(v: &Val) -> Value {
    match v {
        Val::Str(s) => Value::from(&**s),
        Val::Int(i) => Value::from(*i),
        Val::Bool(b) => Value::from(*b),
        Val::Float(f) => Value::from(*f),
    }
}

proptest! {
    #![proptest_config(config())]

    #[test]
    fn a_tile_comes_back_from_its_bytes(given in prop::collection::vec((0..4u8, geom(), props()), 1..60)) {
        let names = ["roads", "水域", "a", "buildings"];
        let (fs, ps): (Vec<_>, Vec<_>) = given.into_iter().enumerate().map(|(i, (layer, geom, p))| (TileFeature { layer, props: i as u32, geom }, p)).unzip();
        let want: Vec<Read> = (0..4u8)
            .flat_map(|layer| fs.iter().zip(&ps).filter(move |(f, _)| f.layer == layer))
            .map(|(f, p)| (names[usize::from(f.layer)].to_string(), shape(&f.geom), p.attrs.iter().map(|a| (a.key.to_string(), value(&a.val))).collect()))
            .collect();
        for profile in [MltProfile::Fast, MltProfile::Web] {
            let mut got = decode(&tiler::encode_layers(&fs, &ps, profile, &names).unwrap());
            let mut want = want.clone();
            // The encoding for the web may put features of a layer in another order.
            if profile == MltProfile::Web {
                for v in [&mut got, &mut want] {
                    v.sort_by_key(|(l, g, p)| (l.clone(), format!("{g:?} {p:?}")));
                }
            }
            prop_assert_eq!(got.len(), want.len());
            for (g, w) in got.iter().zip(&want) {
                prop_assert_eq!(g, w, "{:?}", profile);
            }
        }
    }
}
