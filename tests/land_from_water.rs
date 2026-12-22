// The land as what the water polygons leave of the extract's box. With `--water-polygons` the sea
// is the planet's; the land made from an extract's coastlines stops where the extract's data
// stops, so land beyond it but within the box of its header would be missing (Korea in an extract
// of Japan), while the Protomaps basemap, which reads land polygons of the planet, draws it.

use cosmotiler::coast::land_from_water;
use cosmotiler::geom::{Polygon, Pt, Rect, signed_area};

fn sq(x0: f64, y0: f64, x1: f64, y1: f64) -> Vec<Pt> {
    vec![[x0, y0], [x1, y0], [x1, y1], [x0, y1], [x0, y0]]
}

fn hole(x0: f64, y0: f64, x1: f64, y1: f64) -> Vec<Pt> {
    let mut r = sq(x0, y0, x1, y1);
    r.reverse();
    r
}

/// The area of polygons in square degrees: holes turn the other way and take theirs off.
fn area(ps: &[Polygon]) -> f64 {
    ps.iter().map(|(o, hs)| signed_area(o) + hs.iter().map(|h| signed_area(h)).sum::<f64>()).sum()
}

const B: Rect = Rect { x0: 10.0, y0: 50.0, x1: 12.0, y1: 51.0 };

fn close(a: f64, b: f64) {
    assert!((a - b).abs() < 1e-9, "{a} is not {b}");
}

#[test]
fn without_water_the_whole_box_is_land() {
    let land = land_from_water(&[], &B);
    close(area(&land), 2.0);
}

#[test]
fn a_lake_of_the_sea_inside_the_box_is_a_hole_in_the_land() {
    let water = vec![(sq(10.5, 50.25, 11.0, 50.75), vec![])];
    let land = land_from_water(&water, &B);
    close(area(&land), 2.0 - 0.25);
    for (o, hs) in &land {
        assert!(signed_area(o) > 0.0, "outer rings turn counter-clockwise");
        assert!(hs.iter().all(|h| signed_area(h) < 0.0), "holes turn clockwise");
        assert_eq!(o.first(), o.last(), "rings are closed");
    }
    assert_eq!(land.iter().map(|(_, hs)| hs.len()).sum::<usize>(), 1);
}

#[test]
fn an_island_in_the_sea_is_land() {
    // The sea over the whole box and beyond it, with an island as its hole.
    let water = vec![(sq(9.0, 49.0, 13.0, 52.0), vec![hole(10.5, 50.25, 10.75, 50.5)])];
    let land = land_from_water(&water, &B);
    close(area(&land), 0.0625);
    assert_eq!(land.len(), 1);
    assert!(land[0].1.is_empty());
}

#[test]
fn sea_over_the_whole_box_leaves_no_land() {
    let water = vec![(sq(9.0, 49.0, 13.0, 52.0), vec![])];
    assert!(land_from_water(&water, &B).is_empty());
}

#[test]
fn a_coast_through_the_box_leaves_the_land_on_its_side() {
    // The sea east of 11.25, in two polygons that meet along 50.5 as split water polygons do.
    let water = vec![(sq(11.25, 49.0, 13.0, 50.5), vec![]), (sq(11.25, 50.5, 13.0, 52.0), vec![])];
    let land = land_from_water(&water, &B);
    close(area(&land), 1.25);
    for (o, _) in &land {
        assert!(o.iter().all(|p| p[0] <= 11.25 + 1e-12 && p[0] >= 10.0 && p[1] >= 50.0 && p[1] <= 51.0));
    }
}

#[test]
fn land_across_zoom_6_tiles_is_cut_along_their_edges() {
    // Longitude 11.25 is an edge of zoom 6 tiles (360/64 = 5.625): no piece lies on both sides,
    // so that no tile from zoom 6 on has a seam inside it.
    let land = land_from_water(&[], &B);
    assert!(land.len() >= 2);
    for (o, _) in &land {
        let (x0, x1) = o.iter().fold((f64::MAX, f64::MIN), |(a, b), p| (a.min(p[0]), b.max(p[0])));
        assert!(x1 <= 11.25 + 1e-12 || x0 >= 11.25 - 1e-12, "{x0}..{x1}");
    }
}

#[test]
fn beyond_web_mercator_the_south_is_land_and_the_north_is_not() {
    // Water polygons end at 85.0511 degrees: south of it lies Antarctica, north of it the Arctic
    // Ocean, which no polygon covers.
    let south = Rect { x0: 0.0, y0: -90.0, x1: 1.0, y1: -85.5 };
    close(area(&land_from_water(&[], &south)), 4.5);
    let north = Rect { x0: 0.0, y0: 85.5, x1: 1.0, y1: 90.0 };
    assert!(land_from_water(&[], &north).is_empty());
}
