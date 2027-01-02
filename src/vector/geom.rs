//! Plane geometry on face coordinates: cutting at a tile's edge, simplifying, and generic
//! vector feature types.

use std::cell::RefCell;
use std::collections::HashMap;

use crate::vector::schema::Class;

pub type Pt = [f64; 2];

/// A polygon: exterior ring and holes, closed.
pub type Polygon = (Vec<Pt>, Vec<Vec<Pt>>);

/// Generic vector geometry in longitude/latitude.
#[derive(Debug, Clone)]
pub enum Geom {
    Point(Pt),
    Line(Vec<Pt>),
    /// The lines of one object (a MultiLineString).
    Lines(Vec<Vec<Pt>>),
    Area(Vec<Polygon>),
}

/// The geometries of one object, its lines together in one: they are one feature in a tile.
pub fn one_of(geoms: Vec<Geom>) -> Vec<Geom> {
    if geoms.iter().filter(|g| matches!(g, Geom::Line(_))).count() < 2 {
        return geoms;
    }
    let (mut lines, mut out) = (vec![], vec![]);
    for g in geoms {
        match g {
            Geom::Line(l) => lines.push(l),
            other => out.push(other),
        }
    }
    out.push(Geom::Lines(lines));
    out
}

/// How far from 0 a longitude or latitude may be, in degrees. Lines that go round the world may be
/// given beyond 180; a number beyond this is none of degrees, and to bring it back turn by turn
/// would take for ever.
const FARTHEST: f64 = 3600.0;

/// Whether a point can be a place in degrees (not NaN, either).
pub fn is_place(p: &Pt) -> bool {
    p[0].abs() <= FARTHEST && p[1].abs() <= FARTHEST
}

impl Geom {
    /// Whether all of it can be in degrees.
    pub fn is_placed(&self) -> bool {
        match self {
            Geom::Point(p) => is_place(p),
            Geom::Line(l) => l.iter().all(is_place),
            Geom::Lines(ls) => ls.iter().flatten().all(is_place),
            Geom::Area(ps) => ps.iter().all(|(o, hs)| o.iter().chain(hs.iter().flatten()).all(is_place)),
        }
    }
}

/// A classified vector feature ready for projection and tiling.
#[derive(Debug, Clone)]
pub struct Feature {
    pub class: Class,
    pub geom: Geom,
}

/// An axis-aligned rectangle.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Rect {
    pub x0: f64,
    pub y0: f64,
    pub x1: f64,
    pub y1: f64,
}

/// The signed area of a closed ring, positive when counter-clockwise (y up).
pub fn signed_area(ring: &[Pt]) -> f64 {
    let mut a = 0.0;
    for w in ring.windows(2) {
        a += w[0][0] * w[1][1] - w[1][0] * w[0][1];
    }
    a / 2.0
}

/// The signed area of the part of a closed ring inside a rectangle, each point counted as often as
/// the ring goes round it, without cutting it: the area [`clip_ring`]'s ring has.
pub fn area_within(ring: &[Pt], r: &Rect) -> f64 {
    let width = r.x1 - r.x0;
    // The width of the rectangle left of x, and its integral from the rectangle's left edge.
    let left_of = |x: f64| (x - r.x0).clamp(0.0, width);
    let integral = |x: f64| {
        let c = left_of(x);
        c * c / 2.0 + (x - r.x1).max(0.0) * width
    };
    let mut area = 0.0;
    for w in ring.windows(2) {
        let (a, b) = (w[0], w[1]);
        if (a[1] <= r.y0 && b[1] <= r.y0) || (a[1] >= r.y1 && b[1] >= r.y1) || (a[0] <= r.x0 && b[0] <= r.x0) {
            continue;
        }
        let (ya, yb) = (a[1].clamp(r.y0, r.y1), b[1].clamp(r.y0, r.y1));
        if ya == yb {
            continue;
        }
        let mean = if a[0] >= r.x1 && b[0] >= r.x1 {
            width
        } else {
            let x_at = |y: f64| a[0] + (y - a[1]) / (b[1] - a[1]) * (b[0] - a[0]);
            let (xa, xb) = (if ya == a[1] { a[0] } else { x_at(ya) }, if yb == b[1] { b[0] } else { x_at(yb) });
            let inside = |x: f64| x >= r.x0 && x <= r.x1;
            if inside(xa) && inside(xb) || (xb - xa).abs() < 1e-9 * width { (left_of(xa) + left_of(xb)) / 2.0 } else { (integral(xb) - integral(xa)) / (xb - xa) }
        };
        area += (yb - ya) * mean;
    }
    area
}

/// Cut a closed ring (first point repeated last) to a single half-plane
/// (`p[axis] >= bound` when `above`, else `p[axis] <= bound`).
/// Returns a closed ring, or empty when less than a triangle is left.
pub fn clip_ring_halfplane(ring: &[Pt], axis: usize, bound: f64, above: bool) -> Vec<Pt> {
    if ring.len() < 4 {
        return vec![];
    }
    let inside = |p: &Pt| if above { p[axis] >= bound } else { p[axis] <= bound };
    let mut all_in = true;
    let mut all_out = true;
    for p in &ring[..ring.len() - 1] {
        if inside(p) {
            all_out = false;
        } else {
            all_in = false;
        }
    }
    if all_out {
        return vec![];
    }
    if all_in {
        return ring.to_vec();
    }
    let src = &ring[..ring.len() - 1];
    let mut out = Vec::with_capacity(src.len() + 4);
    let mut prev = *src.last().unwrap();
    let mut pi = inside(&prev);
    for &cur in src {
        let ci = inside(&cur);
        if ci {
            if !pi {
                out.push(cross(prev, cur, axis, bound));
            }
            out.push(cur);
        } else if pi {
            out.push(cross(prev, cur, axis, bound));
        }
        prev = cur;
        pi = ci;
    }
    if out.len() < 3 {
        return vec![];
    }
    out.push(out[0]);
    out
}

/// Cut a closed ring (first point repeated last) to a rectangle (Sutherland-Hodgman).
/// Returns a closed ring, or nothing when less than a triangle is left.
pub fn clip_ring(ring: &[Pt], r: &Rect) -> Vec<Pt> {
    if ring.iter().all(|p| p[0] >= r.x0 && p[0] <= r.x1 && p[1] >= r.y0 && p[1] <= r.y1) {
        return ring.to_vec();
    }
    let mut pts: Vec<Pt> = ring[..ring.len().saturating_sub(1)].to_vec();
    // (axis, bound, keep when value >= bound)
    for (axis, bound, above) in [(0, r.x0, true), (0, r.x1, false), (1, r.y0, true), (1, r.y1, false)] {
        if pts.is_empty() {
            break;
        }
        let inside = |p: &Pt| if above { p[axis] >= bound } else { p[axis] <= bound };
        let mut out = Vec::with_capacity(pts.len() + 4);
        let mut prev = *pts.last().unwrap();
        for &cur in &pts {
            let (pi, ci) = (inside(&prev), inside(&cur));
            if ci {
                if !pi {
                    out.push(cross(prev, cur, axis, bound));
                }
                out.push(cur);
            } else if pi {
                out.push(cross(prev, cur, axis, bound));
            }
            prev = cur;
        }
        pts = out;
    }
    if pts.len() < 3 {
        return vec![];
    }
    pts.push(pts[0]);
    pts
}

