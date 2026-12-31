// Cutting polygons at a tile's edges without zero-width bridges.
//
// Clipping a ring as one ring (Sutherland-Hodgman) joins the pieces of a polygon that leaves a tile
// and comes back through the same edge with a stretch along that edge, out and back: a bridge of
// zero width. Drawn with antialiasing its outline shows as a line across whatever lies between
// (seen across the Keweenaw peninsula, Lake Superior, in the official bundle). Here the pieces
// inside the tile are closed along the tile's edge instead.

use cosmotiler::geom::{Rect, area_within, clip_polygon, clip_ring, clip_ring_halfplane, signed_area};

const R: Rect = Rect { x0: 0.0, y0: 0.0, x1: 10.0, y1: 10.0 };

fn ring(pts: &[[f64; 2]]) -> Vec<[f64; 2]> {
    let mut r = pts.to_vec();
    r.push(pts[0]);
    r
}

fn area(polys: &[(Vec<[f64; 2]>, Vec<Vec<[f64; 2]>>)]) -> f64 {
    polys.iter().map(|(o, hs)| signed_area(o) + hs.iter().map(|h| signed_area(h)).sum::<f64>()).sum()
}

/// Segments of every ring that lie on the line y = 10 and overlap x in (a, b).
fn on_top_between(polys: &[(Vec<[f64; 2]>, Vec<Vec<[f64; 2]>>)], a: f64, b: f64) -> usize {
    let mut n = 0;
    for (o, hs) in polys {
        for r in std::iter::once(o).chain(hs) {
            for w in r.windows(2) {
                if w[0][1] == 10.0 && w[1][1] == 10.0 && w[0][0].max(w[1][0]) > a && w[0][0].min(w[1][0]) < b {
                    n += 1;
                }
            }
        }
    }
    n
}

#[test]
fn two_arms_joined_outside_become_two_polygons_without_a_bridge() {
    // A C turned over: arms x 1..3 and 7..9 from y 2 up out of the tile, joined above it at y 11..12.
    let c = ring(&[[1.0, 2.0], [3.0, 2.0], [3.0, 11.0], [7.0, 11.0], [7.0, 2.0], [9.0, 2.0], [9.0, 12.0], [1.0, 12.0]]);
    let p = clip_polygon(&c, &[], &R);
    assert_eq!(p.len(), 2, "{p:?}");
    assert!((area(&p) - 32.0).abs() < 1e-9, "{}", area(&p));
    assert_eq!(on_top_between(&p, 3.0, 7.0), 0, "{p:?}");
}

#[test]
fn hole_that_crosses_the_edge_bites_into_the_polygon() {
    let outer = ring(&[[-5.0, -5.0], [15.0, -5.0], [15.0, 15.0], [-5.0, 15.0]]);
    // clockwise hole x 4..6, y 8..12: crosses the top edge
    let hole = ring(&[[4.0, 8.0], [4.0, 12.0], [6.0, 12.0], [6.0, 8.0]]);
    let p = clip_polygon(&outer, &[hole], &R);
    assert_eq!(p.len(), 1, "{p:?}");
    assert!((area(&p) - (100.0 - 4.0)).abs() < 1e-9, "{}", area(&p));
    assert_eq!(on_top_between(&p, 4.0, 6.0), 0, "{p:?}");
}

#[test]
fn polygon_over_the_whole_tile_with_a_hole_inside() {
    let outer = ring(&[[-5.0, -5.0], [15.0, -5.0], [15.0, 15.0], [-5.0, 15.0]]);
    let hole = ring(&[[4.0, 4.0], [4.0, 6.0], [6.0, 6.0], [6.0, 4.0]]);
    let p = clip_polygon(&outer, &[hole], &R);
    assert_eq!(p.len(), 1);
    assert_eq!(p[0].1.len(), 1);
    assert!((area(&p) - 96.0).abs() < 1e-9);
}

