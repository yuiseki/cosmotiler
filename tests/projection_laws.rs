//! What is proved of tilings of the sphere, asked of the projections here, at random places and
//! at the ones where things go wrong: poles, the antimeridian, the edges of faces and tiles.
//!
//! The formulas of a face are LeanGeodesy's (`HEALPix/Face.lean`: `faceZ_eq`, `faceLon_eq`), written
//! out again below: they are not what the code runs, which is cdshealpix.

use std::f64::consts::{FRAC_PI_4, PI};

use cosmotiler::core::body::{Grs80, Wgs84};
use cosmotiler::core::projection::{Healpix, HealpixAuthalic, MAX_LAT, TileProjection, WebMercator};
use cosmotiler::hpx;
use cosmotiler::tiler::{self, FaceFeature, FaceGeom};
use proptest::prelude::*;
use proptest::test_runner::RngSeed;

type Pt = [f64; 2];

fn config(cases: u32) -> ProptestConfig {
    let var = |name: &str| std::env::var(name).ok().and_then(|s| s.parse().ok());
    ProptestConfig {
        cases: var("PROPTEST_CASES").unwrap_or(cases),
        rng_seed: RngSeed::Fixed(u64::from(var("LAWS_SEED").unwrap_or(1))),
        failure_persistence: None,
        ..Default::default()
    }
}

/// `faceRow` and `faceCol`: the row of a face, and twice the longitude of its middle in quarters of π.
fn row_col(face: u8) -> (f64, f64) {
    let col = [1, 3, 5, 7, 0, 2, 4, 6, 1, 3, 5, 7][usize::from(face)];
    (f64::from(face / 4), f64::from(col))
}

/// `ringNo` and `ringWidth`.
fn ring(face: u8, x: f64, y: f64) -> (f64, f64) {
    let r = 2.0 + row_col(face).0 - x - y;
    (
        r,
        if r < 1.0 {
            r
        } else if r > 3.0 {
            4.0 - r
        } else {
            1.0
        },
    )
}

/// `faceZ`: the sine of the latitude.
fn face_z(face: u8, x: f64, y: f64) -> f64 {
    match ring(face, x, y).0 {
        r if r < 1.0 => 1.0 - r * r / 3.0,
        r if r > 3.0 => (4.0 - r).powi(2) / 3.0 - 1.0,
        r => (2.0 - r) * 2.0 / 3.0,
    }
}

/// `faceLon`, in radians.
fn face_lon(face: u8, x: f64, y: f64) -> f64 {
    let (_, width) = ring(face, x, y);
    FRAC_PI_4 * (row_col(face).1 + (x - y) / width)
}

/// Where a place would be in a face: outside `[0, 1]` when it is not in it.
fn in_face(face: u8, lon: f64, z: f64) -> Pt {
    let (row, col) = row_col(face);
    let r = if z > 2.0 / 3.0 {
        (3.0 * (1.0 - z)).max(0.0).sqrt()
    } else if z < -2.0 / 3.0 {
        4.0 - (3.0 * (1.0 + z)).max(0.0).sqrt()
    } else {
        2.0 - 1.5 * z
    };
    let width = if r < 1.0 {
        r
    } else if r > 3.0 {
        4.0 - r
    } else {
        1.0
    };
    let turns = (lon / FRAC_PI_4 - col + 4.0).rem_euclid(8.0) - 4.0;
    let (sum, difference) = (2.0 + row - r, turns * width);
    // Beyond a cap's triangle it is another face's, whatever the numbers say.
    if (r < 1.0 && row != 0.0) || (r > 3.0 && row != 2.0) || (width < 1.0 && turns.abs() > 1.0 + 1e-9) {
        return [-1.0, -1.0];
    }
    [(sum + difference) / 2.0, (sum - difference) / 2.0]
}

/// How far apart two longitudes are, around the world.
fn apart(a: f64, b: f64) -> f64 {
    ((a - b + 180.0).rem_euclid(360.0) - 180.0).abs()
}

fn longitude() -> impl Strategy<Value = f64> {
    let special = prop::sample::select((-8..=8).map(|i| f64::from(i) * 45.0).filter(|v| v.abs() <= 180.0).collect::<Vec<_>>());
    prop_oneof![3 => -180.0..=180.0, 2 => special.clone(), 1 => (special, -1e-9..1e-9f64).prop_map(|(a, b)| (a + b).clamp(-180.0, 180.0))]
}

