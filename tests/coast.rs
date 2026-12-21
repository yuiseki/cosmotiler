use cosmotiler::coast::{GAP, land, land_counted, water};
use cosmotiler::geom::{Rect, signed_area};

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

// Coasts that do not reach the edge of the box. A regional extract can hold coastline ways far
// from its own area (members of a relation it completes), broken into pieces where ways are
// missing. Closing every piece out to the nearest edge crossed land and other pieces, and gave
// rings over themselves: land along Hudson Bay lost, and rings over a tile twice at the corner of
// faces 2, 3 and 7, in an extract around Lake Superior.

/// Times each sample point of the box is covered by the land polygons (winding number summed).
fn covered(l: &[(Vec<[f64; 2]>, Vec<Vec<[f64; 2]>>)], b: &Rect, n: usize) -> Vec<i32> {
    let wind = |r: &[[f64; 2]], x: f64, y: f64| -> i32 {
        let mut w = 0;
        for s in r.windows(2) {
            let (a, c) = (s[0], s[1]);
            let side = (c[0] - a[0]) * (y - a[1]) - (x - a[0]) * (c[1] - a[1]);
            if a[1] <= y && c[1] > y && side > 0.0 {
                w += 1;
            } else if a[1] > y && c[1] <= y && side < 0.0 {
                w -= 1;
            }
        }
        w
    };
    let mut out = vec![];
    for i in 0..n {
        for j in 0..n {
            let x = b.x0 + (b.x1 - b.x0) * (i as f64 + 0.37) / n as f64;
            let y = b.y0 + (b.y1 - b.y0) * (j as f64 + 0.61) / n as f64;
            out.push(l.iter().map(|(o, hs)| wind(o, x, y) + hs.iter().map(|h| wind(h, x, y)).sum::<i32>()).sum());
        }
    }
    out
}

#[test]
fn a_small_gap_between_coast_ways_is_closed() {
    // An island whose coast is two ways with a gap of 1/1000 of the box between them, as where a
    // way is missing: the island, not the island run out to the edges.
    let a = vec![[2.0, 2.0], [4.0, 2.0], [4.0, 4.0]];
    let b = vec![[4.0, 4.01], [2.0, 4.0], [2.0, 2.01]];
    let (l, inside) = land_counted(vec![a, b], &B, GAP);
    assert_eq!(inside, 0);
    let total: f64 = l.iter().map(|p| signed_area(&p.0)).sum();
    assert!((total - 4.0).abs() < 0.05, "{total} {l:?}");
}

#[test]
fn coast_beyond_the_box_is_cut_at_its_edge() {
    // West to east across the box, out over its north edge and back on the way: the land is the
    // part of the box north of the coast.
    let coast = vec![[-5.0, 5.0], [3.0, 5.0], [3.0, 12.0], [6.0, 12.0], [6.0, 5.0], [15.0, 5.0]];
    let l = land(vec![coast], &B);
    let total: f64 = l.iter().map(|p| signed_area(&p.0)).sum();
    assert!((total - (50.0 - 15.0)).abs() < 1e-9, "{total} {l:?}");
    assert!(covered(&l, &B, 40).iter().all(|&w| w == 0 || w == 1));
}

#[test]
fn coast_pieces_far_inside_the_box_never_cover_a_point_twice() {
    // The pieces of Hudson Bay's coast in the Lake Superior extract (ends to 0.001 degree; straight
    // between them, bent at the middle), in the box of the extract's data.
    let b = Rect { x0: -95.9787, y0: 41.6089, x1: -52.3238, y1: 62.5825 };
    let ends = [
        ([-78.709, 52.017], [-88.987, 56.849]),
        ([-77.794, 55.262], [-78.697, 52.023]),
        ([-77.881, 60.760], [-77.879, 60.760]),
        ([-69.505, 61.068], [-77.881, 60.761]),
        ([-77.878, 60.761], [-77.573, 59.693]),
        ([-76.660, 56.165], [-77.790, 55.269]),
        ([-77.593, 59.662], [-77.149, 58.010]),
        ([-77.592, 59.693], [-77.593, 59.663]),
        ([-77.149, 58.009], [-76.655, 56.168]),
    ];
    let chains: Vec<Vec<[f64; 2]>> = ends
        .iter()
        .map(|&(s, e)| {
            // bend to the right of the way along it (into the water, land on the left)
            let m = [(s[0] + e[0]) / 2.0 + 0.1 * (e[1] - s[1]), (s[1] + e[1]) / 2.0 - 0.1 * (e[0] - s[0])];
            vec![s, m, e]
        })
        .collect();
    let (l, inside) = land_counted(chains, &b, GAP);
    // The pieces join into one coast, whose two ends are still inside the box (and counted).
    assert_eq!(inside, 2);
    let c = covered(&l, &b, 200);
    let bad = c.iter().filter(|&&w| w != 0 && w != 1).count();
    assert_eq!(bad, 0, "{bad} of {} points covered other than once or not at all", c.len());
}

// Water is what the coasts leave of the box: for Shortbread's ocean layer.

#[test]
fn no_coastline_has_no_water() {
    assert!(water(vec![], &B, GAP).is_empty());
}

