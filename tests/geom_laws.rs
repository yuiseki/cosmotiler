//! What plane geometry must keep, whatever it is given: how often rings go round a point, areas,
//! lengths, ends. The theorems named are LeanGeodesy's (`VectorTile/`) and
//! LeanComputationalGeometry's; that code runs on floats and grids of whole numbers is what is
//! asked here.

use std::collections::{BTreeMap, BTreeSet};

use cosmotiler::geom::{self, Geom, Levels, Polygon, Pt, Rect, RingIndex};
use cosmotiler::linemerge::{LineMerge, merge};
use cosmotiler::polymerge::{Poly, merge_nearby};
use cosmotiler::tiler::{self, EXTENT, TileFeature, TileGeom};
use cosmotiler::vector::validity::{is_plain, repair};
use proptest::prelude::*;
use proptest::test_runner::RngSeed;

fn config(cases: u32) -> ProptestConfig {
    let var = |name: &str| std::env::var(name).ok().and_then(|s| s.parse().ok());
    ProptestConfig {
        cases: var("PROPTEST_CASES").unwrap_or(cases),
        rng_seed: RngSeed::Fixed(u64::from(var("LAWS_SEED").unwrap_or(1))),
        failure_persistence: None,
        ..Default::default()
    }
}

/// A whole number near those of the rectangle `RECT`, often on its edges.
fn near_rect() -> impl Strategy<Value = f64> {
    prop_oneof![2 => prop::sample::select(vec![0.0, 8.0, 16.0, 24.0, 32.0]), 3 => (-8..40i32).prop_map(f64::from)]
}

const RECT: Rect = Rect { x0: 0.0, y0: 0.0, x1: 32.0, y1: 32.0 };

fn point() -> impl Strategy<Value = Pt> {
    (near_rect(), near_rect()).prop_map(|(x, y)| [x, y])
}

fn close(mut r: Vec<Pt>) -> Vec<Pt> {
    r.push(r[0]);
    r
}

/// Any points one after another: a ring that crosses, touches and follows itself.
fn tangle() -> impl Strategy<Value = Vec<Pt>> {
    prop::collection::vec(point(), 3..12).prop_map(close)
}

/// A ring that does not cross itself, around the middle of the rectangle.
fn star(from: f64, to: f64) -> impl Strategy<Value = Vec<Pt>> {
    prop::collection::vec((0.1..0.9f64, from..to), 5..40).prop_map(|spokes| {
        let n = spokes.len() as f64;
        close(
            spokes
                .iter()
                .enumerate()
                .map(|(i, (a, d))| {
                    let a = (i as f64 + a) / n * std::f64::consts::TAU;
                    [16.0 + d * a.cos(), 16.0 + d * a.sin()]
                })
                .collect(),
        )
    })
}

/// Places between whole numbers, and not on a line between two of them.
fn asked() -> impl Iterator<Item = Pt> {
    (0..12).flat_map(|i| (0..12).map(move |j| [0.31 + 2.7 * f64::from(i) + 0.0113 * f64::from(j), 0.17 + 2.7 * f64::from(j) + 0.0171 * f64::from(i)]))
}

fn distance(p: Pt, a: Pt, b: Pt) -> f64 {
    let d = [b[0] - a[0], b[1] - a[1]];
    let l = d[0] * d[0] + d[1] * d[1];
    let t = if l == 0.0 { 0.0 } else { (((p[0] - a[0]) * d[0] + (p[1] - a[1]) * d[1]) / l).clamp(0.0, 1.0) };
    (a[0] + t * d[0] - p[0]).hypot(a[1] + t * d[1] - p[1])
}

fn off(rings: &[Vec<Pt>], p: Pt) -> bool {
    rings.iter().all(|r| r.windows(2).all(|w| distance(p, w[0], w[1]) > 1e-6))
}

fn length(l: &[Pt]) -> f64 {
    l.windows(2).map(|w| (w[1][0] - w[0][0]).hypot(w[1][1] - w[0][1])).sum()
}