fn cross(a: Pt, b: Pt, axis: usize, bound: f64) -> Pt {
    let t = (bound - a[axis]) / (b[axis] - a[axis]);
    let mut p = [a[0] + t * (b[0] - a[0]), a[1] + t * (b[1] - a[1])];
    p[axis] = bound;
    p
}

/// Cut a line to a rectangle (Liang-Barsky per segment); the pieces inside, in order.
pub fn clip_line(line: &[Pt], r: &Rect) -> Vec<Vec<Pt>> {
    let mut pieces: Vec<Vec<Pt>> = vec![];
    let mut cur: Vec<Pt> = vec![];
    for w in line.windows(2) {
        match clip_segment(w[0], w[1], r) {
            Some((a, b, cut_end)) => {
                if cur.last() != Some(&a) {
                    if cur.len() >= 2 {
                        pieces.push(std::mem::take(&mut cur));
                    }
                    cur.clear();
                    cur.push(a);
                }
                cur.push(b);
                if cut_end {
                    pieces.push(std::mem::take(&mut cur));
                }
            }
            None => {
                if cur.len() >= 2 {
                    pieces.push(std::mem::take(&mut cur));
                }
                cur.clear();
            }
        }
    }
    if cur.len() >= 2 {
        pieces.push(cur);
    }
    pieces
}

/// The part of segment a-b inside the rectangle, and whether its end was cut.
fn clip_segment(a: Pt, b: Pt, r: &Rect) -> Option<(Pt, Pt, bool)> {
    let (dx, dy) = (b[0] - a[0], b[1] - a[1]);
    let (mut t0, mut t1) = (0.0f64, 1.0f64);
    for (p, q) in [(-dx, a[0] - r.x0), (dx, r.x1 - a[0]), (-dy, a[1] - r.y0), (dy, r.y1 - a[1])] {
        if p == 0.0 {
            if q < 0.0 {
                return None;
            }
        } else {
            let t = q / p;
            if p < 0.0 {
                t0 = t0.max(t);
            } else {
                t1 = t1.min(t);
            }
        }
    }
    if t0 > t1 || (t0 == t1 && (dx != 0.0 || dy != 0.0)) {
        return None;
    }
    let at = |t: f64| {
        if t == 0.0 {
            a
        } else if t == 1.0 {
            b
        } else {
            [a[0] + t * dx, a[1] + t * dy]
        }
    };
    Some((at(t0), at(t1), t1 < 1.0))
}

/// Douglas-Peucker: drop points closer than `tol` to the line through their kept neighbours.
/// Keeps the first and the last point.
pub fn simplify(pts: &[Pt], tol: f64) -> Vec<Pt> {
    if pts.len() <= 2 {
        return pts.to_vec();
    }
    let n = pts.len();
    let tol2 = tol * tol;
    if n <= 64 {
        let mut keep = [false; 64];
        keep[0] = true;
        keep[n - 1] = true;
        let mut stack = [(0usize, 0usize); 64];
        stack[0] = (0, n - 1);
        let mut sp = 1usize;
        while sp > 0 {
            sp -= 1;
            let (i, j) = stack[sp];
            let (mut best, mut bd) = (0, tol2);
            for k in i + 1..j {
                let d = seg_dist2(pts[k], pts[i], pts[j]);
                if d > bd {
                    bd = d;
                    best = k;
                }
            }
            if best != 0 {
                keep[best] = true;
                stack[sp] = (i, best);
                stack[sp + 1] = (best, j);
                sp += 2;
            }
        }
        let mut out = Vec::with_capacity(n);
        for i in 0..n {
            if keep[i] {
                out.push(pts[i]);
            }
        }
        return out;
    }
    let mut keep = vec![false; n];
    keep[0] = true;
    keep[n - 1] = true;
    let mut stack = vec![(0usize, n - 1)];
    while let Some((i, j)) = stack.pop() {
        let (mut best, mut bd) = (0, tol2);
        for k in i + 1..j {
            let d = seg_dist2(pts[k], pts[i], pts[j]);
            if d > bd {
                bd = d;
                best = k;
            }
        }
        if best != 0 {
            keep[best] = true;
            stack.push((i, best));
            stack.push((best, j));
        }
    }
    pts.iter().zip(keep).filter(|(_, k)| *k).map(|(p, _)| *p).collect()
}

/// Scale `pts` by `s` and run Douglas-Peucker with tolerance `tol`, writing into `out` to avoid
/// per-zoom heap allocations on the hot tiling path.
pub fn simplify_scaled_into(pts: &[Pt], s: f64, tol: f64, out: &mut Vec<Pt>) {
    out.clear();
    let n = pts.len();
    if n <= 2 {
        out.extend(pts.iter().map(|p| [p[0] * s, p[1] * s]));
        return;
    }
    let tol2 = tol * tol;
    if n <= 64 {
        let mut buf = [[0.0f64; 2]; 64];
        for i in 0..n {
            buf[i] = [pts[i][0] * s, pts[i][1] * s];
        }
        let mut keep = [false; 64];
        keep[0] = true;
        keep[n - 1] = true;
        let mut stack = [(0usize, 0usize); 64];
        stack[0] = (0, n - 1);
        let mut sp = 1usize;
        while sp > 0 {
            sp -= 1;
            let (i, j) = stack[sp];
            let (mut best, mut bd) = (0, tol2);
            for k in i + 1..j {
                let d = seg_dist2(buf[k], buf[i], buf[j]);
                if d > bd {
                    bd = d;
                    best = k;
                }
            }
            if best != 0 {
                keep[best] = true;
                stack[sp] = (i, best);
                stack[sp + 1] = (best, j);
                sp += 2;
            }
        }
        for i in 0..n {
            if keep[i] {
                out.push(buf[i]);
            }
        }
        return;
    }
    let scaled: Vec<Pt> = pts.iter().map(|p| [p[0] * s, p[1] * s]).collect();
    out.extend(simplify(&scaled, tol));
}

/// Scale `pts` by `s` and run Douglas-Peucker with tolerance `tol`, avoiding an intermediate
/// heap allocation for small geometries (`pts.len() <= 64`).
pub fn simplify_scaled(pts: &[Pt], s: f64, tol: f64) -> Vec<Pt> {
    let mut out = Vec::with_capacity(pts.len());
    simplify_scaled_into(pts, s, tol, &mut out);
    out
}

