//! EqualTiles A: tiles cut by authalic latitude on an ellipsoid (WGS84 or GRS80), with features
//! still in geodetic longitude and latitude. EqualTiles G, the default, cuts by geodetic latitude.

use cosmotiler::core::body::{self, Grs80, Moon, ReferenceBody, Wgs84};
use cosmotiler::core::projection::{Healpix, HealpixAuthalic, TileProjection};
use cosmotiler::project::TOL;

#[test]
fn grs80_is_the_ellipsoid_of_the_japanese_survey_act() {
    let b = body::by_name("grs80").unwrap();
    assert_eq!(b.name(), "grs80");
    assert_eq!(b.semi_major_axis(), 6_378_137.0);
    assert!((1.0 / b.flattening() - 298.257_222_101).abs() < 1e-6, "{}", 1.0 / b.flattening());
    // Its polar radius differs from WGS84's by about 0.1 mm.
    let d = (Grs80.semi_minor_axis() - Wgs84.semi_minor_axis()).abs();
    assert!(d > 5e-5 && d < 2e-4, "{d}");
}

#[test]
fn the_authalic_radius_is_the_known_one() {
    // R_q = a sqrt(q_p / 2): 6,371,007.181 m for both.
    for b in [&Wgs84 as &dyn ReferenceBody, &Grs80] {
        assert!((b.authalic_radius() - 6_371_007.181).abs() < 1e-3, "{} {}", b.name(), b.authalic_radius());
    }
}

#[test]
fn authalic_latitude_is_under_geodetic_by_up_to_0_128_degrees() {
    for b in [&Wgs84 as &dyn ReferenceBody, &Grs80] {
        assert_eq!(b.geodetic_to_authalic_lat(0.0), 0.0);
        assert!((b.geodetic_to_authalic_lat(90.0) - 90.0).abs() < 1e-12);
        assert!((b.geodetic_to_authalic_lat(-90.0) + 90.0).abs() < 1e-12);
        let d = 45.0 - b.geodetic_to_authalic_lat(45.0);
        assert!(d > 0.128 && d < 0.1285, "{d}");
        assert!((b.geodetic_to_authalic_lat(-45.0) + 45.0 - d).abs() < 1e-12);
    }
    // On a sphere they are the same.
    assert_eq!(Moon.geodetic_to_authalic_lat(33.3), 33.3);
}

#[test]
fn authalic_latitude_goes_back_to_geodetic() {
    for b in [&Wgs84 as &dyn ReferenceBody, &Grs80] {
        for i in -900..=900 {
            let lat = i as f64 / 10.0;
            let back = b.authalic_to_geodetic_lat(b.geodetic_to_authalic_lat(lat));
            // 1e-10 degrees is about 0.01 mm; near the poles the arcsine of q / q_p, close to 1,
            // keeps no better than about 1e-11.
            assert!((back - lat).abs() < 1e-10, "{} {lat} -> {back}", b.name());
        }
    }
}

#[test]
fn grs80_and_wgs84_cut_within_a_tenth_of_a_millimetre() {
    // 0.1 mm of latitude is about 9e-10 degrees.
    for i in -90..=90 {
        let lat = i as f64;
        let d = (Grs80.geodetic_to_authalic_lat(lat) - Wgs84.geodetic_to_authalic_lat(lat)).abs();
        assert!(d < 9e-10, "{lat}: {d}");
    }
}

#[test]
fn equaltiles_a_cuts_at_the_authalic_latitude_and_gives_back_geodetic() {
    let a = HealpixAuthalic::new(&Grs80);
    for (lon, lat) in [(139.77, 35.68), (-74.0, 40.7), (10.0, -60.0), (5.0, 89.0)] {
        let beta = Grs80.geodetic_to_authalic_lat(lat);
        let (p, q) = (a.to_face(lon, lat), Healpix.to_face(lon, beta));
        assert_eq!((p.face, p.x, p.y), (q.face, q.x, q.y));
        let (lon2, lat2) = a.to_lon_lat(p.face, p.x, p.y);
        assert!((lon2 - lon).abs() < 1e-9 && (lat2 - lat).abs() < 1e-9, "{lon2} {lat2}");
    }
    // The ends of a line are at their authalic latitudes.
    let line = a.project_line(&[[139.0, 35.0], [140.0, 36.0]], 1e-6);
    let (first, last) = (a.to_face(139.0, 35.0), a.to_face(140.0, 36.0));
    assert_eq!((line[0].0, line[0].1[0], *line[0].1.last().unwrap()), (first.face, [first.x, first.y], [last.x, last.y]));
}