proptest! {
    #![proptest_config(config(3_000))]

    /// `windingNumber_clipRings`: cut to a rectangle, a ring goes round each point in it as before.
    /// [`geom::area_within`] says the area without cutting.
    #[test]
    fn cutting_a_ring_keeps_its_turns(r in tangle()) {
        let cut = geom::clip_ring(&r, &RECT);
        prop_assert!(cut.is_empty() || (cut.len() >= 4 && cut[0] == cut[cut.len() - 1]));
        prop_assert!(cut.iter().flatten().all(|v| (0.0..=32.0).contains(v)));
        for p in asked().filter(|p| off(std::slice::from_ref(&r), *p)) {
            prop_assert_eq!(geom::goes_round(&cut, p), geom::goes_round(&r, p), "{:?}", p);
        }
        prop_assert!((geom::area_within(&r, &RECT) - geom::signed_area(&cut)).abs() < 1e-9);
        // Side by side, halves have the area of the whole; one side at a time is the same as all four.
        for axis in 0..2 {
            for bound in [8.0, 13.5, 32.0] {
                let [a, b] = [true, false].map(|above| geom::clip_ring_halfplane(&r, axis, bound, above));
                prop_assert!((geom::signed_area(&a) + geom::signed_area(&b) - geom::signed_area(&r)).abs() < 1e-9);
                for (half, above) in [(&a, true), (&b, false)] {
                    // As a rectangle without end on the other three sides cuts it, point for point.
                    let mut side = Rect { x0: -1e6, y0: -1e6, x1: 1e6, y1: 1e6 };
                    *match (axis, above) {
                        (0, true) => &mut side.x0,
                        (0, false) => &mut side.x1,
                        (_, true) => &mut side.y0,
                        (_, false) => &mut side.y1,
                    } = bound;
                    prop_assert_eq!(half, &geom::clip_ring(&r, &side));
                    prop_assert!(half.iter().all(|p| (p[axis] >= bound) == above || p[axis] == bound));
                    prop_assert!(half.is_empty() || (half.len() >= 4 && half[0] == half[half.len() - 1]));
                }
            }
        }
        // `area2_reverse` and `area2_shift`.
        let back: Vec<Pt> = r.iter().rev().copied().collect();
        let moved: Vec<Pt> = r.iter().map(|p| [p[0] + 100.0, p[1] - 7.0]).collect();
        prop_assert_eq!(geom::signed_area(&back), -geom::signed_area(&r));
        prop_assert!((geom::signed_area(&moved) - geom::signed_area(&r)).abs() < 1e-9);
    }

    /// The area of a polygon within tiles side by side is that of the whole.
    #[test]
    fn tiles_share_out_the_area(o in prop_oneof![tangle(), star(5.0, 40.0)], h in star(1.0, 30.0)) {
        let whole = geom::area_within(&o, &RECT);
        let mut parts = 0.0;
        for i in 0..4 {
            for j in 0..4 {
                let (x, y) = (f64::from(i) * 8.0, f64::from(j) * 8.0);
                parts += geom::area_within(&o, &Rect { x0: x, y0: y, x1: x + 8.0, y1: y + 8.0 });
            }
        }
        prop_assert!((whole - parts).abs() < 1e-9, "{whole} {parts}");
        // Cut with a hole that may cross the outline: closed rings within the rectangle.
        let turned = |mut r: Vec<Pt>, left: bool| {
            if (geom::signed_area(&r) > 0.0) != left {
                r.reverse();
            }
            r
        };
        let (o, h) = (turned(o, true), turned(h, false));
        for r in geom::clip_polygon(&o, &[h], &RECT).iter().flat_map(|(o, hs)| std::iter::once(o).chain(hs)) {
            prop_assert!(r.len() >= 4 && r[0] == r[r.len() - 1] && r.iter().flatten().all(|v| (-1e-9..=32.0 + 1e-9).contains(v)), "{r:?}");
        }
        // Of an outline that goes round every place once all parts do too, and leave no hole.
        if o.iter().any(|p| p[0].fract() != 0.0) {
            for (o, hs) in geom::clip_polygon(&o, &[], &RECT) {
                prop_assert!(geom::signed_area(&o) > -1e-9 && hs.is_empty(), "{o:?} {hs:?}");
            }
        }
    }

    /// A polygon with a hole, wherever it lies over the rectangle: cut, it holds the same places and
    /// has the area it had there. Both ways of cutting say so.
    #[test]
    fn cutting_a_polygon_keeps_its_places(o in star(6.0, 60.0), size in 0.1..0.95f64, turn in 0..40usize, (dx, dy) in (-40..40i32, -40..40i32)) {
        // Far from the origin, so that a place is not mistaken for a length.
        let r = Rect { x0: 96.0, y0: 224.0, x1: 128.0, y1: 256.0 };
        let place = |p: &Pt, s: f64| [112.0 + f64::from(dx) + s * (p[0] - 16.0), 240.0 + f64::from(dy) + s * (p[1] - 16.0)];
        let mut hole: Vec<Pt> = o[1..].iter().rev().map(|p| place(p, size)).collect();
        let mut o: Vec<Pt> = o[1..].iter().map(|p| place(p, 1.0)).collect();
        // Rings begin anywhere: outside, inside, on the way.
        let n = o.len();
        o.rotate_left(turn % n);
        hole.rotate_left(turn / 2 % n);
        let (o, hole) = (close(o), close(hole));
        let rings = [o.clone(), hole.clone()];
        let filled = |ps: &[Polygon], p: Pt| ps.iter().filter(|(o, hs)| geom::contains(o, p) && !hs.iter().any(|h| geom::contains(h, p))).count();
        let whole = geom::area_within(&o, &r) + geom::area_within(&hole, &r);
        let chains = geom::clip_polygon_with_tol(&o, &rings[1..], &r, 1e-6);
        let by_rings: Vec<Polygon> = geom::clip_polygon_by_rings(&o, &rings[1..], &r).into_iter().collect();
        for (out, way) in [(&chains, "chains"), (&by_rings, "rings")] {
            let area: f64 = out.iter().flat_map(|(o, hs)| std::iter::once(o).chain(hs)).map(|r| geom::signed_area(r)).sum();
            prop_assert!((area - whole).abs() < 1e-3, "{way}: {area} for {whole}");
            for p in asked().map(|p| [p[0] + 96.0, p[1] + 224.0]).filter(|p| off(&rings, *p)) {
                prop_assert_eq!(filled(out, p), usize::from(geom::contains(&o, p) && !geom::contains(&hole, p)), "{} at {:?}", way, p);
            }
        }
    }

    /// A line cut to a rectangle: every stretch within and nothing else, in order.
    #[test]
    fn cutting_a_line_keeps_what_is_within(l in prop::collection::vec(point(), 2..10)) {
        let pieces = geom::clip_line(&l, &RECT);
        prop_assert!(pieces.iter().all(|p| p.len() >= 2 && p.iter().flatten().all(|v| (-1e-9..=32.0 + 1e-9).contains(v))), "{pieces:?}");
        // Points along each edge, those within, are on a piece; and pieces are on the line.
        for w in l.windows(2) {
            for t in [0.0137, 0.21, 0.503, 0.77, 0.991] {
                let p = [w[0][0] + t * (w[1][0] - w[0][0]), w[0][1] + t * (w[1][1] - w[0][1])];
                let on = pieces.iter().flat_map(|q| q.windows(2)).any(|v| distance(p, v[0], v[1]) < 1e-9);
                let within = p.iter().all(|v| (1e-6..=32.0 - 1e-6).contains(v));
                prop_assert!(!within || on || w[0] == w[1], "{p:?} of {l:?}: {pieces:?}");
            }
        }
        for p in pieces.iter().flatten() {
            prop_assert!(l.windows(2).any(|w| distance(*p, w[0], w[1]) < 1e-9));
        }
        // Strictly within, the lengths add up over halves.
        let of = |r: Rect| geom::clip_line(&l, &r).iter().map(|p| length(p)).sum::<f64>();
        let line_on_the_cut = l.windows(2).any(|w| w[0][0] == 13.5 && w[1][0] == 13.5);
        if !line_on_the_cut {
            let halves = of(Rect { x1: 13.5, ..RECT }) + of(Rect { x0: 13.5, ..RECT });
            prop_assert!((halves - of(RECT)).abs() < 1e-9);
        }
    }

    /// Simplifying keeps the ends and leaves out only points near what is left; the levels made once
    /// for all zooms say the same as simplifying at each.
    #[test]
    fn simplifying_stays_near(l in prop::collection::vec(point(), 2..90), tol in prop::sample::select(vec![0.0, 0.5, 1.0, 3.0, 50.0]), zoom in -3..4i32, closed in any::<bool>()) {
        let l = if closed { close(l) } else { l };
        let s = 2f64.powi(zoom);
        let scaled: Vec<Pt> = l.iter().map(|p| p.map(|v| v * s)).collect();
        let short = if closed { geom::simplify_ring_scaled(&l, s, tol) } else { geom::simplify_scaled(&l, s, tol) };
        prop_assert_eq!((short[0], short[short.len() - 1]), (scaled[0], scaled[scaled.len() - 1]));
        // What is left is in the line in this order, and what is between two of them is near.
        let mut at = 0;
        for w in short.windows(2) {
            // The first place where the next one is with all before it near.
            let end = (at + 1..scaled.len()).find(|&e| scaled[e] == w[1] && scaled[at + 1..e].iter().all(|p| distance(*p, w[0], w[1]) <= tol + 1e-9));
            prop_assert!(end.is_some(), "{w:?} of {scaled:?}");
            at = end.unwrap();
        }
        let finest = (tol / s).powi(2);
        let levels = if closed { Levels::of_ring(&l, finest) } else { Levels::of_line(&l, finest) };
        let mut by_levels = vec![[9.0; 2]; 3];
        levels.simplify_into(&l, s, tol, &mut by_levels);
        prop_assert_eq!(&by_levels, &short);
        if !closed {
            prop_assert_eq!(&geom::simplify(&scaled, tol), &short);
        }
    }

    /// Inside is where a ring goes round an odd number of times, by a scan and by the index.
    #[test]
    fn inside_is_gone_round_an_odd_number_of_times(r in prop_oneof![tangle(), prop::collection::vec(point(), 256..400).prop_map(close), star(3.0, 30.0)]) {
        let index = RingIndex::build(&r);
        for p in asked() {
            let inside = geom::contains(&r, p);
            prop_assert_eq!(inside, index.contains(&r, p), "{:?}", p);
            if off(std::slice::from_ref(&r), p) {
                prop_assert_eq!(inside, geom::goes_round(&r, p) % 2 != 0, "{:?}", p);
            }
        }
        // On the points themselves, and level with them, scan and index are one too.
        for p in &r {
            // Level with a point, a crossing there is counted once.
            for q in [[p[0] - 0.37, p[1]], [p[0] + 0.41, p[1]], [-50.0, p[1]], [50.0, p[1]]].into_iter().filter(|q| off(std::slice::from_ref(&r), *q)) {
                prop_assert_eq!(geom::contains(&r, q), geom::goes_round(&r, q) % 2 != 0, "{:?}", q);
            }
            for q in [*p, [p[0] - 0.5, p[1]], [p[0] + 0.5, p[1]]] {
                prop_assert_eq!(geom::contains(&r, q), index.contains(&r, q));
            }
        }
    }

    /// Rings cut into ways, turned and shuffled, are put together again.
    #[test]
    fn ways_make_their_rings_again(r in star(3.0, 15.0), cuts in prop::collection::btree_set(1..38usize, 0..6), turned in prop::collection::vec(any::<bool>(), 8), first in 0..8usize) {
        let mut parts = vec![];
        let mut from = 0;
        for c in cuts.into_iter().filter(|c| *c < r.len() - 1).chain([r.len() - 1]) {
            parts.push(r[from..=c].to_vec());
            from = c;
        }
        let ends: BTreeSet<[u64; 2]> = parts.iter().map(|p| p[0].map(f64::to_bits)).collect();
        prop_assume!(ends.len() == parts.len());
        // Those that know their way: open pieces as they are.
        let k = first % parts.len();
        parts.rotate_left(k);
        let (closed, open) = geom::assemble_open(parts.clone());
        prop_assert!(open.is_empty() && closed.len() == 1);
        let same = |got: &[Pt]| got.len() == r.len() && got[0] == got[got.len() - 1] && (geom::signed_area(got).abs() - geom::signed_area(&r).abs()).abs() < 1e-9;
        prop_assert!(same(&closed[0]) && geom::signed_area(&closed[0]) > 0.0);
        // One less, and nothing closes.
        if parts.len() > 1 {
            let (closed, open) = geom::assemble_open(parts[1..].to_vec());
            prop_assert!(closed.is_empty() && open.len() == 1 && open[0].len() == r.len() + 1 - parts[0].len(), "{open:?}");
            prop_assert_eq!(geom::assemble(parts[1..].to_vec()), None);
            prop_assert!(geom::assemble_closed(parts[1..].to_vec()).is_empty());
        }
        for (p, t) in parts.iter_mut().zip(turned) {
            if t { p.reverse(); }
        }
        let whole = geom::assemble(parts.clone()).unwrap();
        prop_assert!(whole.len() == 1 && same(&whole[0]), "{whole:?}");
        prop_assert_eq!(geom::assemble_closed(parts), whole);
    }

    /// Rings in rings: in turns outlines and holes, whichever way and order they come; the point on
    /// the surface is on it.
    #[test]
    fn rings_within_rings_take_turns(spokes in prop::collection::vec(0.8..1.0f64, 8..20), n in 1..6usize, turned in prop::collection::vec(any::<bool>(), 6), first in 0..6usize) {
        // Each is within the last: 1.5 times smaller, and no spoke is more than a fifth shorter.
        let ring = |size: f64| close(spokes.iter().enumerate().map(|(i, d)| {
            let a = i as f64 / spokes.len() as f64 * std::f64::consts::TAU;
            [16.0 + size * d * a.cos(), 16.0 + size * d * a.sin()]
        }).collect());
        let sizes: Vec<f64> = (0..n).map(|i| 30.0 / 1.5f64.powi(i as i32)).collect();
        let mut rings: Vec<Vec<Pt>> = sizes.iter().map(|s| ring(*s)).collect();
        for (r, t) in rings.iter_mut().zip(turned) {
            if t { r.reverse(); }
        }
        rings.rotate_left(first % n);
        let polys = geom::group_rings(rings.clone());
        prop_assert_eq!(polys.len(), n.div_ceil(2));
        for (i, (o, hs)) in polys.iter().enumerate() {
            let area = |k: usize| geom::signed_area(&ring(sizes[k]));
            prop_assert!((geom::signed_area(o) - area(2 * i)).abs() < 1e-9);
            prop_assert_eq!(hs.len(), usize::from(2 * i + 1 < n));
            prop_assert!(hs.iter().all(|h| (geom::signed_area(h) + area(2 * i + 1)).abs() < 1e-9));
        }
        let p = geom::point_on_surface(&polys);
        prop_assert!(polys.iter().any(|(o, hs)| geom::contains(o, p) && !hs.iter().any(|h| geom::contains(h, p))), "{p:?}");
        // The middle, moved with the polygons, moves as much.
        let away: Vec<Polygon> = polys.iter().map(|(o, hs)| { let m = |r: &Vec<Pt>| r.iter().map(|p| [p[0] + 5.0, p[1] - 3.0]).collect::<Vec<_>>(); (m(o), hs.iter().map(m).collect()) }).collect();
        let (c, d) = (geom::centroid(&polys), geom::centroid(&away));
        prop_assert!((d[0] - c[0] - 5.0).abs() < 1e-6 && (d[1] - c[1] + 3.0).abs() < 1e-6);
    }

    /// Joining lines leaves none shorter than asked, and makes up no point; nor does simplifying them.
    #[test]
    fn joined_lines_are_long_enough_and_stay(lines in prop::collection::vec(prop::collection::vec((0..40i32, 0..40i32), 2..7), 1..10), least in prop::sample::select(vec![0.5, 1.0, 2.0])) {
        let lines: Vec<Vec<[i32; 2]>> = lines.into_iter().map(|l| l.into_iter().map(|(x, y)| [x, y]).collect()).collect();
        let given: BTreeSet<[i32; 2]> = lines.iter().flatten().copied().collect();
        let out = merge(lines.clone(), &LineMerge::line_strings(least, -1.0));
        for l in &out {
            let px: Vec<Pt> = l.iter().map(|p| p.map(|v| f64::from(v) / 16.0)).collect();
            prop_assert!(length(&px) >= least - 1e-9, "{l:?}");
            prop_assert!(l.iter().all(|p| given.contains(p)) && l.windows(2).all(|w| w[0] != w[1]), "{l:?}");
        }
        let short = merge(lines, &LineMerge::line_strings(least, 0.1));
        prop_assert!(short.iter().flatten().all(|p| given.contains(p)) && short.iter().all(|l| l.len() >= 2), "{short:?}");
    }
}

