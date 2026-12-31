//! Polygons that cross or touch themselves, repaired on a tile's grid.

use cosmotiler::vector::validity::{is_plain, repaired};

type Q = [i32; 2];

fn ring(p: &[Q]) -> Vec<Q> {
    p.iter().chain(&p[..1]).copied().collect()
}

fn area(polys: &[Vec<Vec<Q>>]) -> i64 {
    polys.iter().flatten().flat_map(|r| r.windows(2)).map(|w| w[0][0] as i64 * w[1][1] as i64 - w[1][0] as i64 * w[0][1] as i64).sum::<i64>() / 2
}

/// Every pair of edges compared, in exact numbers: rings that touch nothing, but for holes that
/// touch in a point.
fn valid(poly: &[Vec<Q>]) -> bool {
    let side = |a: Q, b: Q, p: Q| ((b[0] - a[0]) as i64 * (p[1] - a[1]) as i64 - (b[1] - a[1]) as i64 * (p[0] - a[0]) as i64).signum();
    let on = |a: Q, b: Q, p: Q| side(a, b, p) == 0 && p[0] >= a[0].min(b[0]) && p[0] <= a[0].max(b[0]) && p[1] >= a[1].min(b[1]) && p[1] <= a[1].max(b[1]);
    let edges: Vec<(usize, usize, Q, Q)> = poly.iter().enumerate().flat_map(|(k, r)| r.windows(2).enumerate().map(move |(i, w)| (k, i, w[0], w[1]))).collect();
    for (at, &(k, i, a, b)) in edges.iter().enumerate() {
        for &(l, j, c, d) in &edges[at + 1..] {
            if side(a, b, c) * side(a, b, d) < 0 && side(c, d, a) * side(c, d, b) < 0 {
                return false;
            }
            let touch: std::collections::BTreeSet<Q> = [(a, b, c), (a, b, d), (c, d, a), (c, d, b)].into_iter().filter(|&(s, t, p)| on(s, t, p)).map(|t| t.2).collect();
            let follow = k == l && (j == i + 1 || (i == 0 && j == poly[k].len() - 2));
            if touch.len() > 1 || (k == l && !follow && !touch.is_empty()) {
                return false;
            }
        }
    }
    poly.iter().all(|r| r.len() >= 4 && r.first() == r.last())
}

#[test]
fn a_ring_that_does_not_meet_itself_is_plain() {
    let square = ring(&[[0, 0], [10, 0], [10, 10], [0, 10]]);
    assert!(is_plain(std::slice::from_ref(&square)));
    assert!(is_plain(&[square.clone(), ring(&[[2, 2], [2, 4], [4, 4], [4, 2]])]));
    // A point in the middle of a side.
    assert!(is_plain(&[ring(&[[0, 0], [5, 0], [10, 0], [10, 10], [0, 10]])]));
}

#[test]
fn the_smaller_loop_of_an_eight_goes() {
    // Round to the left up to y = 6, then to the right.
    let eight = vec![ring(&[[0, 0], [12, 0], [4, 8], [8, 8]])];
    assert!(!is_plain(&eight));
    let got = repaired(&eight);
    assert_eq!(got.len(), 1, "{got:?}");
    assert!(valid(&got[0]) && got[0][0].iter().all(|p| p[1] <= 6), "{got:?}");
    assert_eq!(area(&got), 36);
}

#[test]
fn spikes_go_and_rings_that_touch_themselves_part() {
    let spike = vec![ring(&[[0, 0], [10, 0], [10, 5], [20, 5], [10, 5], [10, 10], [0, 10]])];
    assert!(!is_plain(&spike));
    assert_eq!((repaired(&spike).len(), area(&repaired(&spike))), (1, 100));
    // Two squares joined in a corner, gone round in one ring.
    let corner = vec![ring(&[[0, 0], [5, 0], [5, 5], [10, 5], [10, 10], [5, 10], [5, 5], [0, 5]])];
    assert!(!is_plain(&corner));
    let got = repaired(&corner);
    assert_eq!((got.len(), area(&got)), (2, 50));
    // A line there and back is no area.
    assert!(repaired(&[ring(&[[0, 0], [5, 5], [9, 9]])]).is_empty());
}

