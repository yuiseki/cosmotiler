//! Projections of GeoTIFFs against PROJ (`tests/fixtures/projections.tsv`).

use cosmotiler::raster::crs::{Keys, Projection};
use cosmotiler::raster::grid::GeoTransform;

#[test]
fn every_code_agrees_with_proj_both_ways() {
    let mut codes = std::collections::BTreeSet::new();
    let mut worst: f64 = 0.0;
    for l in include_str!("fixtures/projections.tsv").lines().skip(1) {
        let v: Vec<f64> = l.split('\t').map(|v| v.parse().unwrap()).collect();
        let [code, lon, lat, x, y] = v[..] else { panic!("{l}") };
        let p = Projection::from_epsg(code as u16).unwrap_or_else(|| panic!("{code} is not known"));
        let (e, n) = p.forward(lon, lat).unwrap();
        let off = (e - x).hypot(n - y);
        assert!(off < 0.002, "{l}: {e} {n}");
        let (lon2, lat2) = p.inverse(x, y);
        let dlon = (lon2 - lon + 180.0).rem_euclid(360.0) - 180.0;
        assert!((dlon * lat.to_radians().cos()).hypot(lat2 - lat) < 1e-8, "{l}: {lon2} {lat2}");
        worst = worst.max(off);
        codes.insert(code as u16);
    }
    // No code is taken that was not compared.
    for code in (0..=u16::MAX).filter(|c| !codes.contains(c)) {
        assert!(Projection::from_epsg(code).is_none(), "EPSG:{code} is not in the table");
    }
    println!("{} codes, {:.2} mm at most", codes.len(), worst * 1000.0);
}

/// The two put these places at the same point, there and back. Their coefficients may differ in
/// the last digit: a platform's `sin` or `atanh` need not give the same one at build and run time.
fn assert_same(a: Projection, b: Projection, places: &[(f64, f64)]) {
    for &(lon, lat) in places {
        let ((ax, ay), (bx, by)) = (a.forward(lon, lat).unwrap(), b.forward(lon, lat).unwrap());
        assert!((ax - bx).hypot(ay - by) < 1e-6, "{lon} {lat}: {ax} {ay}, {bx} {by}");
        let ((alon, alat), (blon, blat)) = (a.inverse(ax, ay), b.inverse(ax, ay));
        assert!((alon - blon).hypot(alat - blat) < 1e-11, "{lon} {lat}: {alon} {alat}, {blon} {blat}");
    }
}

#[test]
fn projections_by_parameters() {
    let utm54 = Projection::from_epsg(32654).unwrap();
    let keys = Keys { geographic: Some(4326), method: Some(1), origin_lon: 141.0, scale: Some(0.9996), easting: 500_000.0, ..Keys::default() };
    let japan = [(141.0, 0.0), (139.7, 35.7), (143.9, 44.0), (138.1, -20.0)];
    assert_same(Projection::from_keys(&keys).unwrap(), utm54, &japan);
    // By the code of the zone alone.
    assert_same(Projection::from_keys(&Keys { geographic: Some(4326), projection: Some(16054), ..Keys::default() }).unwrap(), utm54, &japan);
    let polar = Keys { geographic: Some(4326), method: Some(15), pole_lon: Some(-45.0), origin_lat: 70.0, ..Keys::default() };
    assert_same(Projection::from_keys(&polar).unwrap(), Projection::from_epsg(3413).unwrap(), &[(-45.0, 70.0), (10.0, 80.0), (140.0, 65.0)]);
    // On a sphere: Mars.
    let mars = Keys { semi_major: Some(3_396_190.0), method: Some(15), origin_lat: -90.0, ..Keys::default() };
    let (x, y) = Projection::from_keys(&mars).unwrap().forward(90.0, -80.0).unwrap();
    assert!((x - 2.0 * 3_396_190.0 * 5f64.to_radians().tan()).abs() < 1e-3 && y.abs() < 1e-3, "{x} {y}");

    // Datums that are not near WGS84, or not said.
    for bad in [
        Keys { geographic: Some(4301), ..keys.clone() },
        Keys { geographic: None, ..keys.clone() },
        Keys { geographic: None, semi_major: Some(6_377_397.155), inverse_flattening: Some(299.152_812_8), ..keys.clone() },
        Keys { method: Some(8), ..keys.clone() },
    ] {
        assert!(Projection::from_keys(&bad).is_err(), "{bad:?}");
    }
}

fn square(x: f64, y: f64, pixel: f64) -> GeoTransform {
    GeoTransform { origin_lon: x, origin_lat: y, pixel_lon: pixel, pixel_lat: -pixel }
}

#[test]
fn bounds_hold_the_pole_and_cross_the_antimeridian() {
    // All around the South Pole.
    let b = Projection::from_epsg(3031).unwrap().bounds(&square(-2e6, 2e6, 1e4), 400, 400);
    assert_eq!((b.west, b.east, b.south), (-180.0, 180.0, -90.0));
    assert!((-65.0..-60.0).contains(&b.north), "{b:?}");
    // The west of zone 1.
    let b = Projection::from_epsg(32601).unwrap().bounds(&square(1e5, 6e6, 1e3), 300, 300);
    assert!(b.west < -180.0 && b.east < -175.0 && b.east > -180.0, "{b:?}");
    assert!(b.contains(179.0, 53.0) && b.contains(-179.5, 53.0) && !b.contains(170.0, 53.0));
}

#[test]
fn far_from_the_projection_there_is_nothing() {
    let utm = Projection::from_epsg(32654).unwrap();
    assert!(utm.forward(-39.0, 10.0).is_none() && utm.forward(50.0, 10.0).is_none());
    assert!(Projection::from_epsg(3031).unwrap().forward(0.0, 80.0).is_none());
    assert!(Projection::from_epsg(3031).unwrap().forward(12.0, -90.0).is_some_and(|(x, y)| x.abs() < 1e-6 && y.abs() < 1e-6));
}