type Q = [i32; 2];

fn turns(r: &[Q], p: Pt) -> i32 {
    geom::goes_round(&r.iter().map(|q| q.map(f64::from)).collect::<Vec<_>>(), p)
}

fn filled(polys: &[Poly], p: Pt) -> bool {
    polys.iter().any(|q| turns(&q[0], p) != 0 && !q[1..].iter().any(|h| turns(h, p) != 0))
}

/// A valid polygon on the grid, a star rounded and repaired, with a hole or not.
fn whole_star() -> impl Strategy<Value = Vec<Poly>> {
    (star(100.0, 900.0), prop::option::of(star(10.0, 90.0)), 0..1500i32, 0..1500i32).prop_map(|(o, h, x, y)| {
        let on_grid = |r: &Vec<Pt>| r.iter().map(|p| [p[0].round() as i32 + x, p[1].round() as i32 + y]).collect::<Vec<Q>>();
        let mut poly = vec![on_grid(&o)];
        poly.extend(h.map(|h| {
            let mut h = on_grid(&h);
            h.reverse();
            h
        }));
        repaired(vec![poly])
    })
}

fn repaired(ps: Vec<Poly>) -> Vec<Poly> {
    match repair(vec![TileFeature { layer: 0, props: 0, geom: TileGeom::Polygons(ps) }]).pop() {
        Some(TileFeature { geom: TileGeom::Polygons(ps), .. }) => ps,
        _ => vec![],
    }
}