/// Scale the closed ring `pts` by `s` and simplify it as Planetiler does a polygon's rings: by
/// Douglas-Peucker, but with the point farthest from the ring's first always kept, and one more
/// before it, so that a small ring becomes a triangle rather than nothing. `tol` of 0 takes out
/// only points exactly on a line.
pub fn simplify_ring_scaled_into(pts: &[Pt], s: f64, tol: f64, out: &mut Vec<Pt>) {
    out.clear();
    out.extend(pts.iter().map(|p| [p[0] * s, p[1] * s]));
    let n = out.len();
    if n <= 4 {
        return;
    }
    let mut small = [false; 64];
    let mut large = vec![];
    let keep: &mut [bool] = if n <= small.len() {
        &mut small[..n]
    } else {
        large.resize(n, false);
        &mut large
    };
    keep[0] = true;
    keep[n - 1] = true;
    // The farthest point between two, if farther than `min` (squared).
    let farthest = |i: usize, j: usize, min: f64| {
        let (mut best, mut bd) = (0, min);
        for k in i + 1..j {
            let d = seg_dist2(out[k], out[i], out[j]);
            if d > bd {
                bd = d;
                best = k;
            }
        }
        best
    };
    let mid = farthest(0, n - 1, -1.0);
    keep[mid] = true;
    let tol2 = tol * tol;
    if n <= 64 {
        let mut stack = [(0usize, 0usize); 64];
        let mut sp = 1usize;
        stack[0] = (mid, n - 1);
        if mid > 1 {
            let before = farthest(0, mid, -1.0);
            keep[before] = true;
            stack[sp] = (before, mid);
            stack[sp + 1] = (0, before);
            sp += 2;
        }
        while sp > 0 {
            sp -= 1;
            let (i, j) = stack[sp];
            let k = farthest(i, j, tol2);
            if k != 0 {
                keep[k] = true;
                stack[sp] = (k, j);
                stack[sp + 1] = (i, k);
                sp += 2;
            }
        }
    } else {
        let mut stack: Vec<(usize, usize)> = Vec::with_capacity(32);
        stack.push((mid, n - 1));
        if mid > 1 {
            let before = farthest(0, mid, -1.0);
            keep[before] = true;
            stack.push((before, mid));
            stack.push((0, before));
        }
        while let Some((i, j)) = stack.pop() {
            let k = farthest(i, j, tol2);
            if k != 0 {
                keep[k] = true;
                stack.push((k, j));
                stack.push((i, k));
            }
        }
    }
    let mut to = 0;
    for from in 0..n {
        if keep[from] {
            out[to] = out[from];
            to += 1;
        }
    }
    out.truncate(to);
}

/// [`simplify_ring_scaled_into`] a ring of its own.
pub fn simplify_ring_scaled(pts: &[Pt], s: f64, tol: f64) -> Vec<Pt> {
    let mut out = Vec::with_capacity(pts.len());
    simplify_ring_scaled_into(pts, s, tol, &mut out);
    out
}

/// How far down the zooms each point of a line or a ring is kept: simplified once, for all zooms.
///
/// Douglas-Peucker parts a line at the point farthest from its chord, whatever the tolerance: the
/// tolerance only says where it stops. So a point is kept at every tolerance smaller than the
/// distances of the points parted at on the way to it, itself included; `of` has the smallest of
/// them (squared, unscaled). Scales are powers of two, so that scaled distances compare as these
/// do and the result is that of [`simplify_scaled`] or [`simplify_ring_scaled`], to the last bit.
pub struct Levels {
    of: Vec<f64>,
}

thread_local! {
    static LEVEL_PARTS: RefCell<Vec<(usize, usize, f64)>> = const { RefCell::new(Vec::new()) };
}

impl Levels {
    /// For a line, at tolerances whose square over the square of their scale is `finest` or more.
    pub fn of_line(pts: &[Pt], finest: f64) -> Levels {
        let n = pts.len();
        if n <= 2 {
            return Levels { of: vec![f64::INFINITY; n] };
        }
        let mut of = vec![-1.0; n];
        of[0] = f64::INFINITY;
        of[n - 1] = f64::INFINITY;
        LEVEL_PARTS.with(|cell| {
            let mut parts = cell.borrow_mut();
            parts.clear();
            parts.push((0, n - 1, f64::INFINITY));
            Self::part_in(pts, finest, &mut of, &mut parts);
        });
        Levels { of }
    }

    /// For a closed ring, as [`Self::of_line`].
    pub fn of_ring(pts: &[Pt], finest: f64) -> Levels {
        let n = pts.len();
        if n <= 4 {
            return Levels { of: vec![f64::INFINITY; n] };
        }
        let mut of = vec![-1.0; n];
        let (mid, _) = farthest(pts, 0, n - 1, -1.0);
        for k in [0, mid, n - 1] {
            of[k] = f64::INFINITY;
        }
        LEVEL_PARTS.with(|cell| {
            let mut parts = cell.borrow_mut();
            parts.clear();
            parts.push((mid, n - 1, f64::INFINITY));
            if mid > 1 {
                let (before, _) = farthest(pts, 0, mid, -1.0);
                of[before] = f64::INFINITY;
                parts.push((before, mid, f64::INFINITY));
                parts.push((0, before, f64::INFINITY));
            }
            Self::part_in(pts, finest, &mut of, &mut parts);
        });
        Levels { of }
    }

    fn part_in(pts: &[Pt], finest: f64, of: &mut [f64], parts: &mut Vec<(usize, usize, f64)>) {
        while let Some((i, j, above)) = parts.pop() {
            let (k, d) = farthest(pts, i, j, finest);
            if k != 0 {
                let d = d.min(above);
                of[k] = d;
                parts.push((i, k, d));
                parts.push((k, j, d));
            }
        }
    }

    /// `pts` (those the levels are of) scaled by `s`, a power of two, and simplified with the
    /// tolerance `tol`.
    pub fn simplify_into(&self, pts: &[Pt], s: f64, tol: f64, out: &mut Vec<Pt>) {
        debug_assert_eq!(pts.len(), self.of.len());
        let min = tol * tol / (s * s);
        out.clear();
        out.extend(pts.iter().zip(&self.of).filter(|(_, d)| **d > min).map(|(p, _)| [p[0] * s, p[1] * s]));
    }
}

