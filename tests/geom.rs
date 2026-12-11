use equaltiles_builder_rs::geom::*;

const R: Rect = Rect { x0: 0.0, y0: 0.0, x1: 10.0, y1: 10.0 };

#[test]
fn ring_inside_is_unchanged_and_ring_across_is_cut_at_the_edge() {
    let inside = vec![[1.0, 1.0], [2.0, 1.0], [2.0, 2.0], [1.0, 1.0]];
    assert_eq!(clip_ring(&inside, &R), inside);
    let across = vec![[5.0, 5.0], [15.0, 5.0], [15.0, 8.0], [5.0, 8.0], [5.0, 5.0]];
    let c = clip_ring(&across, &R);
    assert_eq!(c.first(), c.last());
    assert!(c.iter().all(|p| p[0] <= 10.0));
    assert!((signed_area(&c) - 15.0).abs() < 1e-9);
}

#[test]
fn ring_outside_is_gone() {
    let out = vec![[11.0, 1.0], [12.0, 1.0], [12.0, 2.0], [11.0, 1.0]];
    assert!(clip_ring(&out, &R).is_empty());
}

#[test]
fn line_leaving_and_coming_back_gives_two_pieces_ending_on_the_edge() {
    let l = vec![[5.0, 5.0], [15.0, 5.0], [15.0, 7.0], [5.0, 7.0]];
    let pieces = clip_line(&l, &R);
    assert_eq!(pieces, vec![vec![[5.0, 5.0], [10.0, 5.0]], vec![[10.0, 7.0], [5.0, 7.0]]]);
}

#[test]
fn line_through_without_a_vertex_inside() {
    let pieces = clip_line(&[[-5.0, 5.0], [15.0, 5.0]], &R);
    assert_eq!(pieces, vec![vec![[0.0, 5.0], [10.0, 5.0]]]);
}

#[test]
fn simplify_drops_points_closer_than_the_tolerance() {
    let l = vec![[0.0, 0.0], [1.0, 0.05], [2.0, -0.05], [3.0, 0.0], [3.0, 3.0]];
    assert_eq!(simplify(&l, 0.1), vec![[0.0, 0.0], [3.0, 0.0], [3.0, 3.0]]);
    assert_eq!(simplify(&l, 0.01).len(), 5);
}

#[test]
fn area_sign_is_counter_clockwise_positive() {
    let ccw = vec![[0.0, 0.0], [1.0, 0.0], [1.0, 1.0], [0.0, 1.0], [0.0, 0.0]];
    assert!(signed_area(&ccw) > 0.0);
}