fn area(polys: &[Poly]) -> i64 {
    polys.iter().flatten().map(|r| r.windows(2).map(|w| i64::from(w[0][0]) * i64::from(w[1][1]) - i64::from(w[1][0]) * i64::from(w[0][1])).sum::<i64>()).sum()
}

proptest! {
    #![proptest_config(config(600))]

    /// Polygons grown, joined and shrunk back: what they filled is filled, nothing is that was far
    /// from them, and none of what is left overlaps or is wrong.
    #[test]
    fn joining_polygons_fills_what_they_did(given in prop::collection::vec(whole_star(), 1..5), buffer in prop::sample::select(vec![0.0, 0.0625, 0.5, 4.0])) {
        let given: Vec<Poly> = given.into_iter().flatten().collect();
        let made = repaired(merge_nearby(given.clone(), 0.0, 0.0, 2.0 * buffer, buffer));
        prop_assert!(made.iter().all(|p| is_plain(p) || repaired(vec![p.clone()]).len() == 1));
        let rings: Vec<Vec<Pt>> = given.iter().flatten().map(|r| r.iter().map(|q| q.map(f64::from)).collect()).collect();
        // A gap as wide as two buffers closes. Corners are mitred, as in Planetiler (JTS), up to five
        // buffers long: so far apart sharp ones may meet, and so deep a notch they meet in is cut.
        let near = 3.0 + buffer * 16.0 * 5.0;
        let to_edge = |p: Pt| rings.iter().flat_map(|r| r.windows(2)).map(|w| distance(p, w[0], w[1])).fold(f64::MAX, f64::min);
        for i in 0..24 {
            for j in 0..24 {
                let p = [-870.3 + 175.0 * f64::from(i), -870.7 + 175.0 * f64::from(j)];
                let (was, is, d) = (filled(&given, p), filled(&made, p), to_edge(p));
                prop_assert!(!was || is || d < near, "{p:?} is lost, {d} from an edge");
                prop_assert!(was || !is || d < near, "{p:?} is filled, {d} from an edge");
                prop_assert!(made.iter().filter(|q| filled(std::slice::from_ref(*q), p)).count() <= 1, "{p:?} is filled twice");
            }
        }
        // The order they come in is nothing to it.
        let mut other = given.clone();
        other.reverse();
        let other = repaired(merge_nearby(other, 0.0, 0.0, 2.0 * buffer, buffer));
        prop_assert!((area(&made) - area(&other)).abs() <= 8 * rings.iter().map(|r| r.len() as i64).sum::<i64>() * 4, "{} {}", area(&made), area(&other));
    }

    /// `drop_triangles_no_gap`: a map of triangles that share their corners, rounded, those that
    /// lost their area or turned over left out, has no gap. The triangles are a few units large, so
    /// that rounding hurts, and lie across the edge between tiles.
    #[test]
    fn a_map_of_triangles_has_no_gap(moved in prop::collection::vec((-0.4..0.4f64, -0.4..0.4f64), 81), step in prop::sample::select(vec![0.7, 1.3, 2.6, 9.0]), flipped in prop::collection::vec(any::<bool>(), 64)) {
        const ZOOM: u8 = 4;
        // The corners, around the point where four tiles meet.
        let corner = |i: usize, j: usize| -> Pt {
            let (dx, dy) = moved[i * 9 + j];
            [5.0 * EXTENT + (i as f64 - 4.0 + dx) * step, 6.0 * EXTENT + (j as f64 - 4.0 + dy) * step]
        };
        let mut tiles: BTreeMap<(u32, u32), Vec<Poly>> = BTreeMap::new();
        for i in 0..8 {
            for j in 0..8 {
                let [a, b, c, d] = [corner(i, j), corner(i + 1, j), corner(i + 1, j + 1), corner(i, j + 1)];
                let (one, other) = ([[a, b, c], [a, c, d]], [[a, b, d], [b, c, d]]);
                let fits = |t: &[[Pt; 3]; 2]| t.iter().all(|t| geom::signed_area(&close(t.to_vec())) > 0.0);
                let (first, second) = if flipped[i * 8 + j] { (one, other) } else { (other, one) };
                let halves = if fits(&first) { first } else { second };
                prop_assume!(fits(&halves));
                for t in halves {
                    let ring = close(t.to_vec());
                    let mut per = BTreeMap::new();
                    tiler::cut_area_buffered(ZOOM, &ring, &[], u64::MAX, 64.0, &mut per);
                    for (tile, ps) in per {
                        tiles.entry(tile).or_default().extend(ps.into_iter().flat_map(|p| repaired(vec![p])));
                    }
                }
            }
        }
        // Rounding moves a corner by half a unit at most: that far within the outline all is covered.
        let inner = 3.0 * step - 1.5;
        for ((tx, ty), polys) in &tiles {
            for i in 0..14 {
                for j in 0..14 {
                    let at = |k: i32| (f64::from(k) - 6.43) / 7.0 * inner;
                    let p = [5.0 * EXTENT + at(i) - f64::from(*tx) * EXTENT, 6.0 * EXTENT + at(j) + 0.013 - f64::from(*ty) * EXTENT];
                    prop_assert!(inner <= 0.0 || filled(polys, p), "{p:?} of {tx}/{ty} is in no triangle: {polys:?}");
                }
            }
        }
    }

    /// Repairing makes what is valid: again, it changes nothing; and valid polygons stay as they are.
    #[test]
    fn repairing_twice_is_repairing_once(rings in prop::collection::vec(prop::collection::vec((0..24i32, 0..24i32), 3..9), 1..3)) {
        let poly: Poly = rings.into_iter().map(|r| { let mut r: Vec<Q> = r.into_iter().map(|(x, y)| [x, y]).collect(); r.push(r[0]); r }).collect();
        let once = repaired(vec![poly.clone()]);
        let twice = repaired(once.clone());
        prop_assert_eq!(area(&once), area(&twice));
        if is_plain(&poly) && poly.len() == 1 {
            prop_assert_eq!(area(&once), area(&[poly]).abs());
        }
        for p in &once {
            prop_assert!(area(&[vec![p[0].clone()]]) > 0 && p[1..].iter().all(|h| area(&[vec![h.clone()]]) < 0), "{p:?}");
        }
    }
}