/// The point farthest from the chord between `i` and `j`, and its distance squared, if farther
/// than `min` (squared); else 0. The first of those as far.
fn farthest(pts: &[Pt], i: usize, j: usize, min: f64) -> (usize, f64) {
    let (a, b) = (pts[i], pts[j]);
    let (dx, dy) = (b[0] - a[0], b[1] - a[1]);
    let l2 = dx * dx + dy * dy;
    let (mut best, mut bd) = (0, min);
    if l2 == 0.0 {
        for (k, p) in pts[i + 1..j].iter().enumerate() {
            let (ex, ey) = (a[0] - p[0], a[1] - p[1]);
            let d = ex * ex + ey * ey;
            if d > bd {
                bd = d;
                best = i + 1 + k;
            }
        }
    } else {
        for (k, p) in pts[i + 1..j].iter().enumerate() {
            let t = (((p[0] - a[0]) * dx + (p[1] - a[1]) * dy) / l2).clamp(0.0, 1.0);
            let (ex, ey) = (a[0] + t * dx - p[0], a[1] + t * dy - p[1]);
            let d = ex * ex + ey * ey;
            if d > bd {
                bd = d;
                best = i + 1 + k;
            }
        }
    }
    (best, bd)
}

fn seg_dist2(p: Pt, a: Pt, b: Pt) -> f64 {
    let (dx, dy) = (b[0] - a[0], b[1] - a[1]);
    let l2 = dx * dx + dy * dy;
    let t = if l2 == 0.0 { 0.0 } else { (((p[0] - a[0]) * dx + (p[1] - a[1]) * dy) / l2).clamp(0.0, 1.0) };
    let (ex, ey) = (a[0] + t * dx - p[0], a[1] + t * dy - p[1]);
    ex * ex + ey * ey
}

/// A polygon (counter-clockwise outer ring, clockwise holes, rings closed) cut to a rectangle, as
/// polygons. Every ring is cut into the chains that run inside the rectangle, each from its edge to
/// its edge; stretches along the edge are dropped. The chains are then closed along the edge
/// counter-clockwise (coast::land), so a polygon that leaves through an edge and comes back through
/// it becomes separate pieces, never a ring that runs along the edge and back (a zero-width bridge).
pub fn clip_polygon(outer: &[Pt], holes: &[Vec<Pt>], r: &Rect) -> Vec<Polygon> {
    let small = (r.x1 - r.x0).max(r.y1 - r.y0) / 1024.0;
    clip_polygon_with_tol(outer, holes, r, small)
}

/// Same as [`clip_polygon`], with an explicit needle-filter threshold `small`.
/// Used by recursive subdivision so intermediate multi-tile strips keep single-tile precision.
///
/// The chains know how the rings run inside the rectangle, but not how often they go round it as a
/// whole. Of rings that touch or cross themselves or each other the closing can take the wrong side
/// (every point is then off by the same number of turns, and the area by that many rectangles),
/// [`contains`] takes a rectangle gone round twice for one outside, and a ring inside that has its
/// first point in no piece is left out. All of it shows in the area: it has to be the one the rings
/// have in the rectangle, but for the needles left out. Where it is not, the rings are cut one by one.
pub fn clip_polygon_with_tol(outer: &[Pt], holes: &[Vec<Pt>], r: &Rect, small: f64) -> Vec<Polygon> {
    let out = clip_polygon_chains(outer, holes, r, small);
    let area_of = |o: &[Pt], hs: &[Vec<Pt>]| area_within(o, r) + hs.iter().map(|h| area_within(h, r)).sum::<f64>();
    let got: f64 = out.iter().map(|(o, hs)| area_of(o, hs)).sum();
    let needles = 16.0 * small * small + 1e-7 * (r.x1 - r.x0) * (r.y1 - r.y0);
    if (got - area_of(outer, holes)).abs() <= needles {
        return out;
    }
    clip_polygon_by_rings(outer, holes, r).into_iter().collect()
}

/// Whether a hole has a point inside the outline or on it, whichever way either crosses itself.
fn reaches_into(hole: &[Pt], outer: &[Pt]) -> bool {
    let Some(b) = ring_bbox(hole) else { return false };
    let side = |a: Pt, b: Pt, p: Pt| (b[0] - a[0]) * (p[1] - a[1]) - (b[1] - a[1]) * (p[0] - a[0]);
    goes_round(outer, hole[0]) != 0
        || outer.windows(2).any(|w| {
            let (c, d) = (w[0], w[1]);
            rects_overlap(&Rect { x0: c[0].min(d[0]), y0: c[1].min(d[1]), x1: c[0].max(d[0]), y1: c[1].max(d[1]) }, &b)
                && hole.windows(2).any(|v| {
                    let (p, q) = (v[0], v[1]);
                    side(c, d, p) * side(c, d, q) <= 0.0 && side(p, q, c) * side(p, q, d) <= 0.0
                })
        })
}

/// A polygon cut to a rectangle ring by ring (Sutherland-Hodgman): one polygon, whose rings may run
/// along the rectangle's edge and back (zero-width bridges), and go round every point inside as often
/// as before.
pub fn clip_polygon_by_rings(outer: &[Pt], holes: &[Vec<Pt>], r: &Rect) -> Option<Polygon> {
    let o = clip_ring(outer, r);
    if o.is_empty() {
        return None;
    }
    let holes = holes.iter().map(|h| clip_ring(h, r)).filter(|h| !h.is_empty() && reaches_into(h, &o)).map(|h| orient(h, false)).collect();
    Some((orient(o, true), holes))
}

fn ring_bbox(ring: &[Pt]) -> Option<Rect> {
    let first = ring.first()?;
    let mut b = Rect { x0: first[0], y0: first[1], x1: first[0], y1: first[1] };
    for p in &ring[1..] {
        b.x0 = b.x0.min(p[0]);
        b.y0 = b.y0.min(p[1]);
        b.x1 = b.x1.max(p[0]);
        b.y1 = b.y1.max(p[1]);
    }
    Some(b)
}

fn rects_overlap(a: &Rect, b: &Rect) -> bool {
    a.x0 <= b.x1 && a.x1 >= b.x0 && a.y0 <= b.y1 && a.y1 >= b.y0
}

fn point_in_rect(p: Pt, r: &Rect) -> bool {
    p[0] >= r.x0 && p[0] <= r.x1 && p[1] >= r.y0 && p[1] <= r.y1
}