#[test]
fn polygon_that_is_the_tile_itself() {
    let sq = ring(&[[0.0, 0.0], [10.0, 0.0], [10.0, 10.0], [0.0, 10.0]]);
    let p = clip_polygon(&sq, &[], &R);
    assert_eq!(p.len(), 1);
    assert!((area(&p) - 100.0).abs() < 1e-9);
}

#[test]
fn polygon_inside_is_kept_and_outside_is_dropped() {
    let inside = ring(&[[2.0, 2.0], [4.0, 2.0], [4.0, 4.0], [2.0, 4.0]]);
    assert_eq!(clip_polygon(&inside, &[], &R), vec![(inside.clone(), vec![])]);
    let outside = ring(&[[12.0, 2.0], [14.0, 2.0], [14.0, 4.0], [12.0, 4.0]]);
    assert!(clip_polygon(&outside, &[], &R).is_empty());
    // around the tile but not over it: a frame
    let frame_outer = ring(&[[-5.0, -5.0], [15.0, -5.0], [15.0, 15.0], [-5.0, 15.0]]);
    let frame_hole = ring(&[[-1.0, -1.0], [-1.0, 11.0], [11.0, 11.0], [11.0, -1.0]]);
    assert!(clip_polygon(&frame_outer, &[frame_hole], &R).is_empty());
}

#[test]
fn polygon_along_an_edge_from_outside_adds_nothing_on_it() {
    // Outside the tile, touching its right edge along y 2..8: no area inside.
    let touch = ring(&[[10.0, 2.0], [14.0, 2.0], [14.0, 8.0], [10.0, 8.0]]);
    assert!(clip_polygon(&touch, &[], &R).is_empty());
}

#[test]
fn a_needle_that_crosses_itself_at_the_edge_does_not_fill_the_tile() {
    // West of the tile, with a needle into it whose way in and way out cross (simplified rings do
    // that): the way in meets the edge above the way out, so closing along the edge from the way
    // out to the way in would go the long way round the tile. Seen at Norder 5 near Lake Superior.
    let p = ring(&[[-10.0, 2.0], [-1.0, 2.0], [-1.0, 5.0], [0.002, 5.005], [0.001, 5.0], [-1.0, 5.01], [-1.0, 8.0], [-10.0, 8.0]]);
    let out = clip_polygon(&p, &[], &R);
    assert!(area(&out) < 1e-3, "{}: {out:?}", area(&out));
}

#[test]
fn a_needle_into_a_polygon_over_the_tile_leaves_it_covered() {
    // The same needle as a hole's into a polygon over the whole tile: still covered.
    let outer = ring(&[[-20.0, -20.0], [30.0, -20.0], [30.0, 30.0], [-20.0, 30.0]]);
    let hole: Vec<[f64; 2]> = ring(&[[-10.0, 2.0], [-1.0, 2.0], [-1.0, 5.0], [0.002, 5.005], [0.001, 5.0], [-1.0, 5.01], [-1.0, 8.0], [-10.0, 8.0]]).into_iter().rev().collect();
    let out = clip_polygon(&outer, &[hole], &R);
    assert!((area(&out) - 100.0).abs() < 1e-2, "{}: {out:?}", area(&out));
}

#[test]
fn a_needle_that_goes_back_the_way_it_came_does_not_fill_the_tile() {
    // A pond simplified into a needle: in through the top edge and back out along the same path.
    // Seen at Norder 5 west of Lake Superior (face 2, tile 31/4).
    let p = ring(&[[6.0, 13.0], [6.0, 12.0], [6.40, 12.0], [6.40, 10.0], [6.41, 9.9], [6.38, 9.6], [6.39, 9.9], [6.40, 10.0], [6.41, 12.0], [7.0, 12.0], [7.0, 13.0]]);
    let out = clip_polygon(&p, &[], &R);
    assert!(area(&out) < 0.1, "{}: {out:?}", area(&out));
}

