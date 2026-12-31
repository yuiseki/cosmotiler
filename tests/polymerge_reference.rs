//! `merge_nearby` against the plain way to do the same: every pair of polygons measured, each
//! group grown, united and shrunk at once in floating point by i_overlay alone. The shortcuts of
//! `merge_nearby` (integer offsets, spatial grid, hierarchical union, threads) may move a border by
//! rounding, and nothing else: no polygon, gap or hole may come or go.

use cosmotiler::polymerge::{Poly, merge_nearby};
use i_overlay::core::fill_rule::FillRule;
use i_overlay::core::overlay_rule::OverlayRule;
use i_overlay::float::simplify::SimplifyShape;
use i_overlay::float::single::SingleFloatOverlay;
use i_overlay::mesh::float::outline::offset::OutlineOffset;
use i_overlay::mesh::float::style::{LineJoin, OutlineStyle};

type P = [f64; 2];
type Shape = Vec<Vec<P>>;

const DIST: f64 = 0.5;
const BUFFER: f64 = 0.5;

struct Rng(u64);

impl Rng {
    /// From 0 to 1.
    fn next(&mut self) -> f64 {
        self.0 = self.0.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        (self.0 >> 33) as f64 / (1u64 << 31) as f64
    }
}

fn ring(pts: &[P]) -> Vec<[i32; 2]> {
    let mut r: Vec<[i32; 2]> = pts.iter().map(|p| [(p[0] * 16.0).round() as i32, (p[1] * 16.0).round() as i32]).collect();
    r.dedup();
    if r.first() != r.last() {
        r.push(r[0]);
    }
    r
}

/// Blocks of houses at the size of zoom 13, some of them turned, L-shaped or around a courtyard;
/// the gaps in a block are under the distance, the streets over it.
fn town(seed: u64, blocks: usize, side: usize) -> Vec<Poly> {
    let mut rng = Rng(seed);
    let mut out = vec![];
    for b in 0..blocks {
        let (bx, by) = ((b % 6) as f64 * 40.0 + 5.0, (b / 6) as f64 * 40.0 + 5.0);
        let (s, c) = if b % 3 == 0 { (0.0, 1.0) } else { (rng.next() * 1.5).sin_cos() };
        let at = |x: f64, y: f64| [bx + x * c - y * s, by + x * s + y * c];
        for j in 0..side {
            for i in 0..side {
                if rng.next() < 0.15 {
                    continue;
                }
                let (x, y) = (i as f64 * 1.7, j as f64 * 1.7);
                let (w, h) = (1.0 + rng.next() * 0.55, 1.0 + rng.next() * 0.55);
                let outer = if rng.next() < 0.3 {
                    vec![at(x, y), at(x + w, y), at(x + w, y + h * 0.5), at(x + w * 0.5, y + h * 0.5), at(x + w * 0.5, y + h), at(x, y + h)]
                } else {
                    vec![at(x, y), at(x + w, y), at(x + w, y + h), at(x, y + h)]
                };
                out.push(vec![ring(&outer)]);
            }
        }
        // A block around a courtyard, beside the houses.
        let o = side as f64 * 1.7 + 0.2;
        let hole = [at(o + 3.0, 3.0), at(o + 3.0, 9.0), at(o + 9.0, 9.0), at(o + 9.0, 3.0)];
        out.push(vec![ring(&[at(o, 0.0), at(o + 12.0, 0.0), at(o + 12.0, 12.0), at(o, 12.0)]), ring(&hole)]);
    }
    out
}

/// Woods at a low zoom: ragged outlines, cut by inlets about as wide as what is closed, that
/// touch themselves once they are on the grid.
fn woods(seed: u64, n: usize, radius: [f64; 2], points: [f64; 2]) -> Vec<Poly> {
    let mut rng = Rng(seed);
    (0..n)
        .map(|_| {
            let (cx, cy, r) = (rng.next() * 120.0, rng.next() * 120.0, radius[0] + rng.next() * (radius[1] - radius[0]));
            let m = (points[0] + rng.next() * (points[1] - points[0])) as usize;
            let blob = |rng: &mut Rng, r: f64, m: usize, sign: f64| {
                let pts: Vec<P> = (0..m)
                    .map(|i| {
                        let t = sign * std::f64::consts::TAU * i as f64 / m as f64;
                        let d = r * if rng.next() < 0.2 { 0.35 + rng.next() * 0.3 } else { 0.85 + rng.next() * 0.3 };
                        [cx + d * t.cos(), cy + d * t.sin()]
                    })
                    .collect();
                ring(&pts)
            };
            let mut p = vec![blob(&mut rng, r, m, 1.0)];
            if r > 7.0 {
                p.push(blob(&mut rng, r * 0.25, 9, -1.0));
            }
            p
        })
        .collect()
}