#[test]
fn land_and_water_cover_the_box_once_between_them() {
    let island = vec![[2.0, 2.0], [4.0, 2.0], [4.0, 4.0], [2.0, 4.0], [2.0, 2.0]];
    let big = vec![[1.0, 1.0], [9.0, 1.0], [9.0, 9.0], [1.0, 9.0], [1.0, 1.0]];
    let lagoon = vec![[3.0, 3.0], [3.0, 5.0], [5.0, 5.0], [5.0, 3.0], [3.0, 3.0]];
    let cases: Vec<(&str, Vec<Vec<[f64; 2]>>)> = vec![
        ("island", vec![island]),
        ("open coast", vec![vec![[0.0, 5.0], [5.0, 6.0], [10.0, 5.0]]]),
        ("strait", vec![vec![[4.0, 0.0], [4.0, 10.0]], vec![[6.0, 10.0], [6.0, 0.0]]]),
        ("lagoon in an island", vec![big, lagoon]),
        ("coast ending inside", vec![vec![[2.0, 8.5], [5.0, 7.0], [8.0, 8.5]]]),
    ];
    for (name, chains) in cases {
        let l = land_counted(chains.clone(), &B, GAP).0;
        let w = water(chains, &B, GAP);
        let both: Vec<i32> = covered(&l, &B, 40).iter().zip(covered(&w, &B, 40)).map(|(a, b)| a + b).collect();
        assert!(both.iter().all(|&c| c == 1), "{name}: {:?}", both.iter().filter(|&&c| c != 1).count());
    }
}

#[test]
fn water_beside_an_open_coast_has_no_hole_along_the_box_edge() {
    // A hole along the edge draws a hairline there (as seen around Monaco at zoom 13).
    let w = water(vec![vec![[0.0, 5.0], [5.0, 6.0], [10.0, 5.0]]], &B, GAP);
    assert_eq!(w.len(), 1);
    assert!(w[0].1.is_empty(), "{w:?}");
    assert!((signed_area(&w[0].0) - 55.0).abs() < 1e-9);
}

#[test]
fn water_from_large_coastline_with_many_islands_is_exact_and_fast() {
    // Open coastline going east->west at y ~= 1.0 (land on the left = below, sea above)
    // with 4000 vertices, plus 1000 islands in the sea (y in [2..9]).
    let mut coast = Vec::with_capacity(4001);
    for i in 0..=4000 {
        let x = 10.0 * (1.0 - i as f64 / 4000.0);
        let y = 1.0 + 0.1 * (x * 5.0).sin();
        coast.push([x, y]);
    }
    let mut chains = vec![coast];
    for row in 0..25 {
        for col in 0..40 {
            let cx = 0.25 + col as f64 * 0.24;
            let cy = 2.0 + row as f64 * 0.28;
            let r = 0.04;
            chains.push(vec![
                [cx - r, cy - r],
                [cx + r, cy - r],
                [cx + r, cy + r],
                [cx - r, cy + r],
                [cx - r, cy - r],
            ]);
        }
    }
    let l = land(chains.clone(), &B);
    let w = water(chains, &B, GAP);
    assert_eq!(l.len(), 1001);
    assert_eq!(w.len(), 1);
    assert_eq!(w[0].1.len(), 1000);
    let both: Vec<i32> = covered(&l, &B, 40).iter().zip(covered(&w, &B, 40)).map(|(a, b)| a + b).collect();
    assert!(both.iter().all(|&c| c == 1), "uncovered or double-covered cells: {}", both.iter().filter(|&&c| c != 1).count());
}

#[test]
fn planet_water_lies_north_of_antarctica_and_around_a_continent() {
    // The planet: Antarctica's coast runs westward from the antimeridian to the antimeridian
    // (land on the left, the south), and a continent is a counter-clockwise ring.
    let w = Rect { x0: -180.0, y0: -90.0, x1: 180.0, y1: 90.0 };
    let antarctica = vec![[180.0, -70.0], [0.0, -68.0], [-180.0, -70.0]];
    let continent = vec![[0.0, 0.0], [40.0, 0.0], [40.0, 40.0], [0.0, 40.0], [0.0, 0.0]];
    let l = land(vec![antarctica.clone(), continent.clone()], &w);
    let la: f64 = l.iter().map(|p| signed_area(&p.0) + p.1.iter().map(|h| signed_area(h)).sum::<f64>()).sum();
    let wa_list = water(vec![antarctica, continent], &w, GAP);
    let wa: f64 = wa_list.iter().map(|p| signed_area(&p.0) + p.1.iter().map(|h| signed_area(h)).sum::<f64>()).sum();
    // Antarctica: 360 x ~20.67 (two triangles between -70 and -68 above the -90 edge); continent 1600.
    let ant = 360.0 * 20.0 + 360.0 * 2.0 / 2.0;
    assert!((la - (ant + 1600.0)).abs() < 1e-6, "land {la} {l:?}");
    assert!((wa - (360.0 * 180.0 - ant - 1600.0)).abs() < 1e-6, "water {wa} {wa_list:?}");
}

