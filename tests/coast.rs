use equaltiles_builder_rs::coast::land;
use equaltiles_builder_rs::geom::{Rect, signed_area};

const B: Rect = Rect { x0: 0.0, y0: 0.0, x1: 10.0, y1: 10.0 };

#[test]
fn no_coastline_is_all_land() {
    let l = land(vec![], &B);
    assert_eq!(l.len(), 1);
    assert!((signed_area(&l[0].0) - 100.0).abs() < 1e-9);
}

#[test]
fn island_drawn_counter_clockwise_is_land() {
    let island = vec![[2.0, 2.0], [4.0, 2.0], [4.0, 4.0], [2.0, 4.0], [2.0, 2.0]];
    let l = land(vec![island[..3].to_vec(), island[2..].to_vec()], &B);
    assert_eq!(l.len(), 1);
    assert!((signed_area(&l[0].0) - 4.0).abs() < 1e-9);
}

#[test]
fn open_coast_is_closed_along_the_edge_on_the_land_side() {
    // West to east across the middle: land on the left, the north half.
    let l = land(vec![vec![[0.0, 5.0], [5.0, 6.0], [10.0, 5.0]]], &B);
    assert_eq!(l.len(), 1);
    let a = signed_area(&l[0].0);
    // The 10 x 5 half less the bump of the coast (10 x 1 / 2).
    assert!((a - 45.0).abs() < 1e-9, "{a} {:?}", l[0].0);
}

#[test]
fn two_open_coasts_make_a_strait_with_land_both_sides() {
    // A strait running north-south. Land on the left: the west shore goes north, the east south.
    let west = vec![[4.0, 0.0], [4.0, 10.0]];
    let east = vec![[6.0, 10.0], [6.0, 0.0]];
    let l = land(vec![west, east], &B);
    let total: f64 = l.iter().map(|p| signed_area(&p.0)).sum();
    assert_eq!(l.len(), 2);
    assert!((total - 80.0).abs() < 1e-9, "{l:?}");
}

#[test]
fn lake_drawn_clockwise_inside_an_island_is_a_hole() {
    let island = vec![[1.0, 1.0], [9.0, 1.0], [9.0, 9.0], [1.0, 9.0], [1.0, 1.0]];
    let lagoon = vec![[3.0, 3.0], [3.0, 5.0], [5.0, 5.0], [5.0, 3.0], [3.0, 3.0]];
    let l = land(vec![island, lagoon], &B);
    assert_eq!(l.len(), 1);
    assert_eq!(l[0].1.len(), 1);
}

#[test]
fn coast_ending_inside_the_box_goes_out_to_the_edge_first() {
    // As in a regional extract: the coast stops short of the box. The land is the north part,
    // bounded by the coast, the lines out to the north edge, and that edge.
    let l = land(vec![vec![[2.0, 8.5], [5.0, 7.0], [8.0, 8.5]]], &B);
    assert_eq!(l.len(), 1);
    let a = signed_area(&l[0].0);
    // 6 x 1.5 between y 8.5 and 10, plus the dip of the coast (6 x 1.5 / 2).
    assert!((a - 13.5).abs() < 1e-9, "{a} {:?}", l[0].0);
}