/// Across the rectangle and back the same way: nothing, not a ring of three points.
#[test]
fn a_line_there_and_back_is_no_polygon() {
    let r = close(vec![[-8.0, 16.0], [40.0, 16.0], [-8.0, 16.0], [-8.0, 40.0]]);
    assert!(geom::clip_polygon(&r, &[], &RECT).iter().all(|(o, _)| o.len() >= 4));
}

/// The ways into geometries that say whether they can be places.
#[test]
fn places_are_degrees() {
    for (v, place) in [(3600.0, true), (-3600.0, true), (3600.1, false), (f64::NAN, false), (f64::NEG_INFINITY, false)] {
        for p in [[v, 0.0], [0.0, v]] {
            assert_eq!(geom::is_place(&p), place, "{p:?}");
            let ring = vec![[0.0, 0.0], [1.0, 0.0], p, [0.0, 0.0]];
            let sound = vec![[0.0, 0.0], [3.0, 0.0], [3.0, 3.0], [0.0, 0.0]];
            for g in [
                Geom::Point(p),
                Geom::Line(ring.clone()),
                Geom::Lines(vec![sound.clone(), ring.clone()]),
                Geom::Area(vec![(ring.clone(), vec![])]),
                Geom::Area(vec![(sound.clone(), vec![]), (sound.clone(), vec![ring.clone()])]),
            ] {
                assert_eq!(g.is_placed(), place, "{g:?}");
            }
        }
    }
}

/// What lies on the edge of a rectangle is in it, what only touches it is not, and a line that
/// leaves and comes back at the same place is two pieces.
#[test]
fn lines_at_the_edge() {
    for (a, b) in [([4.0, 0.0], [20.0, 0.0]), ([4.0, 32.0], [20.0, 32.0]), ([0.0, 4.0], [0.0, 20.0]), ([32.0, 4.0], [32.0, 20.0])] {
        assert_eq!(geom::clip_line(&[a, b], &RECT), [[a, b]]);
        // A little beyond, nothing.
        let out = |p: Pt| {
            p.map(|v| {
                if v == 0.0 {
                    -0.01
                } else if v == 32.0 {
                    32.01
                } else {
                    v
                }
            })
        };
        assert_eq!(geom::clip_line(&[out(a), out(b)], &RECT), Vec::<Vec<Pt>>::new());
    }
    for (outside, on) in
        [([-5.0, 5.0], [0.0, 5.0]), ([40.0, 5.0], [32.0, 5.0]), ([5.0, -5.0], [5.0, 0.0]), ([5.0, 40.0], [5.0, 32.0]), ([-4.0, 4.0], [0.0, 0.0]), ([36.0, 28.0], [32.0, 32.0])]
    {
        assert_eq!(geom::clip_line(&[outside, on], &RECT), Vec::<Vec<Pt>>::new(), "{outside:?}");
        assert_eq!(geom::clip_line(&[on, outside], &RECT), Vec::<Vec<Pt>>::new(), "{outside:?}");
    }
    let there_and_back = [[16.0, 16.0], [40.0, 16.0], [16.0, 16.0]];
    assert_eq!(geom::clip_line(&there_and_back, &RECT), [[[16.0, 16.0], [32.0, 16.0]], [[32.0, 16.0], [16.0, 16.0]]]);
    // Touching the edge from within does not part it.
    let touching = vec![[16.0, 16.0], [32.0, 16.0], [16.0, 20.0]];
    assert_eq!(geom::clip_line(&touching, &RECT), [touching]);
}

