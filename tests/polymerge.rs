//! Merging nearby polygons as Planetiler's `FeatureMerge.mergeNearbyPolygons` does. Coordinates
//! are a tile's 4096 grid; sizes in pixels of a 256-pixel tile (16 units).

use cosmotiler::polymerge::merge_nearby;

/// A square of `d` pixels at (`x`, `y`) pixels, counter-clockwise.
fn sq(x: f64, y: f64, d: f64) -> Vec<Vec<[i32; 2]>> {
    let u = |v: f64| (v * 16.0).round() as i32;
    vec![vec![[u(x), u(y)], [u(x + d), u(y)], [u(x + d), u(y + d)], [u(x), u(y + d)], [u(x), u(y)]]]
}

fn area_px(r: &[[i32; 2]]) -> f64 {
    let n = r.len();
    ((0..n).map(|i| r[i][0] as i64 * r[(i + 1) % n][1] as i64 - r[(i + 1) % n][0] as i64 * r[i][1] as i64).sum::<i64>() as f64 / 2.0).abs() / 256.0
}

#[test]
fn touching_polygons_become_one() {
    let out = merge_nearby(vec![sq(10.0, 10.0, 4.0), sq(14.0, 10.0, 4.0)], 3.125, 3.125, 0.5, 0.5);
    assert_eq!(out.len(), 1);
    // The two squares' area, give or take the grid.
    assert!((area_px(&out[0][0]) - 32.0).abs() < 1.0, "{}", area_px(&out[0][0]));
}

#[test]
fn polygons_closer_than_the_distance_join_and_far_ones_do_not() {
    let out = merge_nearby(vec![sq(10.0, 10.0, 4.0), sq(14.25, 10.0, 4.0), sq(40.0, 40.0, 4.0)], 3.125, 3.125, 0.5, 0.5);
    assert_eq!(out.len(), 2);
}

#[test]
fn small_polygons_and_holes_go() {
    // A lone 1 px square is under 3.125 px²; a 2 px square stays.
    let out = merge_nearby(vec![sq(10.0, 10.0, 1.0), sq(40.0, 40.0, 2.0)], 3.125, 3.125, 0.5, 0.5);
    assert_eq!(out.len(), 1);
    // A ring of four touching bars around a 3 px hole: one polygon, its hole kept; around a 1 px
    // hole, the hole goes.
    for (hole, holes) in [(3.0, 1), (1.0, 0)] {
        let w = 4.0;
        let bars = vec![sq(0.0, 0.0, w), sq(w, 0.0, w)].into_iter().chain([
            vec![vec![[0, (w * 16.0) as i32], [(w * 16.0) as i32, (w * 16.0) as i32], [(w * 16.0) as i32, ((w + hole) * 16.0) as i32], [0, ((w + hole) * 16.0) as i32], [0, (w * 16.0) as i32]]],
            vec![vec![[((w + hole) * 16.0) as i32, (w * 16.0) as i32], [(2.0 * w * 16.0) as i32, (w * 16.0) as i32], [(2.0 * w * 16.0) as i32, ((w + hole) * 16.0) as i32], [((w + hole) * 16.0) as i32, ((w + hole) * 16.0) as i32], [((w + hole) * 16.0) as i32, (w * 16.0) as i32]]],
            vec![vec![[0, ((w + hole) * 16.0) as i32], [(2.0 * w * 16.0) as i32, ((w + hole) * 16.0) as i32], [(2.0 * w * 16.0) as i32, ((2.0 * w + hole) * 16.0) as i32], [0, ((2.0 * w + hole) * 16.0) as i32], [0, ((w + hole) * 16.0) as i32]]],
        ]);
        let out = merge_nearby(bars.collect(), 3.125, 3.125, 0.5, 0.5);
        assert_eq!(out.len(), 1, "hole {hole}");
        assert_eq!(out[0].len() - 1, holes, "hole {hole}");
    }
}

#[test]
fn a_lone_polygon_is_kept_as_it_is() {
    let p = sq(10.0, 10.0, 4.0);
    assert_eq!(merge_nearby(vec![p.clone()], 3.125, 3.125, 0.5, 0.5), vec![p]);
}

#[test]
fn with_no_buffer_overlapping_polygons_are_unioned_and_near_ones_are_not() {
    // Planetiler's mergeOverlappingPolygons: minDist and buffer 0.
    let out = merge_nearby(vec![sq(10.0, 10.0, 4.0), sq(12.0, 10.0, 4.0), sq(30.0, 10.0, 4.0), sq(34.5, 10.0, 4.0)], 1.0, 0.0, 0.0, 0.0);
    assert_eq!(out.len(), 3);
    let mut areas: Vec<f64> = out.iter().map(|p| area_px(&p[0])).collect();
    areas.sort_by(f64::total_cmp);
    assert_eq!(areas, [16.0, 16.0, 24.0]);
}