fn latitude() -> impl Strategy<Value = f64> {
    // Where the caps begin: the sine is 2/3.
    let cap = (2.0f64 / 3.0).asin().to_degrees();
    let special = prop::sample::select(vec![-90.0, 90.0, 0.0, cap, -cap, MAX_LAT, -MAX_LAT, 89.999, -89.999]);
    prop_oneof![3 => (-1.0..=1.0f64).prop_map(|z| z.asin().to_degrees()), 2 => special.clone(), 1 => (special, -1e-9..1e-9f64).prop_map(|(a, b)| (a + b).clamp(-90.0, 90.0))]
}

/// A coordinate of a face, often on the edge of a tile.
fn unit() -> impl Strategy<Value = f64> {
    prop_oneof![2 => 0.0..=1.0f64, 1 => (0..=64u32).prop_map(|i| f64::from(i) / 64.0), 1 => prop::sample::select(vec![0.0, 1.0, 1e-12, 1.0 - 1e-12])]
}

fn projections() -> [(&'static str, Box<dyn TileProjection>); 5] {
    [
        ("Web Mercator", Box::new(WebMercator)),
        ("HEALPix", Box::new(Healpix)),
        ("WGS 84", Box::new(HealpixAuthalic::new(&Wgs84))),
        ("GRS 80", Box::new(HealpixAuthalic::new(&Grs80))),
        ("planetocentric", Box::new(HealpixAuthalic::planetocentric(&Wgs84))),
    ]
}

proptest! {
    #![proptest_config(config(20_000))]

    /// `exists_unique_face`: with `0 <= x < 1` and `0 < y <= 1` every place but the poles is in one face,
    /// and it is the one the code says unless the place is on an edge, where it is one of those that meet.
    #[test]
    fn every_place_is_in_one_face(lon in longitude(), lat in latitude()) {
        let at = hpx::to_face(lon, lat);
        prop_assert!(at.face < 12 && (0.0..=1.0).contains(&at.x) && (0.0..=1.0).contains(&at.y), "{at:?}");
        let (l, z) = (lon.to_radians(), lat.to_radians().sin());
        let all: Vec<(u8, Pt)> = (0..12).map(|f| (f, in_face(f, l, z))).collect();
        let within = |p: &Pt, e: f64| p.iter().all(|v| (-e..=1.0 + e).contains(v));
        // z hardly changes with the latitude at a pole: its root is good to 1e-7 or so there.
        let e = if lat.abs() > 89.99 { 1e-6 } else { 1e-11 };
        prop_assert!(all.iter().any(|(f, p)| *f == at.face && within(p, e) && (p[0] - at.x).abs() < e && (p[1] - at.y).abs() < e), "{at:?} {all:?}");
        let on_edge = all.iter().any(|(_, p)| within(p, e) && p.iter().any(|v| v.abs() < e || (v - 1.0).abs() < e));
        if !on_edge && lat.abs() < 89.99 {
            let held: Vec<u8> = all.iter().filter(|(_, p)| (0.0..1.0).contains(&p[0]) && p[1] > 0.0 && p[1] <= 1.0).map(|(f, _)| *f).collect();
            prop_assert_eq!(held, vec![at.face]);
        }
    }

    /// The way back is `faceZ` and `faceLon`, and leads to the same place again.
    #[test]
    fn a_place_of_a_face_is_where_the_formulas_say(face in 0..12u8, x in unit(), y in unit()) {
        let (lon, lat) = hpx::to_lon_lat(face, x, y);
        prop_assert!((-180.0..180.0).contains(&lon) && (-90.0..=90.0).contains(&lat), "{lon} {lat}");
        prop_assert!((lat.to_radians().sin() - face_z(face, x, y)).abs() < 1e-12, "{lat}");
        let (_, width) = ring(face, x, y);
        if width > 1e-6 {
            prop_assert!(apart(lon, face_lon(face, x, y).to_degrees()) < 1e-9 / width, "{lon}");
            let back = hpx::to_face(lon, lat);
            let (lo, la) = hpx::to_lon_lat(back.face, back.x, back.y);
            prop_assert!(apart(lo, lon) < 1e-7 / width && (la - lat).abs() < 1e-7, "{back:?}: {lo} {la} for {lon} {lat}");
        }
    }

    /// A little beyond an edge is a little away from it, in the caps too, where it is held to it.
    #[test]
    fn beyond_an_edge_is_next_to_it(face in 0..12u8, t in 0.02..0.98f64, edge in 0..4usize, d in 0.0..1e-9f64) {
        let (on, beyond) = [([0.0, t], [-d, t]), ([1.0, t], [1.0 + d, t]), ([t, 0.0], [t, -d]), ([t, 1.0], [t, 1.0 + d])][edge];
        let (a, b) = (hpx::to_lon_lat(face, on[0], on[1]), hpx::to_lon_lat(face, beyond[0], beyond[1]));
        prop_assert!(apart(a.0, b.0) < 1e-5 && (a.1 - b.1).abs() < 1e-5, "{a:?} {b:?}");
        prop_assert!((-180.0..180.0).contains(&b.0));
        prop_assert!((a.1.to_radians().sin() - face_z(face, on[0], on[1])).abs() < 1e-12);
        prop_assert!(apart(a.0, face_lon(face, on[0], on[1]).to_degrees()) < 1e-7);
        // The corners: the poles, where all longitudes are one, and places on the equator between.
        let pole = |f: u8, v: f64| hpx::to_lon_lat(f, v, v);
        prop_assert!((pole(face % 4, 1.0 + d).1 - 90.0).abs() < 1e-4 && (pole(8 + face % 4, -d).1 + 90.0).abs() < 1e-4);
    }

    /// `faceZ_strict` and `faceLon_strict`: north is where x + y grows, east where x - y does.
    #[test]
    fn north_and_east_are_where_they_are(face in 0..12u8, x in 0.0..0.99f64, y in 0.01..0.99f64, d in 1e-6..0.01f64) {
        for p in [Box::new(Healpix) as Box<dyn TileProjection>, Box::new(HealpixAuthalic::new(&Wgs84))] {
            let (lon, lat) = p.to_lon_lat(face, x, y);
            prop_assert!(p.to_lon_lat(face, x + d, y).1 > lat && p.to_lon_lat(face, x, y + d).1 > lat);
            let east = p.to_lon_lat(face, x + d, y - d);
            prop_assert!((east.1 - lat).abs() < 1e-9);
            let step = (east.0 - lon + 180.0).rem_euclid(360.0) - 180.0;
            prop_assert!(step > 0.0, "{lon} to {}", east.0);
        }
    }

    /// Whole turns change nothing, so that 180 degrees east and west are one; places come back.
    #[test]
    fn the_world_is_round(lon in longitude(), lat in latitude(), turn in -2..=2i32) {
        for (name, p) in projections() {
            let (a, b) = (p.to_face(lon, lat), p.to_face(lon + 360.0 * f64::from(turn), lat));
            prop_assert!(a.face < p.faces() && [a.x, a.y].iter().all(|v| (0.0..=1.0).contains(v)), "{name}: {a:?}");
            let ((lo, la), (lo2, la2)) = (p.to_lon_lat(a.face, a.x, a.y), p.to_lon_lat(b.face, b.x, b.y));
            // The square of Web Mercator ends before the poles, where all longitudes are one.
            let lat = if p.faces() == 1 { lat.clamp(-MAX_LAT, MAX_LAT) } else { lat };
            prop_assert!((la - lat).abs() < 1e-7 && (la2 - lat).abs() < 1e-7, "{name}: {la}, {la2} for {lat}");
            if lat.abs() < 89.99 {
                prop_assert!(apart(lo, lon) < 1e-6 && apart(lo2, lon) < 1e-6, "{name}: {lo}, {lo2} for {lon}");
            }
        }
    }

    /// A point's tile at a zoom is the parent of its tile at the next (`floorRow_parent`), there is
    /// one, and it is where the point is (`worldScheme_sound`).
    #[test]
    fn tiles_lie_within_their_parents(lon in longitude(), lat in latitude()) {
        for (name, p) in projections() {
            let at = p.to_face(lon, lat);
            let f = FaceFeature { face: at.face, layer: 0, props: 0, min: 0, max: 15, geom: FaceGeom::Point([at.x, at.y]) };
            let mut pieces = vec![];
            tiler::pieces_of_buffered_into(&f, 0, 15, None, |_| 0.0, |_| 0.0, &mut vec![], &mut pieces);
            pieces.sort_by_key(|(k, _)| *k);
            prop_assert_eq!(pieces.len(), 16, "{}", name);
            let mut above = (at.face, 0, 0);
            for (k, ((z, face, x, y), _)) in pieces.iter().enumerate() {
                prop_assert_eq!((usize::from(*z), (*face, x / 2, y / 2)), (k, above), "{}", name);
                above = (*face, *x, *y);
                let n = f64::from(1u32 << z);
                prop_assert!((0..2).all(|i| { let (v, t) = ([at.x, at.y][i] * n, f64::from([*x, *y][i])); (t..=t + 1.0).contains(&v) }), "{name}: {x}/{y} at {z} for {at:?}");
            }
        }
    }

    /// The authalic latitude grows with the latitude, ends at the poles and comes back.
    #[test]
    fn authalic_latitudes_come_back(lat in latitude(), d in 1e-6..1.0f64) {
        use cosmotiler::core::body::ReferenceBody;
        for body in [&Wgs84 as &dyn ReferenceBody, &Grs80] {
            let a = body.geodetic_to_authalic_lat(lat);
            prop_assert!(a.abs() <= 90.0 && (body.authalic_to_geodetic_lat(a) - lat).abs() < 1e-9);
            // On a flattened body it is nearer the equator. Within a hundredth of a degree of a pole
            // its sine is too near 1 to tell.
            prop_assert!(a.abs() <= lat.abs() + 1e-6, "{a} for {lat}");
            let next = body.geodetic_to_authalic_lat((lat + d).min(90.0));
            prop_assert!(next > a || (next == a && lat.abs() > 89.99), "{next} after {a}");
        }
    }
}

proptest! {
    #![proptest_config(config(500))]

    /// Every piece of a line lies in a face and leaves it by an edge, and the next goes on where it
    /// ended; no vertex is lost.
    #[test]
    fn lines_go_on_in_the_next_face(line in prop::collection::vec((longitude(), -80.0..80.0f64), 2..6)) {
        let line: Vec<Pt> = line.into_iter().map(|(a, b)| [a, b]).collect();
        for (name, p) in projections() {
            let pieces = p.project_line(&line, 1e-7);
            let place = |face: u8, q: &Pt| p.to_lon_lat(face, q[0], q[1]);
            for (face, pts) in &pieces {
                prop_assert!(*face < p.faces() && pts.len() >= 2);
                prop_assert!(pts.iter().flatten().all(|v| (0.0..=1.0).contains(v)), "{name}: {pts:?}");
            }
            for w in pieces.windows(2) {
                let (end, start) = (w[0].1.last().unwrap(), &w[1].1[0]);
                let ((a, b), (c, d)) = (place(w[0].0, end), place(w[1].0, start));
                prop_assert!((b - d).abs() < 1e-5 && apart(a, c) < 1e-4, "{name}: {a} {b}, then {c} {d}");
                prop_assert!([end, start].iter().all(|q| q.iter().any(|v| *v == 0.0 || *v == 1.0)), "{name}: {end:?}, then {start:?}");
            }
            for v in &line {
                let there = pieces.iter().flat_map(|(f, pts)| pts.iter().map(|q| place(*f, q))).any(|(a, b)| apart(a, v[0]) < 1e-5 && (b - v[1]).abs() < 1e-5);
                prop_assert!(there || line.windows(2).any(|w| w[0] == w[1]), "{name}: {v:?} is lost of {line:?}: {pieces:?}");
            }
        }
    }

    /// Faces are of equal area: a polygon's parts have together the area it has on the sphere, holes
    /// taken off, whatever faces it runs across.
    #[test]
    fn a_polygon_keeps_its_area_over_faces(
        lon in longitude(), lat in -50.0..50.0f64,
        spokes in prop::collection::vec((0.1..0.9f64, 6.0..22.0f64), 5..12),
        hole in 0.0..5.0f64,
    ) {
        let n = spokes.len() as f64;
        let mut outer: Vec<Pt> = spokes.iter().enumerate().map(|(i, (a, d))| {
            let a = (i as f64 + a) / n * 2.0 * PI;
            [lon + d * a.cos(), lat + d * a.sin()]
        }).collect();
        outer.push(outer[0]);
        let mut holes = vec![];
        if hole > 0.5 {
            // Around the middle, so inside: no spoke is shorter than 6 and no two are far apart.
            let h = hole / 3.0;
            holes.push(vec![[lon - h, lat - h], [lon - h, lat + h], [lon + h, lat + h], [lon + h, lat - h], [lon - h, lat - h]]);
        }
        // The integral of the sine of the latitude along edges straight in degrees.
        let on_sphere = |r: &[Pt]| -> f64 {
            r.windows(2).map(|w| {
                let (a, b) = (w[0][1].to_radians(), w[1][1].to_radians());
                let mean = if (b - a).abs() < 1e-7 { a.sin() } else { (a.cos() - b.cos()) / (b - a) };
                -(w[1][0] - w[0][0]).to_radians() * mean
            }).sum()
        };
        prop_assume!(cosmotiler::geom::contains(&outer, [lon, lat]) && holes.iter().flatten().all(|p| cosmotiler::geom::contains(&outer, *p)));
        let want: f64 = on_sphere(&outer) + holes.iter().map(|h| on_sphere(h)).sum::<f64>();
        let faces = Healpix.project_polygon(&outer, &holes, 1e-7);
        let of = |r: &[Pt]| cosmotiler::geom::signed_area(r);
        let got: f64 = faces.iter().flat_map(|(_, ps)| ps).map(|(o, hs)| of(o) + hs.iter().map(|h| of(h)).sum::<f64>()).sum::<f64>() * PI / 3.0;
        let signs: Vec<(u8, f64, Vec<f64>)> = faces.iter().flat_map(|(f, ps)| ps.iter().map(|(o, hs)| (*f, of(o), hs.iter().map(|h| of(h)).collect()))).collect();
        // A ring that only touches the next face leaves a part of no area there, which no tile keeps.
        prop_assert!(signs.iter().all(|(_, o, hs)| *o > -1e-20 && hs.iter().all(|h| *h < 1e-20)), "{signs:?}");
        prop_assert!((got - want).abs() < 1e-6, "{got} for {want}: {signs:?}");
    }
}

/// The ends of the world and the corners of the square, to the last bit where they are asked to be.
#[test]
fn web_mercator_at_its_ends() {
    let at = |lon: f64, lat: f64| {
        let p = WebMercator.to_face(lon, lat);
        (p.x, p.y)
    };
    for (lat, y) in [(MAX_LAT, 1.0), (90.0, 1.0), (-MAX_LAT, 0.0), (-90.0, 0.0), (0.0, 0.5)] {
        assert_eq!((at(-180.0, lat), at(180.0, lat), at(0.0, lat)), ((0.0, y), (0.0, y), (0.5, y)));
    }
    // Below and above, tiles that a box meets: from the edge's own on, to the last there is.
    let range = |z, b| WebMercator::tile_range(z, b);
    assert_eq!(range(0, [-180.0, -90.0, 180.0, 90.0]), (0, 0, 0, 0));
    assert_eq!(range(2, [-180.0, -90.0, 180.0, 90.0]), (0, 3, 0, 3));
    assert_eq!(range(2, [-90.0, 0.0, 0.0, 10.0]), (1, 2, 2, 2));
    assert_eq!(range(2, [-500.0, -10.0, -170.0, -1.0]), (0, 0, 1, 1));
    assert_eq!(range(2, [170.0, 80.0, 500.0, 89.0]), (3, 3, 3, 3));
}

proptest! {
    #![proptest_config(config(4_000))]

    /// Most polygons lie within the square: their quick way gives what the way of all does, on
    /// whichever turn of the world they are given, each point on its own turn too, and across the
    /// antimeridian.
    #[test]
    fn the_quick_way_of_polygons_is_that_of_all(
        middle in prop_oneof![-170.0..170.0f64, prop::sample::select(vec![-180.0, 180.0, 179.0, 0.0])],
        around in prop::collection::vec((prop_oneof![4 => -9.0..9.0f64, 1 => Just(0.0), 1 => -100.0..100.0f64], -9.0..9.0f64), 2..9),
        turns in prop::collection::vec(prop::sample::select(vec![0.0, 0.0, 0.0, 360.0, -360.0]), 9), turn in prop::sample::select(vec![0.0, 360.0, -720.0]),
    ) {
        let mut ring: Vec<Pt> = around.iter().zip(&turns).map(|((dx, dy), t)| [middle + dx + turn + t, 30.0 + dy]).collect();
        ring.push(ring[0]);
        let quick = WebMercator.project_polygon(&ring, &[], 0.0);
        let of_all = cosmotiler::project::polygon_from_lines(&ring, &[], |r| WebMercator.project_line(r, 0.0));
        prop_assert_eq!(quick, of_all);
        // With a hole there is no quick way, and the hole stays.
        let hole: Vec<Pt> = [[-0.5, 29.5], [-0.5, 30.5], [0.5, 30.5], [0.5, 29.5], [-0.5, 29.5]].map(|p| [p[0] + middle, p[1]]).to_vec();
        let holes = [hole];
        let of_all = cosmotiler::project::polygon_from_lines(&ring, &holes, |r| WebMercator.project_line(r, 0.0));
        prop_assert_eq!(WebMercator.project_polygon(&ring, &holes, 0.0), of_all);
        let around = vec![[middle - 5.0, 25.0], [middle + 5.0, 25.0], [middle + 5.0, 35.0], [middle - 5.0, 35.0], [middle - 5.0, 25.0]];
        if middle.abs() < 170.0 {
            let made = WebMercator.project_polygon(&around, &holes, 0.0);
            prop_assert!(made.len() == 1 && made[0].1.len() == 1 && made[0].1[0].1.len() == 1, "{:?}", made);
        }
    }

    /// A tile is within bounds when its column and row are, their own included.
    #[test]
    fn tiles_within_bounds(z in 0..6u8, x in 0..32u32, y in 0..32u32, a in (-190.0..190.0f64, -90.0..90.0f64), b in (-190.0..190.0f64, -90.0..90.0f64)) {
        let last = (1u32 << z) - 1;
        let (x, y) = (x.min(last), y.min(last));
        let bounds = [a.0.min(b.0), a.1.min(b.1), a.0.max(b.0), a.1.max(b.1)];
        let n = f64::from(1u32 << z);
        let (low, high) = (WebMercator.to_lon_lat(0, f64::from(x) / n, f64::from(y) / n), WebMercator.to_lon_lat(0, f64::from(x + 1) / n, f64::from(y + 1) / n));
        // Beyond the ends of the world its outermost tiles stand for what is there.
        let far = |v: f64, at_end: bool, to: f64| if at_end { to } else { v };
        let meets = bounds[0] < far(high.0, x == last, 1e9) && bounds[2] >= far(low.0, x == 0, -1e9) && bounds[1] < far(high.1, y == last, 1e9) && bounds[3] >= far(low.1, y == 0, -1e9);
        prop_assert_eq!(WebMercator::tile_in_bounds((z, 0, x, y), bounds), meets, "{:?} {:?} {:?}", bounds, low, high);
    }
}

/// Corners of faces are places, and further beyond an edge in a cap a point is held to it.
#[test]
fn corners_and_beyond() {
    for face in 0..12u8 {
        for (x, y) in [(0.0, 0.0), (1.0, 0.0), (0.0, 1.0), (1.0, 1.0)] {
            let (lon, lat) = hpx::to_lon_lat(face, x, y);
            assert!((-180.0..180.0).contains(&lon) && (lat.to_radians().sin() - face_z(face, x, y)).abs() < 1e-12, "{face} {x} {y}: {lon} {lat}");
        }
        let middle = row_col(face).1 * 45.0;
        // North and south caps: a face is 90 degrees wide in them, whatever is asked.
        let beyond = if face < 4 { [(1.1, 0.5), (0.5, 1.1)] } else { [(-0.1, 0.5), (0.5, -0.1)] };
        if row_col(face).0 != 1.0 {
            for (x, y) in beyond {
                assert!((apart(hpx::to_lon_lat(face, x, y).0, middle) - 45.0).abs() < 1e-9, "{face} {x} {y}");
            }
        }
    }
    // Between the caps parallels are as wide everywhere: beyond is beyond.
    assert!(apart(hpx::to_lon_lat(4, 1.1, 0.5).0, 27.0) < 1e-9);
}

/// Lines that start on another turn, run along half the world or all of it, or lie on its end.
#[test]
fn lines_around_the_world() {
    let pieces = |l: &[Pt]| WebMercator.project_line(l, 0.0);
    let x = |lon: f64| (lon + 180.0) / 360.0;
    let near = |got: &[(u8, Vec<Pt>)], want: &[&[f64]]| {
        assert_eq!(got.len(), want.len(), "{got:?}");
        for ((_, g), w) in got.iter().zip(want) {
            assert!(g.len() == w.len() && g.iter().zip(*w).all(|(g, w)| (g[0] - w).abs() < 1e-12), "{got:?} for {want:?}");
        }
    };
    for turn in [-360.0, 0.0, 360.0, 720.0] {
        near(&pieces(&[[10.0 + turn, 0.0], [20.0 + turn, 5.0]]), &[&[x(10.0), x(20.0)]]);
        // The next point is taken on the turn next to the last one.
        near(&pieces(&[[10.0, 0.0], [20.0 + turn, 5.0]]), &[&[x(10.0), x(20.0)]]);
    }
    // Half the world is gone the way it is written, not over its end.
    near(&pieces(&[[-90.0, 0.0], [90.0, 0.0]]), &[&[0.25, 0.75]]);
    near(&pieces(&[[90.0, 0.0], [-90.0, 0.0]]), &[&[0.75, 0.25]]);
    near(&pieces(&[[-91.0, 0.0], [90.0, 0.0]]), &[&[x(-91.0), 0.0], &[1.0, 0.75]]);
    near(&pieces(&[[90.0, 0.0], [-91.0, 0.0]]), &[&[0.75, 1.0], &[0.0, x(-91.0)]]);
    // All of it, along the box of the world.
    near(&pieces(&[[-180.0, -90.0], [180.0, -90.0]]), &[&[0.0, 1.0]]);
    near(&pieces(&[[180.0, 5.0], [-180.0, 5.0]]), &[&[1.0, 0.0]]);
    // From its end on, nothing is all round.
    near(&pieces(&[[-180.0, 0.0], [170.0, 0.0]]), &[&[0.0, 0.0], &[1.0, x(170.0)]]);
}

/// Tiles of the square have a buffer, those of HEALPix are cut at their edge; polygons on an
/// ellipsoid lie where their corners do.
#[test]
fn what_projections_say_of_themselves() {
    for (name, p) in projections() {
        assert_eq!((p.faces(), p.buffers_tiles()), if name == "Web Mercator" { (1, true) } else { (12, false) });
        let ring: Vec<Pt> = vec![[139.0, 35.0], [139.5, 35.0], [139.5, 35.5], [139.0, 35.5], [139.0, 35.0]];
        let polys = p.project_polygon(&ring, &[], 1e-3);
        let corners: Vec<Pt> = ring
            .iter()
            .map(|q| {
                let at = p.to_face(q[0], q[1]);
                assert_eq!(at.face, polys[0].0);
                [at.x, at.y]
            })
            .collect();
        assert!(polys.len() == 1 && polys[0].1.len() == 1 && polys[0].1[0].1.is_empty(), "{name}: {polys:?}");
        let outline = &polys[0].1[0].0;
        assert!(corners.iter().all(|c| outline.iter().any(|q| (q[0] - c[0]).abs() < 1e-12 && (q[1] - c[1]).abs() < 1e-12)), "{name}");
        assert!((cosmotiler::geom::signed_area(outline) - cosmotiler::geom::signed_area(&corners)).abs() < 1e-6);
    }
}

/// Every revision of the EqualTiles words can be asked for by its date, and the last is the newest.
#[test]
fn revisions_go_by_their_dates() {
    use cosmotiler::core::equaltiles::{REVISIONS, by_name, latest};
    assert!(REVISIONS.windows(2).all(|w| w[0].revision < w[1].revision));
    for r in &REVISIONS {
        assert_eq!(by_name(r.revision), Some(r));
        assert_eq!((r.ellipsoid("wgs84"), r.ellipsoid("GRS80"), r.ellipsoid("")), (Some("WGS84"), None, None));
    }
    assert_eq!((by_name("latest"), Some(latest())), (REVISIONS.last(), REVISIONS.last()));
    assert_eq!(by_name("2026-01-01"), None);
}