fn clip_polygon_chains(outer: &[Pt], holes: &[Vec<Pt>], r: &Rect, small: f64) -> Vec<Polygon> {
    let mut open: Vec<Vec<Pt>> = vec![];
    let mut closed: Vec<Vec<Pt>> = vec![];
    let (o, c) = inside_chains(outer, r);
    open.extend(o);
    closed.extend(c);
    let mut hole_bboxes: Vec<Option<Rect>> = Vec::with_capacity(holes.len());
    for h in holes {
        let hb = ring_bbox(h);
        if hb.as_ref().is_some_and(|b| rects_overlap(b, r)) {
            let (o, c) = inside_chains(h, r);
            open.extend(o);
            closed.extend(c);
        }
        hole_bboxes.push(hb);
    }
    // A chain within a few pixels (small) is noise: a needle whose way in and way
    // out cross (simplified rings do that), so which way it turns says nothing. Closed along the edge
    // it could go the long way round the rectangle and fill it. Without it the rest decides, or the
    // probe below. What is lost is a few square pixels.
    // So is a chain that leaves through the edge next to where it came in and encloses next to
    // nothing on the way: a needle that goes back the way it came. (A straight chain across the
    // rectangle encloses nothing with its chord either, but its ends are far apart.)
    open.retain(|c| {
        let b = c.iter().fold([f64::MAX, f64::MAX, f64::MIN, f64::MIN], |b, p| [b[0].min(p[0]), b[1].min(p[1]), b[2].max(p[0]), b[3].max(p[1])]);
        let mut closed_by_chord = c.clone();
        closed_by_chord.push(c[0]);
        let (a, z) = (c[0], c[c.len() - 1]);
        let needle = (z[0] - a[0]).hypot(z[1] - a[1]) <= small && signed_area(&closed_by_chord).abs() <= small * small * 4.0;
        (b[2] - b[0]).hypot(b[3] - b[1]) > small && !needle
    });
    if open.is_empty() {
        // No ring crosses the edge: the rectangle is all inside the polygon or all outside it, but
        // for the rings that lie in it.
        let probe = [r.x0 + 0.3137 * (r.x1 - r.x0), r.y0 + 1e-6 * (r.y1 - r.y0)];
        let covered = contains(outer, probe) && !holes.iter().zip(&hole_bboxes).any(|(h, hb)| hb.as_ref().is_some_and(|b| point_in_rect(probe, b)) && contains(h, probe));
        if covered {
            let box_ring = vec![[r.x0, r.y0], [r.x1, r.y0], [r.x1, r.y1], [r.x0, r.y1], [r.x0, r.y0]];
            // A ring of the polygon inside a covered rectangle can only be a hole.
            let hs = closed.into_iter().filter(|c| signed_area(c) < 0.0).collect();
            return vec![(box_ring, hs)];
        }
        if closed.is_empty() {
            return vec![];
        }
    }
    let mut chains = open;
    chains.extend(closed);
    crate::coast::land(chains, r)
}

fn on_edge(p: Pt, r: &Rect) -> bool {
    p[0] == r.x0 || p[0] == r.x1 || p[1] == r.y0 || p[1] == r.y1
}

/// The parts of a closed ring inside the rectangle: open chains from edge to edge, and the ring
/// itself, closed, when it never meets the edge.
fn inside_chains(ring: &[Pt], r: &Rect) -> (Vec<Vec<Pt>>, Vec<Vec<Pt>>) {
    if ring.len() < 4 {
        return (vec![], vec![]);
    }
    let mut chains: Vec<Vec<Pt>> = vec![];
    let mut cur: Vec<Pt> = vec![];
    let mut first_open: Option<usize> = None; // the chain that the ring's start lies in, if any
    let mut touched = false;
    for (i, w) in ring.windows(2).enumerate() {
        let (a, b) = (w[0], w[1]);
        // Most segments of a polygon over many tiles miss this one: compare before dividing.
        if (a[0] < r.x0 && b[0] < r.x0) || (a[0] > r.x1 && b[0] > r.x1) || (a[1] < r.y0 && b[1] < r.y0) || (a[1] > r.y1 && b[1] > r.y1) {
            continue;
        }
        let Some((s, e)) = clip_segment_closed(a, b, r) else {
            continue;
        };
        let (s_on, e_on) = (on_edge(s, r), on_edge(e, r));
        // Along the edge: dropped (closing along the edge puts back what is inside).
        let same_side = (s[0] == e[0] && (s[0] == r.x0 || s[0] == r.x1)) || (s[1] == e[1] && (s[1] == r.y0 || s[1] == r.y1));
        if s_on && e_on && same_side {
            touched = true;
            continue;
        }
        if s_on {
            touched = true;
            if cur.len() >= 2 {
                chains.push(std::mem::take(&mut cur));
            }
            cur = vec![s];
        } else if cur.is_empty() {
            // Starts inside: only the ring's first segment can (the rest follow on).
            if i == 0 {
                first_open = Some(chains.len());
            }
            cur.push(s);
        }
        cur.push(e);
        if e_on {
            touched = true;
            if cur.len() >= 2 {
                chains.push(std::mem::take(&mut cur));
            }
            cur = vec![];
        }
    }
    if !touched {
        // Never met the edge: inside whole, or outside whole (then no segment survived clipping).
        return if cur.len() >= 4 { (vec![], vec![cur]) } else { (vec![], vec![]) };
    }
    if cur.len() >= 2 {
        // Runs on past the ring's end into its start: join with the chain that began there.
        match first_open {
            Some(k) if k < chains.len() => {
                let head = chains.remove(k);
                cur.extend_from_slice(&head[1..]);
                chains.push(cur);
            }
            _ => chains.push(cur),
        }
    }
    (chains.into_iter().filter(|c| c.len() >= 2).collect(), vec![])
}

/// The part of segment a-b inside the closed rectangle (Liang-Barsky), with points on the edge set
/// exactly onto it. None when nothing, or a single point, is inside.
fn clip_segment_closed(a: Pt, b: Pt, r: &Rect) -> Option<(Pt, Pt)> {
    let (dx, dy) = (b[0] - a[0], b[1] - a[1]);
    let (mut t0, mut t1) = (0.0f64, 1.0f64);
    for (p, q) in [(-dx, a[0] - r.x0), (dx, r.x1 - a[0]), (-dy, a[1] - r.y0), (dy, r.y1 - a[1])] {
        if p == 0.0 {
            if q < 0.0 {
                return None;
            }
        } else {
            let t = q / p;
            if p < 0.0 { t0 = t0.max(t) } else { t1 = t1.min(t) }
        }
    }
    if t0 >= t1 {
        return None;
    }
    let at = |t: f64| -> Pt {
        if t == 0.0 {
            return a;
        }
        if t == 1.0 {
            return b;
        }
        let mut p = [a[0] + t * dx, a[1] + t * dy];
        // onto the edge it was cut at
        for (v, lo, hi) in [(0, r.x0, r.x1), (1, r.y0, r.y1)] {
            if (p[v] - lo).abs() < 1e-9 * (hi - lo) {
                p[v] = lo
            }
            if (p[v] - hi).abs() < 1e-9 * (hi - lo) {
                p[v] = hi
            }
        }
        p
    };
    Some((at(t0), at(t1)))
}

/// Join way pieces end to end into closed rings. None if a ring cannot be closed.
pub fn assemble(parts: Vec<Vec<Pt>>) -> Option<Vec<Vec<Pt>>> {
    join_rings(parts, false)
}

/// Join way pieces end to end into closed rings, leaving out the chains that do not close, as
/// Planetiler builds multipolygons (`OsmMultipolygon`: "discard unclosed rings"), as of an
/// extract that holds some of a relation's ways.
pub fn assemble_closed(parts: Vec<Vec<Pt>>) -> Vec<Vec<Pt>> {
    join_rings(parts, true).unwrap_or_default()
}

