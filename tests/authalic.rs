//! EqualTiles A: tiles cut by authalic latitude on an ellipsoid (WGS84 or GRS80), with features
//! still in geodetic longitude and latitude. EqualTiles G, the default, cuts by geodetic latitude.

use cosmotiler::core::body::{self, Grs80, Moon, ReferenceBody, Wgs84};
use cosmotiler::core::projection::{Healpix, HealpixAuthalic, TileProjection};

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
    // A line is cut where its authalic latitudes are.
    let line = vec![[139.0, 35.0], [140.0, 36.0]];
    let beta: Vec<[f64; 2]> = line.iter().map(|p| [p[0], Grs80.geodetic_to_authalic_lat(p[1])]).collect();
    assert_eq!(a.project_line(&line, 1e-6), Healpix.project_line(&beta, 1e-6));
}