#[test]
fn never_more_area_than_the_polygon_has() {
    // Whatever the rings look like, a cut piece cannot be larger than the polygon.
    let p = ring(&[[6.0, 13.0], [6.0, 12.0], [6.40, 12.0], [6.40, 9.0], [6.41, 9.9], [6.38, 9.6], [6.39, 9.9], [6.40, 9.0], [6.41, 12.0], [7.0, 12.0], [7.0, 13.0]]);
    let own: f64 = signed_area(&p);
    let out = clip_polygon(&p, &[], &R);
    assert!(area(&out) <= own.abs() + 1e-9, "{} > {own}", area(&out));
}

#[test]
fn a_face_corner_sliver_crossing_the_tile_is_kept() {
    // Land of a regional extract cut at a face edge (face 2, Norder 9 tile 483/110, pixels): one
    // edge runs through the tile top to bottom, the land is east of it.
    let o = vec![
        [2097152.0, 879762.0813407702],
        [2016280.9824858545, 960633.0988549157],
        [1957838.5626144144, 139313.9556781802],
        [1953710.19092745, 135185.13455880934],
        [2088895.3254862567, 0.0],
        [2097152.0, 0.0],
        [2097152.0, 879762.0813407702],
    ];
    let r = Rect { x0: 1978368.0, y0: 450560.0, x1: 1982464.0, y1: 454656.0 };
    let p = clip_polygon(&o, &[], &r);
    let a = area(&p) / (4096.0 * 4096.0);
    assert!(a > 0.4 && a < 0.7, "{a}: {p:?}");
}

// Rings that cross themselves. Closing the pieces along the tile's edge knows only how the ring
// runs inside the tile, so it can be wrong by whole turns around everything in it: the area is then
// off by a whole number of tiles (LeanComputationalGeometry, ClipRing.lean, has what the area in
// the tile must be: `signedArea2_clipRing_add`).

#[test]
fn a_crossed_ring_larger_than_the_tile_does_not_invert_it() {
    // A figure of eight: clockwise around the strip x 0..2 of the tile, and the other way, larger,
    // below it.
    let p = ring(&[[-5.0, -5.0], [-5.0, 15.0], [2.0, 15.0], [2.0, -5.0], [-50.0, -60.0], [50.0, -60.0]]);
    let own = signed_area(&p);
    assert!(own > 100.0, "larger than the tile: {own}");
    let out = clip_polygon(&p, &[], &R);
    // The strip, not the other 80 of the tile.
    assert!((area(&out).abs() - 20.0).abs() < 1.0, "{}: {out:?}", area(&out));
}

#[test]
fn a_tile_the_ring_goes_round_twice_is_covered() {
    let p = ring(&[[-5.0, -5.0], [15.0, -5.0], [15.0, 15.0], [-5.0, 15.0], [-5.0, -5.0], [16.0, -6.0], [16.0, 16.0], [-6.0, 16.0]]);
    let out = clip_polygon(&p, &[], &R);
    assert!(!out.is_empty());
    assert!(out[0].0.iter().any(|q| q == &[0.0, 0.0]) && out[0].0.iter().any(|q| q == &[10.0, 10.0]), "{out:?}");
}

// Polygons cut to the tile before (in halves, or with the sea): two arms joined by a stretch along
// the tile's edge. The piece is as large as the polygon, so a check that it is not larger, to nine
// digits, went off for nothing and left the stretch in.

#[test]
fn a_dropped_needle_does_not_bring_the_bridge_back() {
    // The needle, 0.004 deep in the left arm, is left out: the piece is larger by 0.000004.
    let p = ring(&[[0.0, 2.0], [3.0, 2.0], [3.0, 10.0], [7.0, 10.0], [7.0, 2.0], [9.0, 2.0], [9.0, 10.0], [0.0, 10.0], [0.0, 5.002], [0.004, 5.001], [0.0, 5.0]]);
    let out = clip_polygon(&p, &[], &R);
    assert_eq!(out.len(), 2, "{out:?}");
    assert_eq!(on_top_between(&out, 3.0, 7.0), 0, "{out:?}");
}

