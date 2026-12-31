// The tile projection behind the pipeline: HEALPix (EqualTiles, 12 faces) or Web Mercator (XYZ,
// one face). Face coordinates are in [0, 1] with y towards the north in both.

use cosmotiler::core::projection::{Healpix, TileProjection, WebMercator};
use cosmotiler::hpx;
use cosmotiler::osm::contains;
use cosmotiler::project::{TOL, project_line, project_polygon};

const PLACES: [[f64; 2]; 5] = [[139.6917, 35.6895], [-0.1276, 51.5072], [-70.0, -60.0], [179.9, 10.0], [-179.9, -10.0]];

#[test]
fn healpix_is_the_equaltiles_projection() {
    let p = Healpix;
    assert_eq!(p.faces(), 12);
    for [lon, lat] in PLACES {
        assert_eq!(p.to_face(lon, lat), hpx::to_face(lon, lat));
    }
    let line = [[5.0, 45.0], [85.0, 75.0], [100.0, 60.0]];
    assert_eq!(p.project_line(&line, TOL), project_line(&line, TOL));
    let ring = [[80.0, 50.0], [100.0, 50.0], [100.0, 60.0], [80.0, 60.0], [80.0, 50.0]];
    assert_eq!(p.project_polygon(&ring, &[], TOL), project_polygon(&ring, &[], TOL));
}

/// Standard slippy-map tile of a point (y down), for zoom z.
fn xyz(lon: f64, lat: f64, z: u8) -> (u32, u32) {
    let n = (1u32 << z) as f64;
    let x = (lon + 180.0) / 360.0;
    let y = (1.0 - lat.to_radians().tan().asinh() / std::f64::consts::PI) / 2.0;
    ((x * n) as u32, (y * n) as u32)
}

#[test]
fn web_mercator_has_one_face_and_the_slippy_map_tiles() {
    let p = WebMercator;
    assert_eq!(p.faces(), 1);
    // Tokyo at zoom 12 is tile 3637/1612.
    assert_eq!(xyz(139.6917, 35.6895, 12), (3637, 1612));
    for [lon, lat] in PLACES {
        let q = p.to_face(lon, lat);
        assert_eq!(q.face, 0);
        let n = 4096.0;
        // y towards the north: the slippy map's row counts from the top.
        let (x, y) = ((q.x * n) as u32, ((1.0 - q.y) * n) as u32);
        assert_eq!((x, y), xyz(lon, lat, 12), "{lon} {lat}");
    }
    let c = p.to_face(0.0, 0.0);
    assert!((c.x - 0.5).abs() < 1e-12 && (c.y - 0.5).abs() < 1e-12, "{c:?}");
}

#[test]
fn web_mercator_clamps_latitude_to_the_square() {
    let p = WebMercator;
    assert_eq!(p.to_face(10.0, 89.0).y, 1.0);
    assert_eq!(p.to_face(10.0, -90.0).y, 0.0);
    let top = p.to_face(-180.0, 85.051_128_779_806_59);
    assert!(top.x == 0.0 && (top.y - 1.0).abs() < 1e-12, "{top:?}");
}

#[test]
fn web_mercator_back_to_lon_lat() {
    let p = WebMercator;
    for [lon, lat] in PLACES {
        let q = p.to_face(lon, lat);
        let (lo, la) = p.to_lon_lat(q.face, q.x, q.y);
        assert!((lo - lon).abs() < 1e-9 && (la - lat).abs() < 1e-9, "{lon} {lat} -> {lo} {la}");
    }
}

#[test]
fn web_mercator_adds_no_points_to_a_long_edge() {
    let p = WebMercator.project_line(&[[5.0, 45.0], [85.0, 75.0]], TOL);
    assert_eq!(p.len(), 1);
    assert_eq!(p[0].1.len(), 2);
}