#[test]
fn planet_water_with_coasts_closed_along_the_antimeridian() {
    // As OpenStreetMap closes them: Antarctica down the -180 meridian, along -85 and up the 180
    // meridian; a continent running along the 180 meridian. Both are closed rings, land inside.
    let w = Rect { x0: -180.0, y0: -90.0, x1: 180.0, y1: 90.0 };
    let antarctica = vec![[180.0, -70.0], [0.0, -70.0], [-180.0, -70.0], [-180.0, -78.0], [-180.0, -85.0], [0.0, -85.0], [180.0, -85.0], [180.0, -78.0], [180.0, -70.0]];
    let continent = vec![[140.0, 60.0], [180.0, 60.0], [180.0, 65.0], [180.0, 70.0], [140.0, 70.0], [140.0, 60.0]];
    let area = |ps: &[(Vec<[f64; 2]>, Vec<Vec<[f64; 2]>>)]| -> f64 { ps.iter().map(|p| signed_area(&p.0) + p.1.iter().map(|h| signed_area(h)).sum::<f64>()).sum() };
    let chains = vec![antarctica, continent];
    let l = land(chains.clone(), &w);
    assert!((area(&l) - (360.0 * 15.0 + 400.0)).abs() < 1e-6, "land {} {l:?}", area(&l));
    let wa = water(chains, &w, GAP);
    assert!((area(&wa) - (360.0 * 180.0 - 360.0 * 15.0 - 400.0)).abs() < 1e-6, "water {} {wa:?}", area(&wa));
}

#[test]
fn a_large_ocean_is_split_along_web_mercator_tiles_without_losing_area() {
    use cosmotiler::coast::split_on_tiles;
    let w = Rect { x0: -180.0, y0: -90.0, x1: 180.0, y1: 90.0 };
    // The box less 400 small square islands.
    let mut holes = vec![];
    for i in 0..20 {
        for j in 0..20 {
            let (x, y) = (-170.0 + 17.0 * i as f64, -80.0 + 8.0 * j as f64);
            holes.push(vec![[x, y], [x, y + 1.0], [x + 1.0, y + 1.0], [x + 1.0, y], [x, y]]);
        }
    }
    let outer = vec![[w.x0, w.y0], [w.x1, w.y0], [w.x1, w.y1], [w.x0, w.y1], [w.x0, w.y0]];
    let area = |ps: &[(Vec<[f64; 2]>, Vec<Vec<[f64; 2]>>)]| -> f64 { ps.iter().map(|p| signed_area(&p.0) + p.1.iter().map(|h| signed_area(h)).sum::<f64>()).sum() };
    let whole = vec![(outer, holes)];
    let pieces = split_on_tiles(whole.clone(), &w, 100);
    assert!(pieces.len() > 1);
    assert!((area(&pieces) - area(&whole)).abs() < 1e-6, "{} {}", area(&pieces), area(&whole));
    let points = |p: &(Vec<[f64; 2]>, Vec<Vec<[f64; 2]>>)| p.0.len() + p.1.iter().map(|h| h.len()).sum::<usize>();
    // Each piece has at most 100 points or lies in one zoom 6 tile.
    for p in &pieces {
        let (mut x0, mut x1) = (f64::MAX, f64::MIN);
        for q in &p.0 {
            x0 = x0.min(q[0]);
            x1 = x1.max(q[0]);
        }
        assert!(points(p) <= 100 || x1 - x0 <= 360.0 / 64.0 + 1e-9, "{} points over {x0}..{x1}", points(p));
    }
    // A small polygon is left whole.
    let small = vec![(vec![[0.0, 0.0], [1.0, 0.0], [1.0, 1.0], [0.0, 1.0], [0.0, 0.0]], vec![])];
    assert_eq!(split_on_tiles(small.clone(), &w, 100), small);
}

#[test]
fn splitting_the_ocean_keeps_islands_far_smaller_than_the_tiles() {
    use cosmotiler::coast::split_on_tiles;
    let w = Rect { x0: -180.0, y0: -90.0, x1: 180.0, y1: 90.0 };
    // Islands of 0.001 degree, near the edges of the first tiles cut.
    let mut holes = vec![];
    for (x, y) in [(0.0005, 10.0), (-90.0005, -20.0), (45.0, 0.0004), (100.0, 30.0)] {
        let s = 0.001;
        holes.push(vec![[x, y], [x, y + s], [x + s, y + s], [x + s, y], [x, y]]);
    }
    let outer = vec![[w.x0, w.y0], [w.x1, w.y0], [w.x1, w.y1], [w.x0, w.y1], [w.x0, w.y0]];
    let area = |ps: &[(Vec<[f64; 2]>, Vec<Vec<[f64; 2]>>)]| -> f64 { ps.iter().map(|p| signed_area(&p.0) + p.1.iter().map(|h| signed_area(h)).sum::<f64>()).sum() };
    let whole = vec![(outer, holes)];
    let pieces = split_on_tiles(whole.clone(), &w, 10);
    assert!((area(&pieces) - area(&whole)).abs() < 1e-12, "{}", area(&pieces) - area(&whole));
}