#[test]
fn a_hole_across_the_outline_is_cut_out_of_it() {
    let poly = vec![ring(&[[0, 0], [10, 0], [10, 10], [0, 10]]), ring(&[[8, 4], [8, 6], [12, 6], [12, 4]])];
    assert!(!is_plain(&poly));
    let got = repaired(&poly);
    assert_eq!((got.len(), got[0].len(), area(&got)), (1, 1, 96));
    // One that touches the outline in a point stays a hole.
    let poly = vec![ring(&[[0, 0], [10, 0], [10, 10], [0, 10]]), ring(&[[10, 5], [8, 4], [8, 6]])];
    let got = repaired(&poly);
    assert_eq!((got.len(), got[0].len(), area(&got)), (1, 2, 98));
}

#[test]
fn whatever_the_ring_the_repaired_polygons_are_valid() {
    let mut seed = 20261229u64;
    let mut random = move |n: i32| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        (seed % n as u64) as i32
    };
    let (mut plain, mut crossed) = (0, 0);
    for round in 0..4000 {
        // Rings that wander about a circle, more or less; coarse grids make them touch.
        let (n, r, noise) = (4 + random(60), 4 + random(200), random(40));
        let mut blob = |cx: i32, r: i32| {
            let pts: Vec<Q> = (0..n)
                .map(|i| {
                    let a = f64::from(i) / f64::from(n) * std::f64::consts::TAU;
                    [cx + (f64::from(r) * a.cos()) as i32 + random(noise + 1), (f64::from(r) * a.sin()) as i32 + random(noise + 1)]
                })
                .collect();
            let mut pts = pts;
            pts.dedup();
            ring(&pts)
        };
        let mut poly = vec![blob(0, r)];
        if round % 3 == 0 {
            poly.push(blob(r / 3, r / 3 + 1));
        }
        if poly.iter().any(|r| r.len() < 4 || r[r.len() - 2] == r[0]) {
            continue;
        }
        if is_plain(&poly) {
            plain += 1;
            assert!(valid(&poly), "{poly:?}");
        } else {
            crossed += 1;
            for p in repaired(&poly) {
                assert!(valid(&p), "{poly:?}\n{p:?}");
            }
        }
    }
    assert!(plain > 200 && crossed > 1000, "{plain} {crossed}");
}

/// Every ring of four points of a small grid: the short way for four corners says what two sides
/// that meet say.
#[test]
fn four_corners_are_plain_when_no_two_sides_meet() {
    let at = |k: i32| [k % 4, k / 4];
    let side = |a: [i32; 2], b: [i32; 2], p: [i32; 2]| ((b[0] - a[0]) * (p[1] - a[1]) - (b[1] - a[1]) * (p[0] - a[0])).signum();
    let on = |a: [i32; 2], b: [i32; 2], p: [i32; 2]| side(a, b, p) == 0 && (0..2).all(|v| p[v] >= a[v].min(b[v]) && p[v] <= a[v].max(b[v]));
    let meet = |a, b, c, d| (side(a, b, c) * side(a, b, d) < 0 && side(c, d, a) * side(c, d, b) < 0) || on(a, b, c) || on(a, b, d) || on(c, d, a) || on(c, d, b);
    let mut plain = 0;
    for k in 0..16i32.pow(4) {
        let p = [at(k % 16), at(k / 16 % 16), at(k / 256 % 16), at(k / 4096)];
        if (0..4).any(|i| p[i] == p[(i + 1) % 4]) {
            continue;
        }
        // Sides that follow each other may not turn back; the others may not meet.
        let back = (0..4).any(|i| on(p[i], p[(i + 1) % 4], p[(i + 2) % 4]) || on(p[(i + 1) % 4], p[(i + 2) % 4], p[i]));
        let want = !back && !meet(p[0], p[1], p[2], p[3]) && !meet(p[1], p[2], p[3], p[0]);
        assert_eq!(is_plain(&[vec![p[0], p[1], p[2], p[3], p[0]]]), want, "{p:?}");
        plain += want as u32;
    }
    assert!(plain > 10_000, "{plain}");
}