#[test]
fn web_mercator_splits_a_line_at_the_antimeridian() {
    let w = WebMercator;
    let p = w.project_line(&[[179.0, 10.0], [-179.0, 12.0]], TOL);
    assert_eq!(p.len(), 2, "{p:?}");
    assert!(p.iter().all(|(f, _)| *f == 0));
    let end = *p[0].1.last().unwrap();
    let start = p[1].1[0];
    assert_eq!(end[0], 1.0);
    assert_eq!(start[0], 0.0);
    assert_eq!(end[1], start[1]);
    // Halfway in x, so halfway in y between the ends.
    let (a, b) = (w.to_face(179.0, 10.0).y, w.to_face(-179.0, 12.0).y);
    assert!((end[1] - (a + b) / 2.0).abs() < 1e-12);
    // Going west across it too.
    let q = w.project_line(&[[-179.0, 12.0], [179.0, 10.0]], TOL);
    assert_eq!(q.len(), 2);
    assert_eq!(q[0].1.last().unwrap()[0], 0.0);
    assert_eq!(q[1].1[0][0], 1.0);
}

fn inside(pieces: &[(u8, Vec<(Vec<[f64; 2]>, Vec<Vec<[f64; 2]>>)>)], lon: f64, lat: f64) -> bool {
    let q = WebMercator.to_face(lon, lat);
    pieces.iter().filter(|(f, _)| *f == q.face).flat_map(|(_, ps)| ps).any(|(o, hs)| contains(o, [q.x, q.y]) && !hs.iter().any(|h| contains(h, [q.x, q.y])))
}

#[test]
fn web_mercator_cuts_a_polygon_at_the_antimeridian() {
    // 170 E to 170 W, counter-clockwise, with a hole across the antimeridian too.
    let outer = vec![[170.0, 0.0], [-170.0, 0.0], [-170.0, 10.0], [170.0, 10.0], [170.0, 0.0]];
    let hole = vec![[178.0, 4.0], [178.0, 6.0], [-178.0, 6.0], [-178.0, 4.0], [178.0, 4.0]];
    let pieces = WebMercator.project_polygon(&outer, &[hole], TOL);
    assert_eq!(pieces.len(), 1);
    assert_eq!(pieces[0].1.len(), 2, "{pieces:?}");
    for (lon, lat, want) in [
        (175.0, 5.0, true),
        (-175.0, 5.0, true),
        (179.0, 2.0, true),
        (-179.0, 8.0, true),
        (179.0, 5.0, false),
        (-179.0, 5.0, false),
        (0.0, 5.0, false),
        (165.0, 5.0, false),
        (-165.0, 5.0, false),
        (175.0, 12.0, false),
    ] {
        assert_eq!(inside(&pieces, lon, lat), want, "{lon} {lat}");
    }
}

#[test]
fn web_mercator_keeps_a_polygon_off_the_antimeridian() {
    let r = vec![[7.0, 43.0], [8.0, 43.0], [8.0, 44.0], [7.0, 43.0]];
    let pieces = WebMercator.project_polygon(&r, &[], TOL);
    assert_eq!(pieces.len(), 1);
    assert_eq!(pieces[0].1.len(), 1);
    assert_eq!(pieces[0].1[0].0.len(), 4);
}

#[test]
fn web_mercator_closes_a_ring_around_the_pole_along_the_square() {
    // Land to the left, going west along 70 S: the land is to the south.
    let mut ring: Vec<[f64; 2]> = (0..=36).map(|i| [180.0 - 10.0 * i as f64, -70.0]).collect();
    ring.pop();
    ring.push(ring[0]);
    let pieces = WebMercator.project_polygon(&ring, &[], TOL);
    for (lon, lat, want) in [(0.0, -80.0, true), (-179.5, -75.0, true), (179.5, -75.0, true), (0.0, -60.0, false), (90.0, 0.0, false)] {
        assert_eq!(inside(&pieces, lon, lat), want, "{lon} {lat}");
    }
}

#[test]
fn web_mercator_keeps_an_edge_along_the_box_of_the_world() {
    // Land made in the box -180..180 (coast::land): Antarctica's coast going west along 78 S, then
    // the box's edges, the bottom one from 180 W to 180 E. Taken the short way it would vanish.
    let mut ring: Vec<[f64; 2]> = (0..=36).map(|i| [180.0 - 10.0 * i as f64, -78.0]).collect();
    ring.extend([[-180.0, -90.0], [180.0, -90.0], [180.0, -78.0]]);
    let pieces = WebMercator.project_polygon(&ring, &[], TOL);
    for (lon, lat, want) in [(0.0, -80.0, true), (-179.9, -84.0, true), (179.9, -84.0, true), (0.0, -70.0, false)] {
        assert_eq!(inside(&pieces, lon, lat), want, "{lon} {lat}");
    }
}