fn shape(p: &Poly) -> Shape {
    p.iter().map(|r| r[..r.len() - 1].iter().map(|c| [f64::from(c[0]) / 16.0, f64::from(c[1]) / 16.0]).collect()).collect()
}

fn dist2(p: P, a: P, b: P) -> f64 {
    let (dx, dy) = (b[0] - a[0], b[1] - a[1]);
    let l = dx * dx + dy * dy;
    let t = if l == 0.0 { 0.0 } else { (((p[0] - a[0]) * dx + (p[1] - a[1]) * dy) / l).clamp(0.0, 1.0) };
    (a[0] + t * dx - p[0]).powi(2) + (a[1] + t * dy - p[1]).powi(2)
}

fn edges(s: &Shape) -> Vec<(P, P)> {
    s.iter().flat_map(|r| (0..r.len()).map(|i| (r[i], r[(i + 1) % r.len()]))).collect()
}

fn inside(s: &Shape, p: P) -> bool {
    edges(s).iter().filter(|(a, b)| (a[1] > p[1]) != (b[1] > p[1]) && p[0] < (b[0] - a[0]) * (p[1] - a[1]) / (b[1] - a[1]) + a[0]).count() % 2 == 1
}

fn near(a: &Shape, b: &Shape) -> bool {
    let side = |a: P, b: P, c: P| (b[0] - a[0]) * (c[1] - a[1]) - (b[1] - a[1]) * (c[0] - a[0]);
    inside(a, b[0][0])
        || inside(b, a[0][0])
        || edges(a).iter().any(|&(p, q)| {
            edges(b).iter().any(|&(r, s)| {
                let cross = (side(r, s, p) > 0.0) != (side(r, s, q) > 0.0) && (side(p, q, r) > 0.0) != (side(p, q, s) > 0.0);
                cross || [dist2(p, r, s), dist2(q, r, s), dist2(r, p, q), dist2(s, p, q)].into_iter().any(|d| d <= DIST * DIST)
            })
        })
}

/// The groups of polygons near each other, each closed; and how many groups there are.
fn reference(polys: &[Poly]) -> (Vec<Shape>, usize) {
    let shapes: Vec<Shape> = polys.iter().map(shape).collect();
    let boxes: Vec<[f64; 4]> = shapes
        .iter()
        .map(|s| s[0].iter().fold([f64::MAX, f64::MAX, f64::MIN, f64::MIN], |b, p| [b[0].min(p[0]), b[1].min(p[1]), b[2].max(p[0]), b[3].max(p[1])]))
        .collect();
    let mut group: Vec<usize> = (0..shapes.len()).collect();
    for i in 0..shapes.len() {
        for j in 0..i {
            let (a, b) = (boxes[i], boxes[j]);
            let apart = a[0] - DIST > b[2] || b[0] - DIST > a[2] || a[1] - DIST > b[3] || b[1] - DIST > a[3];
            if group[i] != group[j] && !apart && near(&shapes[i], &shapes[j]) {
                let (from, to) = (group[i], group[j]);
                group.iter_mut().filter(|g| **g == from).for_each(|g| *g = to);
            }
        }
    }
    let mut names = group.clone();
    names.sort_unstable();
    names.dedup();
    let style = |o: f64| OutlineStyle::new(o).line_join(LineJoin::Miter(2.0 * (1.0f64 / 5.0).asin()));
    let mut out = vec![];
    for g in &names {
        let members: Vec<&Shape> = shapes.iter().zip(&group).filter(|(_, of)| *of == g).map(|(s, _)| s).collect();
        if let [one] = members.as_slice() {
            out.push((*one).clone());
            continue;
        }
        // Each on its own first: a ring that crosses itself is then simple.
        let grown: Vec<Shape> = members.iter().flat_map(|s| (*s).simplify_shape(FillRule::NonZero).outline(&style(BUFFER))).collect();
        let union = grown.simplify_shape(FillRule::NonZero);
        out.extend(union.outline(&style(-BUFFER)));
    }
    (out, names.len())
}

fn area(s: &Shape) -> f64 {
    edges(s).iter().map(|(a, b)| a[0] * b[1] - b[0] * a[1]).sum::<f64>().abs() / 2.0
}

/// The pieces of one that the other has not, thicker than `thick` pixels: their area. A border
/// moved by rounding is a sliver.
fn differ(a: &[Shape], b: &[Shape], thick: f64) -> f64 {
    let (a, b) = (a.to_vec(), b.to_vec());
    a.overlay(&b, OverlayRule::Xor, FillRule::NonZero)
        .iter()
        .filter(|s| {
            let outline: f64 = edges(s).iter().map(|(p, q)| (p[0] - q[0]).hypot(p[1] - q[1])).sum();
            2.0 * area(s) > thick * outline
        })
        .map(area)
        .sum()
}