fn join_rings(parts: Vec<Vec<Pt>>, drop_open: bool) -> Option<Vec<Vec<Pt>>> {
    let key = |p: &Pt| (p[0].to_bits(), p[1].to_bits());
    let mut parts: Vec<Option<Vec<Pt>>> = parts.into_iter().map(Some).collect();
    let mut by_end: HashMap<(u64, u64), Vec<usize>> = HashMap::with_capacity(parts.len() * 2);
    for (i, p) in parts.iter().enumerate() {
        let p = p.as_ref().unwrap();
        if let (Some(a), Some(b)) = (p.first(), p.last()) {
            by_end.entry(key(a)).or_default().push(i);
            let kb = key(b);
            if kb != key(a) {
                by_end.entry(kb).or_default().push(i);
            }
        }
    }
    let mut rings = vec![];
    'ring: for i in (0..parts.len()).rev() {
        let Some(mut ring) = parts[i].take() else { continue };
        while ring.first() != ring.last() {
            let end = *ring.last()?;
            let Some(j) = by_end.get(&key(&end)).and_then(|v| v.iter().copied().find(|&j| parts[j].is_some())) else {
                if drop_open {
                    continue 'ring;
                }
                return None;
            };
            let mut next = parts[j].take().unwrap();
            if next.first() != Some(&end) {
                next.reverse();
            }
            ring.extend_from_slice(&next[1..]);
        }
        if ring.len() >= 4 {
            rings.push(ring);
        }
    }
    Some(rings)
}

/// Flat Y-band spatial index for fast exact point-in-ring tests on large polygons.
pub struct RingIndex {
    bb: Rect,
    y0: f64,
    inv_dy: f64,
    /// CSR offsets per Y-band (`nbands + 1` entries); empty when the ring is small enough for direct scan.
    offsets: Vec<u32>,
    /// Edge start indices into the ring (`ring[e] -> ring[e + 1]`).
    edges: Vec<u32>,
}

impl RingIndex {
    pub fn build(ring: &[Pt]) -> Self {
        let mut bb = Rect { x0: f64::MAX, y0: f64::MAX, x1: f64::MIN, y1: f64::MIN };
        for p in ring {
            bb.x0 = bb.x0.min(p[0]);
            bb.y0 = bb.y0.min(p[1]);
            bb.x1 = bb.x1.max(p[0]);
            bb.y1 = bb.y1.max(p[1]);
        }
        let n_edges = ring.len().saturating_sub(1);
        if n_edges < 256 || bb.y1 <= bb.y0 {
            return Self { bb, y0: bb.y0, inv_dy: 0.0, offsets: Vec::new(), edges: Vec::new() };
        }
        let nbands = (n_edges / 16).clamp(64, 4096);
        let inv_dy = nbands as f64 / (bb.y1 - bb.y0);
        let band_of = |y: f64| -> usize { (((y - bb.y0) * inv_dy).floor() as isize).clamp(0, nbands as isize - 1) as usize };
        let mut counts = vec![0u32; nbands];
        for i in 0..n_edges {
            let (ay, by) = (ring[i][1], ring[i + 1][1]);
            if ay == by {
                continue;
            }
            let (ymin, ymax) = if ay < by { (ay, by) } else { (by, ay) };
            let b0 = band_of(ymin);
            let b1 = band_of(ymax);
            for c in &mut counts[b0..=b1] {
                *c += 1;
            }
        }
        let mut offsets = Vec::with_capacity(nbands + 1);
        let mut total = 0u32;
        offsets.push(0);
        for c in &counts {
            total += *c;
            offsets.push(total);
        }
        let mut edges = vec![0u32; total as usize];
        let mut write_pos = offsets[..nbands].to_vec();
        for i in 0..n_edges {
            let (ay, by) = (ring[i][1], ring[i + 1][1]);
            if ay == by {
                continue;
            }
            let (ymin, ymax) = if ay < by { (ay, by) } else { (by, ay) };
            let b0 = band_of(ymin);
            let b1 = band_of(ymax);
            let idx = i as u32;
            for b in b0..=b1 {
                let pos = write_pos[b] as usize;
                edges[pos] = idx;
                write_pos[b] += 1;
            }
        }
        Self { bb, y0: bb.y0, inv_dy, offsets, edges }
    }

    #[inline]
    pub fn contains(&self, ring: &[Pt], p: Pt) -> bool {
        if p[0] < self.bb.x0 || p[0] > self.bb.x1 || p[1] < self.bb.y0 || p[1] > self.bb.y1 {
            return false;
        }
        if self.offsets.is_empty() {
            return contains(ring, p);
        }
        let nbands = self.offsets.len() - 1;
        let band = (((p[1] - self.y0) * self.inv_dy).floor() as isize).clamp(0, nbands as isize - 1) as usize;
        let start = self.offsets[band] as usize;
        let end = self.offsets[band + 1] as usize;
        let mut inside = false;
        for &ei in &self.edges[start..end] {
            let i = ei as usize;
            let a = ring[i];
            let b = ring[i + 1];
            if (a[1] > p[1]) != (b[1] > p[1]) && p[0] < a[0] + (p[1] - a[1]) / (b[1] - a[1]) * (b[0] - a[0]) {
                inside = !inside;
            }
        }
        inside
    }
}

