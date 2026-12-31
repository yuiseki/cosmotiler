//! Line merging against cases of Planetiler's `LoopLineMergerTest` (Apache-2.0). Coordinates are
//! in pixels there, in sixteenths of a pixel (the 4096 grid of a tile) here.

use cosmotiler::linemerge::{LineMerge, merge};

fn line(px: &[f64]) -> Vec<[i32; 2]> {
    px.chunks(2).map(|c| [(c[0] * 16.0).round() as i32, (c[1] * 16.0).round() as i32]).collect()
}

const OFF: LineMerge = LineMerge { min_length: -1.0, loop_min_length: -1.0, stub_min_length: -1.0, tolerance: -1.0, merge_strokes: false };

#[test]
fn touching_lines_join() {
    let out = merge(vec![line(&[10., 10., 20., 20.]), line(&[20., 20., 30., 30.])], &OFF);
    assert_eq!(out, [line(&[10., 10., 20., 20., 30., 30.])]);
}

#[test]
fn separate_lines_stay_apart() {
    let opts = LineMerge { stub_min_length: 0.0, ..OFF };
    let out = merge(vec![line(&[10., 10., 20., 20.]), line(&[30., 30., 40., 40.])], &opts);
    assert_eq!(out, [line(&[10., 10., 20., 20.]), line(&[30., 30., 40., 40.])]);
}

#[test]
fn a_line_given_twice_counts_once() {
    let out = merge(vec![line(&[10., 10., 20., 20.]), line(&[20., 20., 30., 30.]), line(&[20., 20., 30., 30.])], &OFF);
    assert_eq!(out, [line(&[10., 10., 20., 20., 30., 30.])]);
}

#[test]
fn lines_are_split_where_they_share_points_before_joining() {
    let out = merge(vec![line(&[10., 10., 20., 20., 30., 30.]), line(&[20., 20., 30., 30., 40., 40.])], &OFF);
    assert_eq!(out, [line(&[10., 10., 20., 20., 30., 30., 40., 40.])]);
}

#[test]
fn stubs_are_removed_shortest_first() {
    let opts = LineMerge { stub_min_length: 4.0, ..OFF };
    let out = merge(
        vec![line(&[0., 0., 5., 0.]), line(&[5., 0., 6., 0.]), line(&[6., 0., 8., 0.]), line(&[5., 0., 5., 1.]), line(&[6., 0., 6., 1.])],
        &opts,
    );
    assert_eq!(out, [line(&[0., 0., 5., 0., 6., 0., 8., 0.])]);
}

#[test]
fn lines_join_against_their_direction() {
    let out = merge(vec![line(&[10., 10., 20., 20.]), line(&[30., 30., 20., 20.])], &OFF);
    assert_eq!(out.len(), 1);
    assert_eq!(out[0].len(), 3);
}

#[test]
fn short_lines_are_dropped_and_lines_simplified() {
    let opts = LineMerge { min_length: 0.5, loop_min_length: 0.5, stub_min_length: 0.5, tolerance: 0.1, merge_strokes: true };
    let out = merge(vec![line(&[0., 0., 0.25, 0.]), line(&[10., 10., 15., 10.01, 20., 10.])], &opts);
    assert_eq!(out, [line(&[10., 10., 20., 10.])]);
}

#[test]
fn strokes_go_straight_through_a_junction() {
    let opts = LineMerge { merge_strokes: true, ..OFF };
    // A cross: the straight pairs join, two lines out of four.
    let out = merge(vec![line(&[0., 10., 10., 10.]), line(&[10., 10., 20., 10.]), line(&[10., 0., 10., 10.]), line(&[10., 10., 10., 20.])], &opts);
    assert_eq!(out.len(), 2);
    for l in &out {
        assert!(l.iter().all(|p| p[0] == l[0][0]) || l.iter().all(|p| p[1] == l[0][1]), "{l:?}");
    }
}

#[test]
fn small_loops_keep_only_their_shortest_side() {
    let opts = LineMerge { loop_min_length: 100.0, ..OFF };
    // From (10,10) to (20,10) straight, and round by (15,15): the long side goes.
    let out = merge(vec![line(&[0., 10., 10., 10.]), line(&[10., 10., 20., 10.]), line(&[10., 10., 15., 15., 20., 10.]), line(&[20., 10., 30., 10.])], &opts);
    assert_eq!(out, [line(&[0., 10., 10., 10., 20., 10., 30., 10.])]);
}

proptest::proptest! {
    /// Joining alone, straight through junctions or not, neither loses a stretch nor makes one up,
    /// however lines cross, repeat and close.
    #[test]
    fn joining_keeps_every_stretch(
        lines in proptest::collection::vec(proptest::collection::vec((0i32..5, 0i32..5), 1..9), 1..12),
        merge_strokes in proptest::bool::ANY,
    ) {
        let lines: Vec<Vec<[i32; 2]>> = lines.into_iter().map(|l| l.into_iter().map(|(x, y)| [x * 16, y * 16]).collect()).collect();
        let stretches = |ls: &[Vec<[i32; 2]>]| -> std::collections::BTreeSet<[[i32; 2]; 2]> {
            ls.iter().flat_map(|l| l.windows(2)).filter(|w| w[0] != w[1]).map(|w| [w[0].min(w[1]), w[0].max(w[1])]).collect()
        };
        let out = merge(lines.clone(), &LineMerge { merge_strokes, ..OFF });
        proptest::prop_assert_eq!(stretches(&out), stretches(&lines));
        proptest::prop_assert!(out.iter().all(|l| l.len() >= 2));
    }
}
