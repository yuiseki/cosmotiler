// Face coordinates must agree with the EqualTiles reference implementation (lib/healpix.ts).
use equaltiles_builder_rs::hpx::{to_face, to_lon_lat};

#[test]
fn face_coordinates_match_the_reference() {
    let fx: serde_json::Value =
        serde_json::from_str(include_str!("fixtures/face-xy.json")).unwrap();
    let points = fx["points"].as_array().unwrap();
    assert!(points.len() > 300);
    let mut bad = vec![];
    for p in points {
        let v: Vec<f64> = p.as_array().unwrap().iter().map(|n| n.as_f64().unwrap()).collect();
        let r = to_face(v[0], v[1]);
        if r.face as f64 != v[2] || (r.x - v[3]).abs() > 1e-11 || (r.y - v[4]).abs() > 1e-11 {
            bad.push(format!("{r:?} vs {v:?}"));
        }
    }
    assert!(bad.is_empty(), "{} of {}:\n{}", bad.len(), points.len(), bad.join("\n"));
}

#[test]
fn back_to_lon_lat() {
    for &(lon, lat) in &[(7.4246, 43.7384), (139.767, 35.681), (-171.67, -55.8), (10.0, 0.0)] {
        let r = to_face(lon, lat);
        let (lo, la) = to_lon_lat(r.face, r.x, r.y);
        assert!((lo - lon).abs() < 1e-9 && (la - lat).abs() < 1e-9, "{lon},{lat} -> {lo},{la}");
    }
}