/// A generator of numbers in 0..1 (xorshift).
fn numbers(mut s: u64) -> impl FnMut() -> f64 {
    move || {
        s ^= s << 13;
        s ^= s >> 7;
        s ^= s << 17;
        (s >> 11) as f64 / (1u64 << 53) as f64
    }
}

#[test]
fn a_polygon_cut_in_halves_first_is_not_inverted() {
    // Large areas are cut in halves, ring by ring, before they are cut to tiles. That leaves
    // stretches along the edge, out and back, and closing the pieces of a ring that touches or
    // crosses itself can then take the wrong side. The polygon being larger than the tile, a check
    // against its area did not show it: Protomaps' tile 8/225/101 (Nagoya) was all sea, and 13 tiles
    // of the world's sea, up to zoom 12, were filled the wrong way.
    let mut rnd = numbers(0x2545_F491_4F6C_DD1D);
    for i in 0..20_000 {
        // Around a point, at growing angles.
        let n = 8 + (rnd() * 30.0) as usize;
        let c = [rnd() * 40.0 - 10.0, rnd() * 40.0 - 10.0];
        let p = ring(
            &(0..n)
                .map(|k| {
                    let (a, d) = ((k as f64 + rnd() * 0.9) / n as f64 * std::f64::consts::TAU, 3.0 + rnd() * rnd() * 60.0);
                    [c[0] + d * a.cos(), c[1] + d * a.sin()]
                })
                .collect::<Vec<_>>(),
        );
        // Rounded coarsely, so that some touch themselves (none that do not came out wrong).
        let p: Vec<[f64; 2]> = p.iter().map(|q| q.map(|v| (v / 5.0).round() * 5.0)).collect();
        let want = area_within(&p, &R);
        let mut half = p;
        for (axis, bound, above) in [(1, 20.0, false), (0, 20.0, false), (1, 10.0, false), (0, 10.0, false), (1, 0.0, true)] {
            half = clip_ring_halfplane(&half, axis, bound, above);
        }
        let out = clip_polygon(&half, &[], &R);
        assert!((area(&out).abs() - want.abs()).abs() < 1.0, "{i}: {} for {want}: {half:?}", area(&out));
    }
}

#[test]
fn no_random_ring_comes_out_a_tile_too_large_or_too_small() {
    let mut rnd = numbers(0x9E37_79B9_7F4A_7C15);
    let mut crossed_edge = 0;
    for i in 0..20_000 {
        let n = 3 + (rnd() * 10.0) as usize;
        let size = 10.0 * 10f64.powf(rnd() * 1.6 - 0.4);
        let (cx, cy) = (rnd() * 16.0 - 3.0 + (rnd() - 0.5) * size, rnd() * 16.0 - 3.0 + (rnd() - 0.5) * size);
        let mut p = ring(&(0..n).map(|_| [cx + (rnd() * 2.0 - 1.0) * size, cy + (rnd() * 2.0 - 1.0) * size]).collect::<Vec<_>>());
        if signed_area(&p) < 0.0 {
            p.reverse();
        }
        let within = signed_area(&clip_ring(&p, &R));
        assert!((area_within(&p, &R) - within).abs() < 1e-9 * (1.0 + size * size), "{i}: {} {within}", area_within(&p, &R));
        let out = clip_polygon(&p, &[], &R);
        crossed_edge += !out.is_empty() as u32;
        // A ring is turned to have its inside on the left, so the sign is lost.
        assert!((area(&out).abs() - within.abs()).abs() < 1.0, "{i}: {} for {within}: {p:?}", area(&out));
    }
    assert!(crossed_edge > 5_000, "{crossed_edge}");
}