/// Closed rings made polygons as Planetiler's `OsmMultipolygon` makes them, whatever the members'
/// roles: largest first, each ring's parent the smallest ring holding it, rings at odd depth
/// holes and at even depth shells again. Shells are counter-clockwise, holes clockwise; the
/// largest shell comes first.
pub fn group_rings(rings: Vec<Vec<Pt>>) -> Vec<Polygon> {
    let mut rings: Vec<(f64, Rect, Vec<Pt>)> = rings.into_iter().filter(|r| r.len() >= 4).filter_map(|r| Some((signed_area(&r).abs(), ring_bbox(&r)?, r))).collect();
    if rings.len() <= 1 {
        return rings.into_iter().map(|(_, _, r)| (orient(r, true), vec![])).collect();
    }
    rings.sort_by(|a, b| b.0.total_cmp(&a.0));
    let n = rings.len();
    let key = |p: &Pt| (p[0].to_bits(), p[1].to_bits());
    // Lazily cached spatial index + vertex set per candidate parent ring `i`, built at most once.
    let mut cache: Vec<Option<(RingIndex, std::collections::HashSet<(u64, u64)>)>> = (0..n).map(|_| None).collect();
    let mut parent: Vec<Option<usize>> = vec![None; n];
    for j in 1..n {
        let bj = rings[j].1;
        // A corner may lie on the other ring, which is neither in nor out: a point within ring `j`
        // says on which side it is. All of it has to be in, though (JTS's `contains`, that Planetiler
        // asks): a ring that sticks out is a polygon of its own.
        // (By its corners: where only an edge of it leaves and comes back, it is still taken for in.)
        let mut within = None;
        // Search from smallest larger ring downward so the first containing parent is the smallest.
        for i in (0..j).rev() {
            let bi = rings[i].1;
            if bj.x0 < bi.x0 || bj.x1 > bi.x1 || bj.y0 < bi.y0 || bj.y1 > bi.y1 {
                continue;
            }
            let p = *within.get_or_insert_with(|| surface_point(&rings[j].2, &[]));
            let ri = &rings[i].2;
            let (idx, shared) = cache[i].get_or_insert_with(|| (RingIndex::build(ri), ri.iter().map(key).collect()));
            let holds = idx.contains(ri, p) && rings[j].2.iter().all(|q| shared.contains(&key(q)) || idx.contains(ri, *q) || on_ring(ri, *q));
            if holds {
                parent[j] = Some(i);
                break;
            }
        }
    }
    let depth = |mut i: usize| {
        let mut d = 1;
        while let Some(p) = parent[i] {
            d += 1;
            i = p;
        }
        d
    };
    let shell: Vec<bool> = (0..n).map(|i| depth(i) % 2 == 1).collect();
    let mut index = vec![usize::MAX; n];
    let mut out: Vec<Polygon> = vec![];
    for (i, (_, _, r)) in rings.into_iter().enumerate() {
        if shell[i] {
            index[i] = out.len();
            out.push((orient(r, true), vec![]));
        } else if let Some(p) = parent[i] {
            out[index[p]].1.push(orient(r, false));
        }
    }
    out
}

/// Whether a point lies on a ring, exactly.
fn on_ring(ring: &[Pt], p: Pt) -> bool {
    ring.windows(2).any(|w| {
        let (a, b) = (w[0], w[1]);
        (b[0] - a[0]) * (p[1] - a[1]) == (b[1] - a[1]) * (p[0] - a[0]) && point_in_rect(p, &Rect { x0: a[0].min(b[0]), y0: a[1].min(b[1]), x1: a[0].max(b[0]), y1: a[1].max(b[1]) })
    })
}

/// A ring turned counter-clockwise (or clockwise).
fn orient(mut r: Vec<Pt>, ccw: bool) -> Vec<Pt> {
    if (signed_area(&r) > 0.0) != ccw {
        r.reverse();
    }
    r
}

/// Join line pieces end to end where they meet: the closed rings, and the chains left open.
pub fn assemble_open(parts: Vec<Vec<Pt>>) -> (Vec<Vec<Pt>>, Vec<Vec<Pt>>) {
    let key = |p: &Pt| (p[0].to_bits(), p[1].to_bits());
    let mut parts: Vec<Option<Vec<Pt>>> = parts.into_iter().filter(|p| p.len() >= 2).map(Some).collect();
    let mut by_start: HashMap<(u64, u64), Vec<usize>> = HashMap::with_capacity(parts.len());
    let mut by_end: HashMap<(u64, u64), Vec<usize>> = HashMap::with_capacity(parts.len());
    for (i, p) in parts.iter().enumerate() {
        let p = p.as_ref().unwrap();
        by_start.entry(key(&p[0])).or_default().push(i);
        by_end.entry(key(p.last().unwrap())).or_default().push(i);
    }
    let (mut closed, mut open) = (vec![], vec![]);
    for i in 0..parts.len() {
        let Some(mut chain) = parts[i].take() else { continue };
        // Extend forwards.
        loop {
            if chain.first() == chain.last() && chain.len() >= 4 {
                break;
            }
            let end = key(chain.last().unwrap());
            let Some(j) = by_start.get(&end).and_then(|v| v.iter().copied().find(|&j| parts[j].is_some())) else { break };
            let next = parts[j].take().unwrap();
            chain.extend_from_slice(&next[1..]);
        }
        if chain.first() == chain.last() && chain.len() >= 4 {
            closed.push(chain);
            continue;
        }
        // Extend backwards: a piece that ends where this one starts.
        loop {
            let start = key(&chain[0]);
            let Some(j) = by_end.get(&start).and_then(|v| v.iter().copied().find(|&j| parts[j].is_some())) else { break };
            let mut prev = parts[j].take().unwrap();
            prev.extend_from_slice(&chain[1..]);
            chain = prev;
            if chain.first() == chain.last() {
                break;
            }
        }
        if chain.first() == chain.last() && chain.len() >= 4 { closed.push(chain) } else { open.push(chain) }
    }
    (closed, open)
}

/// How often a closed ring goes round a point, to the left.
pub fn goes_round(ring: &[Pt], p: Pt) -> i32 {
    ring.windows(2)
        .map(|w| {
            let (a, b) = (w[0], w[1]);
            let left = || (b[0] - a[0]) * (p[1] - a[1]) - (b[1] - a[1]) * (p[0] - a[0]);
            if a[1] <= p[1] && p[1] < b[1] {
                (left() > 0.0) as i32
            } else if b[1] <= p[1] && p[1] < a[1] {
                -((left() < 0.0) as i32)
            } else {
                0
            }
        })
        .sum()
}

/// Even-odd point in ring.
pub fn contains(ring: &[Pt], p: Pt) -> bool {
    let mut inside = false;
    for w in ring.windows(2) {
        let (a, b) = (w[0], w[1]);
        if (a[1] > p[1]) != (b[1] > p[1]) && p[0] < a[0] + (p[1] - a[1]) / (b[1] - a[1]) * (b[0] - a[0]) {
            inside = !inside;
        }
    }
    inside
}

/// The centroid of polygons (holes subtracted), weighted by area; the first point if they have
/// none.
pub fn centroid(polys: &[Polygon]) -> Pt {
    let (mut a, mut cx, mut cy) = (0.0, 0.0, 0.0);
    let mut add = |r: &[Pt], sign: f64| {
        // Each ring counted by its own area, outers positive and holes negative, whatever their turn.
        let ra = signed_area(r);
        let s = sign * ra.signum();
        for w in r.windows(2) {
            let cross = w[0][0] * w[1][1] - w[1][0] * w[0][1];
            cx += s * (w[0][0] + w[1][0]) * cross;
            cy += s * (w[0][1] + w[1][1]) * cross;
        }
        a += sign * ra.abs();
    };
    for (o, hs) in polys {
        add(o, 1.0);
        for h in hs {
            add(h, -1.0);
        }
    }
    if a.abs() < 1e-300 {
        return polys.first().map(|p| p.0[0]).unwrap_or([0.0, 0.0]);
    }
    [cx / (6.0 * a), cy / (6.0 * a)]
}