/// The largest distance, in face units, from an edge that is straight in geodetic longitude and
/// latitude to the line written for it.
fn stray(p: &dyn TileProjection, a: [f64; 2], b: [f64; 2]) -> f64 {
    let pieces = p.project_line(&[a, b], TOL);
    let mut worst = 0.0f64;
    for i in 0..=400 {
        let t = i as f64 / 400.0;
        let q = p.to_face(a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t);
        let segments = pieces.iter().filter(|(face, _)| *face == q.face).flat_map(|(_, pts)| pts.windows(2));
        let near = segments.map(|s| {
            let (dx, dy) = (s[1][0] - s[0][0], s[1][1] - s[0][1]);
            let len = dx * dx + dy * dy;
            let u = if len == 0.0 { 0.0 } else { (((q.x - s[0][0]) * dx + (q.y - s[0][1]) * dy) / len).clamp(0.0, 1.0) };
            ((q.x - s[0][0] - u * dx).powi(2) + (q.y - s[0][1] - u * dy).powi(2)).sqrt()
        });
        worst = worst.max(near.fold(f64::INFINITY, f64::min));
    }
    worst
}

#[test]
fn a_long_edge_is_straight_in_geodetic_latitude() {
    // Issue #5: the middle of this edge is at latitude 40, and was written 210 m to the north.
    let p = HealpixAuthalic::new(&Grs80);
    let worst = stray(&p, [140.0, 35.0], [150.0, 45.0]);
    assert!(worst < 1.5 * TOL, "{} m", worst / TOL * 0.097);
}

#[test]
fn edges_of_any_length_stay_within_the_tolerance() {
    // xorshift: the same edges at every run.
    let mut seed = 0x9e37_79b9_7f4a_7c15u64;
    let mut random = || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        (seed >> 11) as f64 / (1u64 << 53) as f64
    };
    let projections: [(&str, Box<dyn TileProjection>); 2] = [("A", Box::new(HealpixAuthalic::new(&Grs80))), ("G", Box::new(Healpix))];
    let mut found = vec![];
    for (name, p) in &projections {
        for km in [1.0, 10.0, 30.0, 100.0, 1000.0, 3000.0] {
            let mut worst = 0.0f64;
            for _ in 0..500 {
                let (lon, lat, turn) = (random() * 360.0 - 180.0, random() * 120.0 - 60.0, random() * std::f64::consts::TAU);
                let deg = km / 111.2;
                let end = [lon + deg * turn.cos() / lat.to_radians().cos(), (lat + deg * turn.sin()).clamp(-75.0, 75.0)];
                worst = worst.max(stray(p.as_ref(), [lon, lat], end));
            }
            found.push((*name, km, worst / TOL * 0.097));
        }
    }
    assert!(found.iter().all(|f| f.2 < 0.15), "(projection, km, stray in m): {found:.3?}");
}

#[test]
fn authalic_latitude_is_linear_over_a_short_edge() {
    // What `project::LINEAR_LAT` takes for granted: over 0.02 degrees, within 1 mm of latitude.
    for i in -8999..8999 {
        let lat = i as f64 / 100.0;
        let mean = (Wgs84.geodetic_to_authalic_lat(lat - 0.01) + Wgs84.geodetic_to_authalic_lat(lat + 0.01)) / 2.0;
        let d = (mean - Wgs84.geodetic_to_authalic_lat(lat)).abs() * 111_200.0;
        assert!(d < 1e-3, "{lat}: {d} m");
    }
}
