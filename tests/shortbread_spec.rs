// The Shortbread examples Planetiler tests its profile with (tests/fixtures/shortbread.spec.json),
// checked the way its validator checks them: the same number of features; for each expected one,
// the closest actual one has its layer, geometry, min zoom (when given) and tags at `at_zoom`
// (16 when not given); a tag given as null must be absent; other tags are allowed unless
// allow_extra_tags is false.

use cosmotiler::props::Val;
use cosmotiler::schema::{Class, Draw, Shape};
use cosmotiler::shortbread::{self, LAYERS};

type Out = (Class, Draw);
use serde_json::Value;

/// The default shapes of Planetiler's validator, and WKT polygons.
fn shape(geometry: &str) -> (Shape, bool) {
    match geometry {
        "point" => (Shape::point(), false),
        "line" => (Shape::line(), false),
        "polygon" => (Shape::polygon(shortbread::area_m2(&[(square(0.0, 0.0, 1.0, 1.0), vec![])])), false),
        wkt if wkt.starts_with("POLYGON") => {
            let rings: Vec<Vec<[f64; 2]>> = wkt
                .trim_start_matches("POLYGON")
                .trim()
                .trim_start_matches('(')
                .trim_end_matches(')')
                .split("), (")
                .map(|r| {
                    r.trim_matches(|c| c == '(' || c == ')')
                        .split(',')
                        .map(|p| {
                            let xy: Vec<f64> = p.split_whitespace().map(|x| x.parse().unwrap()).collect();
                            [xy[0], xy[1]]
                        })
                        .collect()
                })
                .collect();
            (Shape::polygon(shortbread::area_m2(&[(rings[0].clone(), rings[1..].to_vec())])), true)
        }
        g => panic!("geometry {g}"),
    }
}

fn square(x0: f64, y0: f64, x1: f64, y1: f64) -> Vec<[f64; 2]> {
    vec![[x0, y0], [x1, y0], [x1, y1], [x0, y1], [x0, y0]]
}

fn same(expected: &Value, actual: Option<&Val>) -> bool {
    match (expected, actual) {
        (Value::Null, None) => true,
        (Value::Bool(e), Some(Val::Bool(a))) => e == a,
        (Value::String(e), Some(Val::Str(a))) => e.as_str() == &**a,
        (Value::Number(e), Some(Val::Int(a))) => e.as_f64() == Some(*a as f64),
        // Planetiler's double and ours may differ in the last digits.
        (Value::Number(e), Some(Val::Float(a))) => e.as_f64().is_some_and(|e| ((e - a) / e).abs() < 1e-6),
        _ => false,
    }
}

fn tags_at(o: &Out, z: u8) -> Vec<(&'static str, Val)> {
    o.0.props.at(z).attrs.into_iter().map(|a| (a.key, a.val)).collect()
}

fn get<'a>(tags: &'a [(&'static str, Val)], k: &str) -> Option<&'a Val> {
    tags.iter().find(|(key, _)| *key == k).map(|(_, v)| v)
}

fn check(example: &Value) -> Vec<String> {
    let input = &example["input"];
    let tags: Vec<(String, String)> = input["tags"]
        .as_object()
        .map(|m| {
            m.iter()
                .map(|(k, v)| {
                    (
                        k.clone(),
                        match v {
                            Value::String(s) => s.clone(),
                            v => v.to_string(),
                        },
                    )
                })
                .collect()
        })
        .unwrap_or_default();
    let tags: Vec<(&str, &str)> = tags.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
    let (shape, _) = shape(input["geometry"].as_str().unwrap());
    let mut actual: Vec<Out> = match input["source"].as_str().unwrap() {
        "ocean" => vec![(shortbread::ocean(), Draw::Polygon)],
        _ => shortbread::classify(&tags[..], shape),
    };
    let expected: Vec<Value> = match &example["output"] {
        Value::Array(a) => a.clone(),
        Value::Null => vec![],
        o => vec![o.clone()],
    };
    let mut issues = vec![];
    if actual.len() != expected.len() {
        let got: Vec<_> = actual.iter().map(|o| format!("{}/{}", LAYERS[o.0.layer as usize], o.1.output())).collect();
        return vec![format!("expected {} features, got {}: {got:?}", expected.len(), actual.len())];
    }
    for (i, e) in expected.iter().enumerate() {
        let z = e["at_zoom"].as_u64().unwrap_or(16) as u8;
        let layer = e["layer"].as_str();
        let geometry = e["geometry"].as_str();
        let etags = e["tags"].as_object().cloned().unwrap_or_default();
        let closeness = |o: &Out| {
            let t = tags_at(o, z);
            (if Some(LAYERS[o.0.layer as usize]) == layer { 2 } else { 0 })
                + (if Some(o.1.output()) == geometry { 1 } else { 0 })
                + etags.iter().map(|(k, v)| if get(&t, k).is_some() { 1 + same(v, get(&t, k)) as i32 } else { 0 }).sum::<i32>()
        };
        let best = (0..actual.len()).max_by_key(|&j| closeness(&actual[j])).unwrap();
        let o = actual.remove(best);
        let p = format!("feature[{i}]");
        // Unless given, layer and geometry are not checked.
        if layer.is_some_and(|l| l != LAYERS[o.0.layer as usize]) {
            issues.push(format!("{p}.layer: expected {layer:?} actual {}", LAYERS[o.0.layer as usize]));
        }
        if geometry.is_some_and(|g| g != o.1.output()) {
            issues.push(format!("{p}.geometry: expected {geometry:?} actual {}", o.1.output()));
        }
        if let Some(m) = e["min_zoom"].as_u64() {
            if m != o.0.min as u64 {
                issues.push(format!("{p}.min_zoom: expected {m} actual {}", o.0.min));
            }
        }
        let t = tags_at(&o, z);
        for (k, v) in &etags {
            if !same(v, get(&t, k)) {
                issues.push(format!("{p}.tags[{k}] at z{z}: expected {v} actual {:?}", get(&t, k)));
            }
        }
        if e["allow_extra_tags"] == Value::Bool(false) {
            for (k, v) in &t {
                if !etags.contains_key(*k) {
                    issues.push(format!("{p}.tags[{k}] at z{z}: expected none actual {v:?}"));
                }
            }
        }
    }
    issues
}

#[test]
fn shortbread_gives_what_planetilers_examples_expect() {
    let spec: Value = serde_json::from_str(include_str!("fixtures/shortbread.spec.json")).unwrap();
    let examples = spec["examples"].as_array().unwrap();
    assert_eq!(examples.len(), 67);
    let mut failed = vec![];
    for e in examples {
        let issues = check(e);
        if !issues.is_empty() {
            failed.push(format!("{}:\n    {}", e["name"].as_str().unwrap(), issues.join("\n    ")));
        }
    }
    assert!(failed.is_empty(), "{} of {} examples fail:\n{}", failed.len(), examples.len(), failed.join("\n"));
}

#[test]
fn a_degree_square_at_the_equator_has_planetilers_area() {
    let a = shortbread::area_m2(&[(square(-0.5, -0.5, 0.5, 0.5), vec![])]);
    assert!(((a - 1.236418893560872e10) / a).abs() < 1e-9, "{a}");
}