/// Lines of one object become one, after what else it has; one line stays a line.
#[test]
fn lines_of_one_object_are_one() {
    let line = |x: f64| vec![[x, 0.0], [x, 1.0]];
    let point = || Geom::Point([5.0, 5.0]);
    let of = |g: Vec<Geom>| geom::one_of(g);
    assert!(of(vec![]).is_empty());
    assert!(matches!(&of(vec![Geom::Line(line(1.0)), point()])[..], [Geom::Line(l), Geom::Point(_)] if *l == line(1.0)));
    for n in [2, 3] {
        let mut given: Vec<Geom> = (0..n).map(|i| Geom::Line(line(f64::from(i)))).collect();
        given.insert(1, point());
        assert!(matches!(&of(given)[..], [Geom::Point(_), Geom::Lines(ls)] if *ls == (0..n).map(|i| line(f64::from(i))).collect::<Vec<_>>()));
    }
}

fn boxed(x0: f64, y0: f64, x1: f64, y1: f64) -> Vec<Pt> {
    vec![[x0, y0], [x1, y0], [x1, y1], [x0, y1], [x0, y0]]
}

fn turned(r: &[Pt]) -> Vec<Pt> {
    r.iter().rev().copied().collect()
}

/// Polygons whose edge is the rectangle's: they fill it, or nothing of it.
#[test]
fn polygons_edge_to_edge() {
    let r = Rect { x0: 96.0, y0: 224.0, x1: 128.0, y1: 256.0 };
    let all = boxed(96.0, 224.0, 128.0, 256.0);
    let area = |ps: Vec<Polygon>| ps.iter().flat_map(|(o, hs)| std::iter::once(o).chain(hs)).map(|r| geom::signed_area(r)).sum::<f64>();
    let wide = boxed(0.0, 0.0, 500.0, 500.0);
    for o in [&all, &wide, &boxed(96.0, 224.0, 300.0, 300.0), &boxed(0.0, 0.0, 128.0, 256.0)] {
        assert_eq!(area(geom::clip_polygon(o, &[], &r)), 1024.0, "{o:?}");
        assert_eq!(area(geom::clip_polygon(o, &[turned(&boxed(100.0, 230.0, 110.0, 240.0))], &r)), 924.0, "{o:?}");
        // A hole beside the rectangle, sharing its edge, is not in it.
        for h in [boxed(96.0, 214.0, 128.0, 224.0), boxed(96.0, 256.0, 128.0, 266.0), boxed(86.0, 224.0, 96.0, 256.0), boxed(128.0, 224.0, 138.0, 256.0)] {
            assert_eq!(area(geom::clip_polygon(&wide, &[turned(&h)], &r)), 1024.0, "{h:?}");
            assert_eq!(area(geom::clip_polygon(&h, &[], &r)), 0.0, "{h:?}");
        }
    }
    assert_eq!(area(geom::clip_polygon(&wide, &[turned(&all)], &r)), 0.0);
}

/// Cut ring by ring, a hole that lies wholly beside the outline is left out, one that crosses it is
/// not, wherever it begins.
#[test]
fn holes_beside_the_outline() {
    // An L: the box around it holds the place at its open corner.
    let l = close(vec![[2.0, 2.0], [30.0, 2.0], [30.0, 8.0], [8.0, 8.0], [8.0, 30.0], [2.0, 30.0]]);
    let holes = |h: Vec<Pt>| geom::clip_polygon_by_rings(&l, &[h], &RECT).unwrap().1.len();
    for (h, kept) in [
        (boxed(12.0, 12.0, 20.0, 20.0), 0), // in the open corner
        (boxed(9.0, 9.0, 31.0, 31.0), 0),   // around its end
        (boxed(12.0, 4.0, 14.0, 20.0), 1),  // across an arm
        (boxed(3.0, 3.0, 5.0, 5.0), 1),     // within
        (boxed(1.0, 1.0, 31.0, 31.0), 0),   // all around it, with no point in it
        (boxed(12.0, 0.5, 14.0, 9.5), 1),   // with no corner in the outline, nor any of its in it
        (boxed(10.0, 8.5, 20.0, 20.0), 0),  // close by
        (boxed(8.5, 10.0, 20.0, 20.0), 0),
    ] {
        for from in 0..4 {
            let mut h = h[1..].to_vec();
            h.rotate_left(from);
            assert_eq!(holes(close(h.clone())), kept, "{h:?}");
            assert_eq!(holes(turned(&close(h.clone()))), kept, "{h:?}");
        }
    }
    // Past a corner of the outline, across the line one of its edges is on.
    for h in [close(vec![[29.0, 10.0], [32.0, 10.0], [32.0, 7.0]]), close(vec![[10.0, 29.0], [10.0, 32.0], [7.0, 32.0]])] {
        assert_eq!((holes(h.clone()), holes(turned(&h))), (0, 0), "{h:?}");
    }
}

/// What a ring leaves through the edge next to where it came in, with next to nothing within, is
/// noise; with more within, or a wider way in, it is not.
#[test]
fn needles_from_the_edge() {
    // In at the left (or below, with x and y changed), `wide` wide, up to 20 deep.
    let r = Rect { x0: 96.0, y0: 96.0, x1: 128.0, y1: 128.0 };
    for (wide, deep, kept) in [(0.9, 8.0, false), (0.9, 8.8, false), (0.9, 9.0, true), (0.1, 30.0, false), (1.1, 4.0, true), (3.0, 0.9, true)] {
        // Outside it is a large box; inside a triangle.
        let o = close(vec![[60.0, 60.0], [96.0, 60.0], [96.0, 110.0], [96.0 + deep, 110.0], [96.0, 110.0 + wide], [96.0, 150.0], [60.0, 150.0]]);
        let swapped: Vec<Pt> = o.iter().rev().map(|p| [p[1], p[0]]).collect();
        for o in [o, swapped] {
            let area: f64 = geom::clip_polygon_with_tol(&o, &[], &r, 1.0).iter().map(|(o, _)| geom::signed_area(o)).sum();
            assert!((area - if kept { wide * deep / 2.0 } else { 0.0 }).abs() < 1e-9, "{wide} by {deep}: {area}");
        }
    }
}

