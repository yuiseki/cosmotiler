use cosmotiler::geom::*;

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

// Label points of polygons, for Shortbread's polygon_centroid, polygon_point_on_surface and
// polygon_centroid_if_convex.

fn sq(x0: f64, y0: f64, x1: f64, y1: f64) -> Vec<[f64; 2]> {
    vec![[x0, y0], [x1, y0], [x1, y1], [x0, y1], [x0, y0]]
}

#[test]
fn centroid_of_a_square_with_a_hole_is_weighted_by_area() {
    assert_eq!(centroid(&[(sq(0.0, 0.0, 2.0, 2.0), vec![])]), [1.0, 1.0]);
    // Two squares, one three times the other's area... by side: 1x1 at x 0..1 and 3x1 at x 2..5.
    let c = centroid(&[(sq(0.0, 0.0, 1.0, 1.0), vec![]), (sq(2.0, 0.0, 5.0, 1.0), vec![])]);
    assert!((c[0] - (0.5 * 1.0 + 3.5 * 3.0) / 4.0).abs() < 1e-12, "{c:?}");
    // A hole in the east half moves it west.
    let holed = (sq(0.0, 0.0, 4.0, 4.0), vec![sq(2.0, 1.0, 3.0, 3.0).into_iter().rev().collect()]);
    assert!(centroid(&[holed])[0] < 2.0);
}

#[test]
fn point_on_surface_is_inside_a_c_shape_whose_centroid_is_not() {
    // A C open to the east: its centroid falls in the opening.
    let c_shape = vec![[0.0, 0.0], [6.0, 0.0], [6.0, 1.0], [1.0, 1.0], [1.0, 5.0], [6.0, 5.0], [6.0, 6.0], [0.0, 6.0], [0.0, 0.0]];
    let poly = [(c_shape.clone(), vec![])];
    assert!(!contains(&c_shape, centroid(&poly)));
    assert!(contains(&c_shape, point_on_surface(&poly)));
    // centroid_if_convex: not convex, so on the surface.
    assert!(contains(&c_shape, centroid_if_convex(&poly)));
}

#[test]
fn point_on_surface_avoids_a_hole_and_picks_the_largest_part() {
    let holed = (sq(0.0, 0.0, 4.0, 4.0), vec![sq(1.0, 1.0, 3.0, 3.0).into_iter().rev().collect::<Vec<_>>()]);
    let p = point_on_surface(&[holed.clone()]);
    assert!(contains(&holed.0, p) && !contains(&holed.1[0], p), "{p:?}");
    let p = point_on_surface(&[(sq(0.0, 0.0, 1.0, 1.0), vec![]), (sq(5.0, 5.0, 9.0, 9.0), vec![])]);
    assert!(p[0] > 5.0 && p[1] > 5.0, "{p:?}");
}

#[test]
fn centroid_if_convex_is_the_centroid_of_a_convex_polygon() {
    let tri = vec![[0.0, 0.0], [3.0, 0.0], [0.0, 3.0], [0.0, 0.0]];
    assert_eq!(centroid_if_convex(&[(tri.clone(), vec![])]), centroid(&[(tri, vec![])]));
}

#[test]
fn point_on_surface_terminates_on_degenerate_flat_and_thin_polygons() {
    // Regression: flat horizontal polygon at non-zero latitude previously looped forever because
    // y + 1e-21 == y in f64.
    let flat = vec![[139.7, 35.68], [139.8, 35.68], [139.75, 35.68], [139.7, 35.68]];
    let p = point_on_surface(&[(flat.clone(), vec![])]);
    assert_eq!(p, flat[0]);

    // Ultra-thin polygon with midpoint landing on a vertex at high magnitude y.
    let thin = vec![[139.7, 35.68], [139.8, 35.68 + 1e-10], [139.75, 35.68 + 2e-10], [139.7, 35.68]];
    let p2 = point_on_surface(&[(thin, vec![])]);
    assert!(p2[0].is_finite() && p2[1].is_finite());
}

#[test]
fn a_ring_simplified_away_is_still_a_triangle() {
    // A square a tenth of the tolerance wide: a line by Douglas-Peucker alone.
    let ring = [[0.0, 0.0], [0.1, 0.0], [0.1, 0.1], [0.05, 0.1], [0.0, 0.1], [0.0, 0.0]];
    assert_eq!(simplify(&ring, 1.0).len(), 2);
    assert_eq!(simplify_ring_scaled(&ring, 1.0, 1.0), vec![[0.0, 0.0], [0.1, 0.0], [0.1, 0.1], [0.0, 0.0]]);
    // One larger than the tolerance is simplified as any line, small or of many points.
    for n in [12usize, 200] {
        let side = |a: [f64; 2], b: [f64; 2]| (0..n).map(move |i| i as f64 / n as f64).map(move |t| [a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t]);
        let (a, b, c, d) = ([0.0, 0.0], [4.0, 0.0], [4.0, 4.0], [0.0, 4.0]);
        let mut ring: Vec<[f64; 2]> = side(a, b).chain(side(b, c)).chain(side(c, d)).chain(side(d, a)).collect();
        ring.push(a);
        assert_eq!(simplify_ring_scaled(&ring, 2.0, 0.1), vec![[0.0, 0.0], [8.0, 0.0], [8.0, 8.0], [0.0, 8.0], [0.0, 0.0]], "{n}");
    }
}
