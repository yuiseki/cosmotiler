use cosmotiler::core::body::{self, CustomBody, Mars, Moon, ReferenceBody, Wgs84};

#[test]
fn builtin_bodies_have_expected_radii_and_lookup() {
    assert_eq!(body::by_name("wgs84").unwrap().name(), "wgs84");
    assert_eq!(body::by_name("earth").unwrap().name(), "wgs84");
    assert_eq!(body::by_name("moon").unwrap().name(), "moon");
    assert_eq!(body::by_name("mars").unwrap().name(), "mars");
    assert!(body::by_name("pluto").is_none());

    assert!((Wgs84.mean_radius() - 6_371_008.771_4).abs() < 1e-3);
    assert_eq!(Moon.flattening(), 0.0);
    assert!(Mars.flattening() > 0.005 && Mars.flattening() < 0.007);
}

#[test]
fn equirectangular_roundtrips_for_any_reference_body() {
    let custom = CustomBody::sphere("ceres", 469_730.0);
    let bodies: [&dyn ReferenceBody; 4] = [&Wgs84, &Moon, &Mars, &custom];
    for b in bodies {
        let (x, y) = b.lon_lat_to_equirectangular(45.0, -30.0, 0.0, 0.0, 0.0, 0.0);
        let (lon, lat) = b.equirectangular_to_lon_lat(x, y, 0.0, 0.0, 0.0, 0.0);
        assert!((lon - 45.0).abs() < 1e-9, "body={}", b.name());
        assert!((lat - -30.0).abs() < 1e-9, "body={}", b.name());
    }
}

#[test]
fn planetodetic_and_planetocentric_latitude_roundtrip_on_ellipsoid() {
    // On a sphere they are identical.
    assert!((Moon.planetodetic_to_planetocentric_lat(45.0) - 45.0).abs() < 1e-12);
    // On Mars / WGS84 (oblate), planetocentric latitude has smaller magnitude than planetodetic.
    let pc = Mars.planetodetic_to_planetocentric_lat(45.0);
    assert!(pc < 45.0 && pc > 44.5, "pc={pc}");
    let back = Mars.planetocentric_to_planetodetic_lat(pc);
    assert!((back - 45.0).abs() < 1e-12);
}

#[test]
fn polygon_area_scales_with_body_radius_squared() {
    let square = vec![[0.0, 0.0], [1.0, 0.0], [1.0, 1.0], [0.0, 1.0], [0.0, 0.0]];
    let a_earth = Wgs84.polygon_area_m2(&square, &[]);
    let a_moon = Moon.polygon_area_m2(&square, &[]);
    let expected_ratio = (Wgs84.mean_radius() / Moon.mean_radius()).powi(2);
    assert!((a_earth / a_moon - expected_ratio).abs() / expected_ratio < 1e-9);
}

/// Equirectangular metres count from false origins, a central meridian and a parallel of true scale.
#[test]
fn equirectangular_counts_from_where_it_is_told() {
    let b = CustomBody::sphere("a", 180.0 / std::f64::consts::PI);
    // On this sphere a degree of latitude is a metre, and one of longitude half of it at 60 degrees.
    let (x, y) = b.lon_lat_to_equirectangular(30.0, 7.0, 60.0, 10.0, 1000.0, 2000.0);
    assert!((x - 1010.0).abs() < 1e-9 && (y - 2007.0).abs() < 1e-9, "{x} {y}");
    let (lon, lat) = b.equirectangular_to_lon_lat(x, y, 60.0, 10.0, 1000.0, 2000.0);
    assert!((lon - 30.0).abs() < 1e-9 && (lat - 7.0).abs() < 1e-9, "{lon} {lat}");
}

/// Radii in metres, as the IAU and geodesy have them.
#[test]
fn bodies_have_their_radii() {
    let known = [
        ("wgs84", 6_378_137.0, 6_356_752.314),
        ("grs80", 6_378_137.0, 6_356_752.314),
        ("moon", 1_737_400.0, 1_737_400.0),
        ("mercury", 2_439_400.0, 2_439_400.0),
        ("venus", 6_051_800.0, 6_051_800.0),
        ("mars", 3_396_190.0, 3_376_200.0),
    ];
    assert_eq!(body::all().len(), known.len());
    for (name, a, b) in known {
        let of = body::by_name(name).unwrap();
        assert_eq!((of.name(), of.semi_major_axis()), (name, a));
        assert!((of.semi_minor_axis() - b).abs() < 1e-3, "{name}");
        // A radius a little off is still that body's; the Earth is WGS 84.
        for near in [a * 0.998, a * 1.002] {
            assert_eq!(body::by_semi_major_axis(near).unwrap().name(), if name == "grs80" { "wgs84" } else { name });
        }
        assert!(body::by_semi_major_axis(a * 1.01).is_none());
    }
}

#[test]
fn a_body_of_ones_own() {
    let of = |f: f64| CustomBody::from_inv_flattening("mine", 1000.0, f);
    assert_eq!(of(4.0).name(), "mine");
    assert_eq!((of(4.0).semi_major_axis(), of(4.0).semi_minor_axis()), (1000.0, 750.0));
    assert!((CustomBody::from_inv_flattening("", 6_378_137.0, 298.257_223_563).semi_minor_axis() - Wgs84.semi_minor_axis()).abs() < 1e-6);
    // What is no flattening leaves a sphere, not a body of no height or less.
    for f in [0.0, 1.0, 0.5, -298.0, f64::INFINITY, f64::NAN] {
        assert_eq!(of(f).semi_minor_axis(), 1000.0, "{f}");
    }
}
