use cosmotiler::project::*;

#[test]
fn short_segment_stays_two_points() {
    let p = project_line(&[[7.42, 43.73], [7.43, 43.74]], TOL);
    assert_eq!(p.len(), 1);
    assert_eq!(p[0].1.len(), 2);
}

#[test]
fn long_segment_that_bends_gets_points() {
    // A diagonal edge in lon/lat is curved in face coordinates. (A parallel in the polar cap
    // would not do: it is straight there.)
    let p = project_line(&[[5.0, 45.0], [85.0, 75.0]], TOL);
    assert_eq!(p.len(), 1);
    assert!(p[0].1.len() > 50, "{}", p[0].1.len());
}

#[test]
fn line_across_faces_is_split_on_the_edge() {
    let p = project_line(&[[80.0, 60.0], [100.0, 60.0]], TOL);
    assert_eq!(p.iter().map(|x| x.0).collect::<Vec<_>>(), vec![0, 1]);
    let end = *p[0].1.last().unwrap();
    let start = p[1].1[0];
    let on_edge = |q: [f64; 2]| q.iter().any(|v| *v == 0.0 || *v == 1.0);
    assert!(on_edge(end) && on_edge(start), "{end:?} {start:?}");
}

#[test]
fn across_the_antimeridian_goes_the_short_way() {
    let p = project_line(&[[179.9, 10.0], [-179.9, 10.0]], TOL);
    let n: usize = p.iter().map(|x| x.1.len()).sum();
    assert!(n <= 4, "{p:?}");
}

#[test]
fn ring_in_one_face() {
    let r = project_ring(&[[7.0, 43.0], [8.0, 43.0], [8.0, 44.0], [7.0, 43.0]], TOL).unwrap();
    assert_eq!(r.0, 0);
    assert_eq!(r.1.first(), r.1.last());
}

// Polygons across face edges: cut per face, each piece closed along the face's edge.

use cosmotiler::hpx::to_face;
use cosmotiler::osm::contains;

/// A lon/lat rectangle as a counter-clockwise ring, with points every `step` degrees (edges are
/// straight in lon/lat; short steps keep it a plain rectangle).
fn rect(lon0: f64, lat0: f64, lon1: f64, lat1: f64, ccw: bool) -> Vec<[f64; 2]> {
    let mut r = vec![];
    let n = 20;
    for i in 0..n {
        r.push([lon0 + (lon1 - lon0) * i as f64 / n as f64, lat0]);
    }
    for i in 0..n {
        r.push([lon1, lat0 + (lat1 - lat0) * i as f64 / n as f64]);
    }
    for i in 0..n {
        r.push([lon1 - (lon1 - lon0) * i as f64 / n as f64, lat1]);
    }
    for i in 0..n {
        r.push([lon0, lat1 - (lat1 - lat0) * i as f64 / n as f64]);
    }
    r.push(r[0]);
    if !ccw {
        r.reverse();
    }
    r
}

/// Inside the projected pieces: the point's face has a piece whose outer ring holds it and none of
/// whose holes do.
fn inside(pieces: &[(u8, Vec<(Vec<[f64; 2]>, Vec<Vec<[f64; 2]>>)>)], lon: f64, lat: f64) -> bool {
    let q = to_face(lon, lat);
    pieces.iter().filter(|(f, _)| *f == q.face).flat_map(|(_, ps)| ps).any(|(o, hs)| contains(o, [q.x, q.y]) && !hs.iter().any(|h| contains(h, [q.x, q.y])))
}

fn check(outer: Vec<[f64; 2]>, holes: Vec<Vec<[f64; 2]>>, expect_faces: &[u8], is_in: impl Fn(f64, f64) -> bool, (lon0, lat0, lon1, lat1): (f64, f64, f64, f64)) {
    let pieces = project_polygon(&outer, &holes, TOL);
    let faces: Vec<u8> = pieces.iter().map(|p| p.0).collect();
    assert_eq!(faces, expect_faces);
    for (_, ps) in &pieces {
        for (o, hs) in ps {
            for p in o.iter().chain(hs.iter().flatten()) {
                assert!((0.0..=1.0).contains(&p[0]) && (0.0..=1.0).contains(&p[1]), "{p:?}");
            }
        }
    }
    let mut wrong = vec![];
    for i in 0..=60 {
        for j in 0..=60 {
            // sample a margin around the rectangle too, off the sample grid of the edges
            let lon = lon0 - 0.5 + (lon1 - lon0 + 1.0) * (i as f64 + 0.37) / 61.0;
            let lat = lat0 - 0.5 + (lat1 - lat0 + 1.0) * (j as f64 + 0.41) / 61.0;
            if inside(&pieces, lon, lat) != is_in(lon, lat) {
                wrong.push((lon, lat));
            }
        }
    }
    assert!(wrong.is_empty(), "{} of 3721 samples wrong, e.g. {:?}", wrong.len(), &wrong[..wrong.len().min(5)]);
}

#[test]
fn polygon_across_a_polar_cap_face_edge_is_cut_into_both_faces() {
    // Around Lake Superior: lon -90 is the edge of faces 2 and 3.
    let b = (-91.0, 47.0, -89.0, 48.0);
    check(rect(b.0, b.1, b.2, b.3, true), vec![], &[2, 3], |lon, lat| lon > b.0 && lon < b.2 && lat > b.1 && lat < b.3, b);
}

#[test]
fn polygon_across_a_polar_equatorial_face_edge_is_cut_into_both_faces() {
    // Kentucky: the edge of faces 3 and 7.
    let b = (-85.6, 36.6, -84.4, 37.4);
    check(rect(b.0, b.1, b.2, b.3, true), vec![], &[3, 7], |lon, lat| lon > b.0 && lon < b.2 && lat > b.1 && lat < b.3, b);
}

#[test]
fn hole_across_a_face_edge_stays_a_hole_in_both_faces() {
    let b = (-91.0, 47.0, -89.0, 48.0);
    let h = (-90.5, 47.3, -89.5, 47.7);
    let is_in = |lon: f64, lat: f64| (lon > b.0 && lon < b.2 && lat > b.1 && lat < b.3) && !(lon > h.0 && lon < h.2 && lat > h.1 && lat < h.3);
    check(rect(b.0, b.1, b.2, b.3, true), vec![rect(h.0, h.1, h.2, h.3, false)], &[2, 3], is_in, b);
}

#[test]
fn polygon_in_one_face_is_unchanged() {
    let r = rect(139.0, 35.0, 140.0, 36.0, true);
    let pieces = project_polygon(&r, &[], TOL);
    assert_eq!(pieces.len(), 1);
    assert_eq!(pieces[0].1.len(), 1);
    assert_eq!(pieces[0].1[0].0, project_ring(&r, TOL).unwrap().1);
}

#[test]
fn large_rectangle_over_three_faces() {
    // Faces 2, 3 and 7 meet near (-90, 41.8): a regional extract's land box can cover all three.
    let b = (-100.0, 35.0, -80.0, 50.0);
    let pieces = project_polygon(&rect(b.0, b.1, b.2, b.3, true), &[], TOL);
    let faces: Vec<u8> = pieces.iter().map(|p| p.0).collect();
    check(rect(b.0, b.1, b.2, b.3, true), vec![], &faces, |lon, lat| lon > b.0 && lon < b.2 && lat > b.1 && lat < b.3, b);
    assert_eq!(faces, vec![2, 3, 7]);
}