/// Rings that have all their points in common with the one around, or beside them.
#[test]
fn rings_that_share_points() {
    let o = close(vec![[10.0, 20.0], [14.0, 20.0], [18.0, 20.0], [18.0, 24.0], [18.0, 28.0], [14.0, 28.0], [10.0, 28.0], [10.0, 24.0]]);
    let within = close(vec![[14.0, 20.0], [18.0, 24.0], [14.0, 28.0], [10.0, 24.0]]);
    // An outline round a bay, and the bay itself.
    let bay = close(vec![[10.0, 20.0], [18.0, 20.0], [18.0, 28.0], [16.0, 28.0], [16.0, 23.0], [12.0, 23.0], [12.0, 28.0], [10.0, 28.0]]);
    let in_bay = close(vec![[12.0, 28.0], [12.0, 23.0], [16.0, 23.0], [16.0, 28.0]]);
    for from in 0..4 {
        let from_there = |r: &[Pt]| {
            let mut r = r[1..].to_vec();
            r.rotate_left(from);
            close(r)
        };
        let polys = geom::group_rings(vec![from_there(&within), o.clone()]);
        assert!(polys.len() == 1 && polys[0].1.len() == 1, "{polys:?}");
        let polys = geom::group_rings(vec![from_there(&in_bay), bay.clone()]);
        assert!(polys.len() == 2 && polys.iter().all(|p| p.1.is_empty()), "{polys:?}");
        // Side by side along half an edge, with a corner of one on the edge of the other.
        for beside in [boxed(18.0, 22.0, 21.0, 26.0), boxed(7.0, 22.0, 10.0, 26.0), boxed(12.0, 28.0, 16.0, 31.0), boxed(12.0, 17.0, 16.0, 20.0)] {
            let polys = geom::group_rings(vec![from_there(&beside), boxed(10.0, 20.0, 18.0, 28.0)]);
            assert!(polys.len() == 2 && polys.iter().all(|p| p.1.is_empty()), "{polys:?}");
        }
        for along in [boxed(15.0, 22.0, 18.0, 26.0), boxed(10.0, 22.0, 13.0, 26.0), boxed(12.0, 25.0, 16.0, 28.0), boxed(12.0, 20.0, 16.0, 23.0)] {
            let polys = geom::group_rings(vec![from_there(&along), boxed(10.0, 20.0, 18.0, 28.0)]);
            assert!(polys.len() == 1 && polys[0].1.len() == 1, "{polys:?}");
        }
        // One with a corner in the bay is a polygon of its own, though most of it is within.
        for (x, polys) in [(11.5, 1), (12.0, 1), (12.5, 2)] {
            let crossing = from_there(&boxed(10.5, 21.0, x, 27.0));
            assert_eq!(geom::group_rings(vec![crossing, bay.clone()]).len(), polys, "{x}");
        }
        // By slanted edges: a corner beyond one is out, though in the box around it, or in line with
        // another; a corner on one is not.
        let slanted = close(vec![[20.0, 0.0], [40.0, 20.0], [20.0, 40.0], [0.0, 20.0]]);
        for (corner, polys) in [([31.0, 9.0], 2), ([30.0, 10.0], 1), ([29.0, 11.0], 1), ([22.0, -2.0], 2)] {
            let ring = from_there(&close(vec![[20.0, 10.0], corner, [30.0, 25.0], [15.0, 25.0]]));
            assert_eq!(geom::group_rings(vec![ring, slanted.clone()]).len(), polys, "{corner:?}");
        }
        // In line with a slanted edge but past its end, out and yet in the box around the outline.
        let hooked = close(vec![[0.0, 0.0], [40.0, 0.0], [40.0, 1.0], [19.0, 1.0], [20.0, 10.0], [10.0, 20.0], [0.0, 20.0]]);
        for (corner, polys) in [([24.0, 6.0], 2), ([18.0, 12.0], 1)] {
            let ring = from_there(&close(vec![[5.0, 5.0], corner, [5.0, 14.0], [4.0, 10.0]]));
            assert_eq!(geom::group_rings(vec![ring, hooked.clone()]).len(), polys, "{corner:?}");
        }
        // One corner in common, from within and from without, at each corner.
        for (x, y) in [(10.0, 20.0), (18.0, 20.0), (18.0, 28.0), (10.0, 28.0)] {
            let (sx, sy) = (if x < 14.0 { 1.0 } else { -1.0 }, if y < 24.0 { 1.0 } else { -1.0 });
            let corner = |k: f64| from_there(&close(vec![[x, y], [x + 3.0 * k * sx, y + k * sy], [x + 3.0 * k * sx, y + 3.0 * k * sy], [x + k * sx, y + 3.0 * k * sy]]));
            assert_eq!(geom::group_rings(vec![o.clone(), corner(1.0)]).len(), 1, "within at {x} {y}");
            assert_eq!(geom::group_rings(vec![o.clone(), corner(-1.0)]).len(), 2, "without at {x} {y}");
        }
    }
}

/// Rings that meet at a point stay two; a line there and back is none; and open pieces become one
/// line in whichever order they come.
#[test]
fn pieces_in_any_order() {
    let (a, b) = (boxed(0.0, 0.0, 4.0, 4.0), boxed(0.0, 0.0, -4.0, -4.0));
    assert_eq!(geom::assemble_open(vec![a.clone(), b.clone()]), (vec![a, b], vec![]));
    let back = vec![[0.0, 0.0], [1.0, 1.0], [0.0, 0.0]];
    assert_eq!(geom::assemble_open(vec![back.clone()]), (vec![], vec![back]));
    let line: Vec<Pt> = (0..5).map(|i| [f64::from(i), f64::from(i * i)]).collect();
    for order in [[0, 1, 2, 3], [3, 2, 1, 0], [2, 0, 3, 1], [1, 3, 0, 2]] {
        let parts = order.iter().map(|&i| line[i..=i + 1].to_vec()).collect();
        assert_eq!(geom::assemble_open(parts), (vec![], vec![line.clone()]), "{order:?}");
    }
}