/// A point inside the largest of the polygons: the middle of the widest stretch of it along the
/// horizontal line half way up its bounding box (as JTS's interior point does).
pub fn point_on_surface(polys: &[Polygon]) -> Pt {
    let net = |(o, hs): &Polygon| signed_area(o).abs() - hs.iter().map(|h| signed_area(h).abs()).sum::<f64>();
    let Some(p) = polys.iter().max_by(|a, b| net(a).total_cmp(&net(b))) else { return [0.0, 0.0] };
    surface_point(&p.0, &p.1)
}

fn surface_point(o: &[Pt], hs: &[Vec<Pt>]) -> Pt {
    let (y0, y1) = o.iter().fold((f64::MAX, f64::MIN), |(a, b), q| (a.min(q[1]), b.max(q[1])));
    if !y0.is_finite() || !y1.is_finite() || y1 <= y0 {
        return o[0];
    }
    let mut y = (y0 + y1) / 2.0;
    // Off any vertex, so that each crossing is counted once.
    let all = || std::iter::once(o).chain(hs.iter().map(Vec::as_slice)).flat_map(|r| r.iter());
    let mut eps = ((y1 - y0) * 1e-9).max(y.abs() * f64::EPSILON * 4.0).max(f64::MIN_POSITIVE);
    while all().any(|q| q[1] == y) {
        let next = y + eps;
        if next >= y1 || next == y {
            return o[0];
        }
        y = next;
        eps *= 2.0;
    }
    let mut xs: Vec<f64> = vec![];
    for r in std::iter::once(o).chain(hs.iter().map(Vec::as_slice)) {
        for w in r.windows(2) {
            let (a, b) = (w[0], w[1]);
            if (a[1] < y) != (b[1] < y) {
                xs.push(a[0] + (y - a[1]) / (b[1] - a[1]) * (b[0] - a[0]));
            }
        }
    }
    xs.sort_by(f64::total_cmp);
    let best = xs.chunks_exact(2).max_by(|a, b| (a[1] - a[0]).total_cmp(&(b[1] - b[0])));
    match best {
        Some(s) => [(s[0] + s[1]) / 2.0, y],
        None => o[0],
    }
}

/// The centroid of a single convex polygon without holes, else [`point_on_surface`].
pub fn centroid_if_convex(polys: &[Polygon]) -> Pt {
    if let [(o, hs)] = polys
        && hs.is_empty()
        && convex(o)
    {
        return centroid(polys);
    }
    point_on_surface(polys)
}

/// Whether a closed ring turns one way only.
fn convex(r: &[Pt]) -> bool {
    let n = r.len().saturating_sub(1);
    if n < 3 {
        return false;
    }
    let mut sign = 0.0;
    for i in 0..n {
        let (a, b, c) = (r[i], r[(i + 1) % n], r[(i + 2) % n]);
        let cross = (b[0] - a[0]) * (c[1] - b[1]) - (b[1] - a[1]) * (c[0] - b[0]);
        if cross != 0.0 {
            if sign != 0.0 && cross.signum() != sign {
                return false;
            }
            sign = cross.signum();
        }
    }
    true
}

/// A single polygon's area on a sphere of radius `radius_m` (metres) in m², from rings of
/// longitude/latitude in degrees, holes subtracted.
pub fn spherical_area_m2_with_radius(outer: &[[f64; 2]], holes: &[Vec<[f64; 2]>], radius_m: f64) -> f64 {
    let ring = |r: &[[f64; 2]]| -> f64 {
        let mut s = 0.0;
        for w in r.windows(2) {
            let (l1, p1) = (w[0][0].to_radians(), w[0][1].to_radians());
            let (l2, p2) = (w[1][0].to_radians(), w[1][1].to_radians());
            s += (l2 - l1) * (p1.sin() + p2.sin()) / 2.0;
        }
        (s * radius_m * radius_m).abs()
    };
    ring(outer) - holes.iter().map(|h| ring(h)).sum::<f64>()
}

/// Polygons' total area on a sphere of radius `radius_m` (metres) in m².
pub fn area_m2_with_radius(polys: &[(Vec<[f64; 2]>, Vec<Vec<[f64; 2]>>)], radius_m: f64) -> f64 {
    polys.iter().map(|(o, hs)| spherical_area_m2_with_radius(o, hs, radius_m)).sum()
}

/// Polygons' total area in m² using Planetiler's rounded Earth mean radius (6,371,008.8 m).
/// For arbitrary celestial bodies, use [`area_m2_with_radius`] or
/// [`ReferenceBody::polygon_area_m2`](crate::core::body::ReferenceBody::polygon_area_m2).
pub fn area_m2(polys: &[(Vec<[f64; 2]>, Vec<Vec<[f64; 2]>>)]) -> f64 {
    area_m2_with_radius(polys, 6_371_008.8)
}

/// Longitude/latitude to Web Mercator, the world being 1 by 1.
fn merc(p: &[f64; 2]) -> [f64; 2] {
    let lat = p[1].clamp(-85.051_128_78, 85.051_128_78).to_radians();
    [p[0] / 360.0 + 0.5, 0.5 - (std::f64::consts::FRAC_PI_4 + lat / 2.0).tan().ln() / (2.0 * std::f64::consts::PI)]
}

/// The area of the box of polygons' outer rings in Web Mercator, the world being 1 by 1.
pub fn bbox_area_world(polys: &[(Vec<[f64; 2]>, Vec<Vec<[f64; 2]>>)]) -> f64 {
    let pts = polys.iter().flat_map(|(o, _)| o.iter()).map(merc);
    let (mut x0, mut y0, mut x1, mut y1) = (f64::MAX, f64::MAX, f64::MIN, f64::MIN);
    for [x, y] in pts {
        (x0, y0, x1, y1) = (x0.min(x), y0.min(y), x1.max(x), y1.max(y));
    }
    if x0 > x1 { 0.0 } else { (x1 - x0) * (y1 - y0) }
}

/// A line's length in Web Mercator with the world a 1 by 1 square, from longitude/latitude in
/// degrees.
pub fn length_world(pts: &[[f64; 2]]) -> f64 {
    pts.windows(2)
        .map(|w| {
            let (a, b) = (merc(&w[0]), merc(&w[1]));
            (a[0] - b[0]).hypot(a[1] - b[1])
        })
        .sum()
}

/// A polygon's area in Web Mercator with the world a 1 by 1 square (as Planetiler's
/// `SourceFeature.area()`), from rings of longitude/latitude in degrees, holes subtracted.
pub fn area_world(polys: &[(Vec<[f64; 2]>, Vec<Vec<[f64; 2]>>)]) -> f64 {
    let ring = |r: &[[f64; 2]]| -> f64 {
        let pts: Vec<[f64; 2]> = r.iter().map(merc).collect();
        (pts.windows(2).map(|w| w[0][0] * w[1][1] - w[1][0] * w[0][1]).sum::<f64>() / 2.0).abs()
    };
    polys.iter().map(|(o, hs)| ring(o) - hs.iter().map(|h| ring(h)).sum::<f64>()).sum()
}