fn check(name: &str, polys: Vec<Poly>, allowed: f64) {
    let (want, groups) = reference(&polys);
    let got = merge_nearby(polys.clone(), 0.0, 0.0, DIST, BUFFER);
    let shapes: Vec<Shape> = got.iter().map(shape).collect();
    let total: f64 = want.iter().map(area).sum();
    let off = differ(&want, &shapes, 0.15);
    assert!(off <= allowed * total, "{name}: {off:.2} of {total:.1} square pixels are not as they should be ({} polygons, {groups} groups)", polys.len());

    // The order they come in does not matter.
    let mut turned = polys.clone();
    turned.reverse();
    let k = turned.len() / 3;
    turned.rotate_left(k);
    let other: Vec<Shape> = merge_nearby(turned, 0.0, 0.0, DIST, BUFFER).iter().map(shape).collect();
    let off = differ(&shapes, &other, 0.15);
    assert!(off <= allowed * total, "{name}, in another order: {off:.2} of {total:.1} square pixels differ");

    // Nor does the number of threads, to the last coordinate.
    for threads in [1, 3, 8] {
        let pool = rayon::ThreadPoolBuilder::new().num_threads(threads).build().unwrap();
        assert!(pool.install(|| merge_nearby(polys.clone(), 0.0, 0.0, DIST, BUFFER)) == got, "{name}: {threads} threads give other polygons");
    }
}

/// From a few houses to more than any threshold in the code (16 to a union, 128 for the grid and
/// the threads, 256 in several groups).
#[test]
fn blocks_of_houses_become_what_the_plain_way_makes_of_them() {
    for (seed, blocks, side) in [(1, 1, 2), (2, 1, 4), (3, 2, 5), (4, 6, 5), (5, 12, 7), (6, 1, 20), (7, 30, 6)] {
        let polys = town(seed, blocks, side);
        check(&format!("town {seed}"), polys, 0.001);
    }
}

#[test]
fn ragged_woods_become_what_the_plain_way_makes_of_them() {
    for (seed, n) in [(11, 5), (12, 20), (13, 60), (14, 140), (15, 300)] {
        check(&format!("woods {seed}"), woods(seed, n, [2.0, 9.0], [40.0, 200.0]), 0.001);
    }
}

/// Of as few points as a building, but not of its right angles.
#[test]
fn small_ragged_areas_become_what_the_plain_way_makes_of_them() {
    for seed in 21..41 {
        check(&format!("small woods {seed}"), woods(seed, 300, [0.6, 4.0], [5.0, 30.0]), 0.001);
    }
}

/// Uniting splits edges where they meet others; the points it leaves on a straight edge would be
/// written for nothing.
#[test]
fn a_block_has_only_the_corners_it_has() {
    // A turned block of 6 by 6 houses, 0.2 pixels apart, on corners that are not on the grid.
    let (s, c) = 0.3f64.sin_cos();
    let at = |x: f64, y: f64| [20.0 + x * c - y * s, 20.0 + x * s + y * c];
    let polys: Vec<Poly> = (0..36)
        .map(|k| {
            let (x, y) = (f64::from(k % 6) * 3.2, f64::from(k / 6) * 3.2);
            vec![ring(&[at(x, y), at(x + 3.0, y), at(x + 3.0, y + 3.0), at(x, y + 3.0)])]
        })
        .collect();
    let corners: usize = polys.iter().map(|p| p[0].len() - 1).sum();
    let got = merge_nearby(polys, 0.0, 0.0, DIST, BUFFER);
    assert_eq!((got.len(), got[0].len()), (1, 1));
    // Each house can leave its rounded corners on the outline, but no more than those.
    let outline = got[0][0].len() - 1;
    assert!(outline <= 4 * 6 * 2 && outline < corners / 2, "{outline} points of {corners}: {:?}", got[0][0]);
}

/// Walls a pixel apart touch once they are grown: such a gap closes, all of it, and one a little
/// wider does not.
#[test]
fn a_gap_of_just_twice_the_buffer_closes() {
    for step in [15, 16, 17] {
        for (dx, dy) in [(0, 0), (3, 5), (1000, 7)] {
            // Houses in a row, and a passage nearer than the distance, so that all are a group.
            let n = 9;
            let end = dx + n * (160 + step);
            let mut polys: Vec<Poly> = (0..n).map(|k| k * (160 + step) + dx).map(|x| vec![vec![[x, dy], [x + 160, dy], [x + 160, 200 + dy], [x, 200 + dy], [x, dy]]]).collect();
            polys.push(vec![vec![[dx, 204 + dy], [end, 204 + dy], [end, 260 + dy], [dx, 260 + dy], [dx, 204 + dy]]]);
            let want: f64 = reference(&polys).0.iter().map(area).sum();
            let got: f64 = merge_nearby(polys, 0.0, 0.0, DIST, BUFFER).iter().map(|p| area(&shape(p))).sum();
            assert!((want - got).abs() < 0.1, "a gap of {step}/16 pixels, at {dx}, {dy}: {got:.2} square pixels, not {want:.2}");
        }
    }
}