/// The point on the surface: of the polygon with the most left of it, the middle of the widest
/// stretch half way up, a little above where a corner is just there.
#[test]
fn the_point_on_the_surface_by_hand() {
    let at = |polys: &[Polygon]| geom::point_on_surface(polys);
    // A frame with little to it, and a smaller box that is full.
    let frame = (boxed(100.0, 100.0, 120.0, 120.0), vec![turned(&boxed(101.0, 101.0, 119.0, 119.0))]);
    let full = (boxed(200.0, 100.0, 210.0, 110.0), vec![]);
    assert_eq!(at(&[frame.clone(), full.clone()]), [205.0, 105.0]);
    assert_eq!(at(&[full, frame]), [205.0, 105.0]);
    // Two arms, one wider, on either side; half way up they are apart.
    let arms = |x: [f64; 4]| close(vec![[x[0], 50.0], [x[3], 50.0], [x[3], 70.0], [x[2], 70.0], [x[2], 52.0], [x[1], 52.0], [x[1], 70.0], [x[0], 70.0]]);
    assert_eq!(at(&[(arms([1.0, 6.0, 8.0, 9.0]), vec![])]), [3.5, 60.0]);
    assert_eq!(at(&[(arms([1.0, 2.0, 10.0, 15.0]), vec![])]), [12.5, 60.0]);
    // The same far from the origin.
    assert_eq!(at(&[(arms([100.0, 110.0, 112.0, 117.0]), vec![])]), [105.0, 60.0]);
    assert_eq!(at(&[(arms([100.0, 105.0, 107.0, 117.0]), vec![])]), [112.0, 60.0]);
    // Slanted sides: at 65 from 2.5 to 17.5 of 0..20 below.
    assert_eq!(at(&[(close(vec![[0.0, 60.0], [20.0, 60.0], [16.0, 70.0], [5.0, 70.0]]), vec![])]), [(2.5 + 18.0) / 2.0, 65.0]);
    // Corners half way up: near there all the same, within.
    let p = at(&[(close(vec![[1000.0, 1000.0], [1010.0, 1010.0], [1000.0, 1020.0], [990.0, 1010.0]]), vec![])]);
    assert!((p[0] - 1000.0).abs() < 1e-6 && p[1] > 1010.0 && p[1] < 1010.0 + 1e-6, "{p:?}");
    // Nothing to be within: the first point.
    let flat = close(vec![[3.0, 7.0], [9.0, 7.0], [6.0, 7.0]]);
    assert_eq!(at(&[(flat.clone(), vec![])]), [3.0, 7.0]);
    assert_eq!(geom::centroid(&[(flat, vec![])]), [3.0, 7.0]);
    let thin = [7.0, 7.0f64.next_up()];
    assert_eq!(at(&[(boxed(3.0, thin[0], 9.0, thin[1]), vec![])]), [3.0, 7.0]);
    assert_eq!(at(&[]), [0.0, 0.0]);
}

/// The middle for what turns one way only, wherever the ring begins; else a point on the surface.
#[test]
fn the_middle_of_what_is_convex() {
    for n in [3usize, 4, 5, 9] {
        for pulled in 0..=n {
            // Each corner pulled in in turn, and none.
            let ring: Vec<Pt> = (0..n)
                .map(|i| {
                    let a = (i as f64 + 0.2) / n as f64 * std::f64::consts::TAU;
                    let d = if i == pulled { 1.0 } else { 10.0 + (i % 2) as f64 };
                    [40.0 + d * a.cos(), 20.0 + 0.7 * d * a.sin()]
                })
                .collect();
            for ring in [close(ring.clone()), turned(&close(ring))] {
                // Turning one way: no point on the other side of any edge.
                let left = geom::signed_area(&ring) > 0.0;
                let convex = ring
                    .windows(2)
                    .all(|w| ring.iter().all(|p| ((w[1][0] - w[0][0]) * (p[1] - w[0][1]) - (w[1][1] - w[0][1]) * (p[0] - w[0][0])) * if left { 1.0 } else { -1.0 } > -1e-9));
                let polys = [(ring, vec![])];
                let (middle, surface) = (geom::centroid(&polys), geom::point_on_surface(&polys));
                assert_ne!(middle, surface);
                assert_eq!(geom::centroid_if_convex(&polys), if convex { middle } else { surface }, "{n} {pulled}");
                // With a hole it is not.
                let [(o, _)] = polys;
                let holed = [(o, vec![turned(&boxed(40.1, 20.1, 40.2, 20.2))])];
                assert_eq!(geom::centroid_if_convex(&holed), geom::point_on_surface(&holed));
            }
        }
    }
}

/// Areas and lengths of boxes between meridians and parallels, which one can write down.
#[test]
fn measures_of_boxes() {
    let near = |a: f64, b: f64| assert!((a - b).abs() <= 1e-9 * b.abs(), "{a} for {b}");
    // Web Mercator's y, from the usual formula with the sine.
    let y = |lat: f64| 0.5 - ((1.0 + lat.to_radians().sin()) / (1.0 - lat.to_radians().sin())).ln() / (4.0 * std::f64::consts::PI);
    let on_sphere = |b: [f64; 4], radius: f64| (b[2] - b[0]).to_radians() * (b[3].to_radians().sin() - b[1].to_radians().sin()) * radius * radius;
    let flat = |b: [f64; 4]| (b[2] - b[0]) / 360.0 * (y(b[1]) - y(b[3]));
    let ring = |b: [f64; 4]| boxed(b[0], b[1], b[2], b[3]);
    let (big, hole, other) = ([10.0, 20.0, 50.0, 60.0], [15.0, 30.0, 25.0, 45.0], [-120.0, -70.0, -90.0, -10.0]);
    for turn in [false, true] {
        let r = |b| if turn { turned(&ring(b)) } else { ring(b) };
        let polys = [(r(big), vec![r(hole)]), (r(other), vec![])];
        near(geom::spherical_area_m2_with_radius(&polys[0].0, &polys[0].1, 1000.0), on_sphere(big, 1000.0) - on_sphere(hole, 1000.0));
        near(geom::area_m2_with_radius(&polys, 1000.0), on_sphere(big, 1000.0) - on_sphere(hole, 1000.0) + on_sphere(other, 1000.0));
        near(geom::area_m2(&polys), on_sphere(big, 6_371_008.8) - on_sphere(hole, 6_371_008.8) + on_sphere(other, 6_371_008.8));
        near(geom::area_world(&polys), flat(big) - flat(hole) + flat(other));
        near(geom::bbox_area_world(&polys), flat([-120.0, -70.0, 50.0, 60.0]));
        near(geom::bbox_area_world(&polys[..1]), flat(big));
    }
    assert_eq!(geom::bbox_area_world(&[]), 0.0);
    // Along a parallel, up a meridian, and slanted.
    near(geom::length_world(&[[10.0, 20.0], [50.0, 20.0], [50.0, 60.0]]), 40.0 / 360.0 + y(20.0) - y(60.0));
    near(geom::length_world(&[[10.0, 20.0], [50.0, 60.0]]), (40.0f64 / 360.0).hypot(y(20.0) - y(60.0)));
    // The world is a square: beyond its edge there is no more.
    near(geom::area_world(&[(ring([-180.0, -90.0, 180.0, 90.0]), vec![])]), 1.0);
}
