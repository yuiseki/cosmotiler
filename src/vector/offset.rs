//! What closed rings go round, as outlines that do not cross: the union of polygons, and rings moved
//! sideways, grown or shrunk back, with mitred corners.
//!
//! i_overlay finds the like for any set of rings by splitting all edges where they meet and filling
//! anew. Where only an outline is wanted there is a shorter way ([`Rings::trace`]):
//!
//! - Every edge has what lies on its left gone round once more, to the left, than what lies on its
//!   right. Along a ring that number changes only where another edge crosses: by one less if that
//!   goes to the left, by one more if it goes to the right. At the lowest point of a ring it is
//!   what the other rings make it; so going round once tells it everywhere, and with it which
//!   stretches are on the outline: those with what is covered on one side only.
//! - Where another edge crosses the outline, the outline goes on along that one, whichever way it
//!   goes: ahead, both sides are covered or neither is.
//!
//! No point is on an edge of others, and no two edges lie on each other: where they do, they are
//! told apart as if every point were moved a little, each by its place among all ([`turn`]).
//!
//! What a ring offset by a distance covers is what its moved edges, joined at the corners, go round
//! to the left (a hole's, clockwise: do not go round to the right).

use std::cell::RefCell;

use i_overlay::i_float::int::point::IntPoint;

type Q = IntPoint<i32>;

/// JTS's default mitre limit is 5: `1 / cos(turn/2) <= 5` <=> `1 + cos(turn) >= 2/25 = 0.08`.
const MIN_MITER_DENOM: f64 = 0.08;
/// The cotangent of half the sharpest angle of a mitre, whose sine is 1/5.
const MITER_LIMIT_COT: f64 = 4.898_979_485_566_356;

#[derive(Clone, Copy)]
struct Edge {
    b: Q,
    ux: f64,
    uy: f64,
    a_top: Q,
    b_top: Q,
}

/// An edge of a ring, by the number of its first point, and its box.
#[derive(Clone, Copy)]
struct Span {
    x0: i32,
    x1: i32,
    y0: i32,
    y1: i32,
    i: u32,
    j: u32,
}

/// Where an edge meets another.
#[derive(Clone, Copy)]
struct Meet {
    edge: u32,
    /// How far along the edge.
    along: f64,
    at: Q,
    /// Whether the other goes to the left of this one.
    to_left: bool,
    /// The number of the meeting: both edges have one of it.
    pair: u32,
}

/// Closed rings, one after another, without their first points again.
#[derive(Default, Clone, Debug)]
pub struct Rings {
    points: Vec<Q>,
    ends: Vec<usize>,
}

impl Rings {
    pub fn clear(&mut self) {
        self.points.clear();
        self.ends.clear();
    }
    pub fn is_empty(&self) -> bool {
        self.ends.is_empty()
    }
    pub fn len(&self) -> usize {
        self.ends.len()
    }
    pub fn push(&mut self, ring: &[Q]) {
        self.points.extend_from_slice(ring);
        self.end();
    }
    pub fn iter(&self) -> impl Iterator<Item = &[Q]> {
        (0..self.len()).map(|k| self.ring(k))
    }
    pub fn ring(&self, k: usize) -> &[Q] {
        &self.points[self.start(k)..self.ends[k]]
    }
    fn start(&self, k: usize) -> usize {
        if k == 0 { 0 } else { self.ends[k - 1] }
    }
    /// The points put down since the last ring are one, if they go round anything.
    fn end(&mut self) {
        let from = self.ends.last().copied().unwrap_or(0);
        while self.points.len() > from + 1 && self.points[from] == self.points[self.points.len() - 1] {
            self.points.pop();
        }
        if self.points.len() < from + 3 || twice_area(&self.points[from..]) == 0 {
            self.points.truncate(from);
        } else {
            self.ends.push(self.points.len());
        }
    }
}

/// What finding meetings and tracing outlines use again.
#[derive(Default)]
pub struct Tracer {
    spans: Vec<Span>,
    meets: Vec<Meet>,
    other: Vec<u32>,
    turns: Vec<i32>,
    boxes: Vec<[i32; 4]>,
    ring_of: Vec<u32>,
}

/// What moving rings uses again.
#[derive(Default)]
pub struct Offset {
    edges: Vec<Edge>,
    raw: Rings,
    out: Rings,
    tracer: Tracer,
}

fn minus(a: Q, b: Q) -> (i64, i64) {
    (i64::from(a.x) - i64::from(b.x), i64::from(a.y) - i64::from(b.y))
}

/// Twice the area of the triangle `a`, `b`, `p`: positive with `p` on the left.
fn side(a: Q, b: Q, p: Q) -> i64 {
    let ((ux, uy), (vx, vy)) = (minus(b, a), minus(p, a));
    ux * vy - uy * vx
}

/// Which way the points `i`, `j` and `k` of some rings turn, 1 to the left and -1 to the right, and never
/// 0: as if each point `n` were moved by e (n, n^2), for an e as small as it takes (simulation of
/// simplicity; LeanComputationalGeometry, `orientSoS_spec`). All answers are of the same moved points.
fn turn(r: &[Q], i: usize, j: usize, k: usize) -> i64 {
    let area = side(r[i], r[j], r[k]);
    if area != 0 {
        return area.signum();
    }
    let ((ux, uy), (vx, vy)) = (minus(r[j], r[i]), minus(r[k], r[i]));
    let [i, j, k, ux, uy, vx, vy] = [i as i64, j as i64, k as i64, ux, uy, vx, vy].map(i128::from);
    let ((px, py), (qx, qy)) = ((j - i, j * j - i * i), (k - i, k * k - i * i));
    let first = ux * qy - uy * qx + px * vy - py * vx;
    (if first != 0 { first.signum() } else { ((j - i) * (k - i) * (k - j)).signum() }) as i64
}

/// Twice the signed area of a ring, whose last point is not its first again.
pub fn twice_area(r: &[Q]) -> i64 {
    let Some(&o) = r.first() else { return 0 };
    r.windows(2).map(|w| side(o, w[0], w[1])).sum()
}

impl Offset {
    /// The moved edges of a ring joined at the corners, as i_overlay joins them: a mitre where they
    /// part, and where they come together the way back over the corner itself. With `short`, where
    /// they come together and both go on far enough, the point they meet at.
    fn join(&mut self, ring: &[Q], offset: i32, short: bool) -> bool {
        let Self { edges, raw, .. } = self;
        raw.ends.clear();
        let raw = &mut raw.points;
        edges.clear();
        raw.clear();
        let d = f64::from(offset);
        let Some(&last) = ring.last() else { return false };
        let mut a = last;
        for &b in ring {
            let (vx, vy) = (f64::from(b.x) - f64::from(a.x), f64::from(b.y) - f64::from(a.y));
            let l2 = vx * vx + vy * vy;
            if l2 > 0.0 {
                let k = l2.sqrt().recip();
                let (ux, uy) = (vx * k, vy * k);
                let (ox, oy) = ((uy * d).round() as i32, (-ux * d).round() as i32);
                let moved = |p: Q| Q::new(p.x.saturating_add(ox), p.y.saturating_add(oy));
                edges.push(Edge { b, ux, uy, a_top: moved(a), b_top: moved(b) });
                a = b;
            }
        }
        let m = edges.len();
        if m < 3 {
            return false;
        }
        let along = |p: Q, e: &Edge, by: f64| Q::new(p.x.saturating_add((e.ux * by).round() as i32), p.y.saturating_add((e.uy * by).round() as i32));
        // Where the lines of two moved edges meet; not of two that nearly turn back.
        let mitre = |prev: &Edge, next: &Edge| {
            let k = 1.0 + prev.ux * next.ux + prev.uy * next.uy;
            (k >= MIN_MITER_DENOM).then(|| {
                let k = d / k;
                Q::new(prev.b.x.saturating_add(((prev.uy + next.uy) * k).round() as i32), prev.b.y.saturating_add(((-prev.ux - next.ux) * k).round() as i32))
            })
        };
        // Whether an edge still goes its way between the mitres at its ends.
        let goes_on = |i: usize, from: Option<Q>, to: Option<Q>| match (from, to) {
            (Some(p), Some(q)) => (f64::from(q.x) - f64::from(p.x)) * edges[i].ux + (f64::from(q.y) - f64::from(p.y)) * edges[i].uy > 0.0,
            _ => false,
        };
        let mut push = |p: Q| {
            if raw.last() != Some(&p) {
                raw.push(p);
            }
        };
        let mut before = mitre(&edges[m - 1], &edges[0]);
        let mut here = mitre(&edges[0], &edges[1]);
        let first = before;
        let mut on = short && goes_on(0, before, here);
        let first_on = on;
        for i in 0..m {
            let (prev, next) = (&edges[i], &edges[(i + 1) % m]);
            let after = if i + 1 == m {
                mitre(&edges[0], &edges[1])
            } else if i + 2 == m {
                first
            } else {
                mitre(next, &edges[i + 2])
            };
            let next_on = if i + 1 == m { first_on } else { short && goes_on(i + 1, here, after) };
            let cross = prev.ux * next.uy - prev.uy * next.ux;
            let parts = if cross.abs() > 1e-12 { (cross > 0.0) == (offset > 0) } else { prev.ux * next.ux + prev.uy * next.uy < 0.0 };
            match here {
                Some(p) if parts || (on && next_on) => push(p),
                None if parts => {
                    // As far as a mitre goes, and across; straight across where the ring turns back
                    // on itself.
                    let far = if cross.abs() > 1e-9 { d.abs() * MITER_LIMIT_COT } else { 0.0 };
                    push(prev.b_top);
                    push(along(prev.b_top, prev, far));
                    push(along(next.a_top, next, -far));
                    push(next.a_top);
                }
                _ => {
                    push(prev.b_top);
                    push(prev.b);
                    push(next.a_top);
                }
            }
            (before, here, on) = (here, after, next_on);
        }
        let _ = before;
        while raw.len() > 1 && raw.first() == raw.last() {
            raw.pop();
        }
        raw.len() >= 3
    }

    /// The moved edges of a ring, all of them: what they go round to the left is the offset ring.
    /// Empty for a ring of no area.
    pub fn raw(&mut self, ring: &[Q], offset: i32) -> &[Q] {
        if !self.join(ring, offset, false) {
            self.raw.points.clear();
        }
        &self.raw.points
    }

    /// What is left of a ring moved by `offset` to its right (to its left when negative): outlines
    /// going round the way it does, and what is not covered inside them going round the other way.
    /// A hole, clockwise, is a ring like another. None if rounding got in the way of telling.
    pub fn ring(&mut self, ring: &[Q], offset: i32) -> Option<&Rings> {
        self.out.clear();
        if self.join(ring, offset, true) {
            self.raw.ends.push(self.raw.points.len());
            let level = if twice_area(ring) < 0 { -1 } else { 0 };
            if !self.tracer.trace(&self.raw, level, &mut self.out) {
                return None;
            }
        }
        Some(&self.out)
    }
}

impl Tracer {
    /// Add to `out` the outlines of what `rings` go round to the left more than `level` times: on
    /// the left of each what they do, holes clockwise. With `level` 0 that is the union of polygons
    /// with outlines counter-clockwise and holes clockwise.
    ///
    /// Where edges meet others at the same place, as on a grid they do, rounding can take one
    /// meeting for the earlier here and the other there. What they tell does not fit together then,
    /// and the points are moved by a unit at most, each its own way, to try again. `false` if that
    /// does not help; nothing is added.
    pub fn trace(&mut self, rings: &Rings, level: i32, out: &mut Rings) -> bool {
        let before = (out.points.len(), out.ends.len());
        if self.trace_as_is(rings, level, out) {
            return true;
        }
        let mut moved = rings.clone();
        for seed in 1..=3u32 {
            out.points.truncate(before.0);
            out.ends.truncate(before.1);
            for (i, (p, q)) in moved.points.iter_mut().zip(&rings.points).enumerate() {
                let h = (i as u32).wrapping_add(seed).wrapping_mul(0x9E37_79B9) >> 16;
                *p = Q::new(q.x + (h & 1) as i32, q.y + (h >> 1 & 1) as i32);
            }
            if self.trace_as_is(&moved, level, out) {
                return true;
            }
        }
        out.points.truncate(before.0);
        out.ends.truncate(before.1);
        false
    }

    fn trace_as_is(&mut self, rings: &Rings, level: i32, out: &mut Rings) -> bool {
        self.find_meets(rings);
        let raw = &rings.points[..];
        // The number on the right of each ring's edges after each meeting.
        self.turns.clear();
        self.turns.resize(self.meets.len(), 0);
        self.boxes.clear();
        if rings.len() > 1 {
            self.boxes.extend(rings.iter().map(|r| r.iter().fold([i32::MAX, i32::MAX, i32::MIN, i32::MIN], |b, p| [b[0].min(p.x), b[1].min(p.y), b[2].max(p.x), b[3].max(p.y)])));
        }
        let mut next = 0;
        for k in 0..rings.len() {
            let (lo, hi) = (rings.start(k), rings.ends[k]);
            // Its lowest point: below it the ring goes round nothing. What is on the right of the
            // ring there is that, or, where the ring turns right, what is above, one less.
            let start = (lo..hi).min_by_key(|&i| (raw[i].y, i)).unwrap();
            let turned = turn(raw, if start == lo { hi - 1 } else { start - 1 }, start, if start + 1 == hi { lo } else { start + 1 });
            let mut now = if turned > 0 { 0 } else { -1 };
            if rings.len() > 1 {
                let p = raw[start];
                for (l, b) in self.boxes.iter().enumerate() {
                    if l != k && b[0] <= p.x && p.x <= b[2] && b[1] <= p.y && p.y <= b[3] {
                        now += goes_round(raw, rings.start(l), rings.ends[l], start);
                    }
                }
            }
            let from = next;
            while next < self.meets.len() && (self.meets[next].edge as usize) < hi {
                next += 1;
            }
            if from == next {
                // Met by none.
                if now == level {
                    out.push(rings.ring(k));
                }
                continue;
            }
            let first = from + self.meets[from..next].partition_point(|m| (m.edge as usize) < start);
            let at_start = now;
            for i in (first..next).chain(from..first) {
                now += if self.meets[i].to_left { -1 } else { 1 };
                self.turns[i] = now;
            }
            if now != at_start {
                return false;
            }
        }
        self.follow(rings, level, out)
    }

    /// Fill `meets`, in order along the rings, and `other`: the place there of the same meeting on
    /// the other edge.
    fn find_meets(&mut self, rings: &Rings) {
        let Self { spans, meets, other, turns, .. } = self;
        let raw = &rings.points[..];
        meets.clear();
        spans.clear();
        for k in 0..rings.len() {
            let (lo, hi) = (rings.start(k), rings.ends[k]);
            spans.extend((lo..hi).map(|i| {
                let j = if i + 1 == hi { lo } else { i + 1 };
                let (a, b) = (raw[i], raw[j]);
                Span { x0: a.x.min(b.x), x1: a.x.max(b.x), y0: a.y.min(b.y), y1: a.y.max(b.y), i: i as u32, j: j as u32 }
            }));
        }
        spans.sort_unstable_by_key(|e| (e.x0, e.i));
        for (k, e) in spans.iter().enumerate() {
            let (a, b) = (e.i as usize, e.j as usize);
            for f in &spans[k + 1..] {
                if f.x0 > e.x1 {
                    break;
                }
                if f.y0 > e.y1 || f.y1 < e.y0 {
                    continue;
                }
                let (c, d) = (f.i as usize, f.j as usize);
                // (Edges that follow each other share that point only.)
                if b == c || a == d {
                    continue;
                }
                let to_left = turn(raw, a, b, d) > 0;
                if to_left == (turn(raw, a, b, c) > 0) || turn(raw, c, d, a) == turn(raw, c, d, b) {
                    continue;
                }
                // How far along each; on neither end of it, as nothing is.
                let along = |a: usize, b: usize, c: usize, d: usize| {
                    let (u, v) = (side(raw[c], raw[d], raw[a]) as f64, side(raw[c], raw[d], raw[b]) as f64);
                    if u == v { 0.5 } else { (u / (u - v)).clamp(1e-9, 1.0 - 1e-9) }
                };
                let (t, w) = (along(a, b, c, d), along(c, d, a, b));
                let (dx, dy) = minus(raw[b], raw[a]);
                let at = Q::new(raw[a].x + (dx as f64 * t).round() as i32, raw[a].y + (dy as f64 * t).round() as i32);
                let pair = meets.len() as u32 / 2;
                meets.push(Meet { edge: e.i, along: t, at, to_left, pair });
                meets.push(Meet { edge: f.i, along: w, at, to_left: !to_left, pair });
            }
        }
        meets.sort_unstable_by(|p, q| p.edge.cmp(&q.edge).then(p.along.total_cmp(&q.along)).then(p.pair.cmp(&q.pair)));
        other.clear();
        other.resize(meets.len(), u32::MAX);
        // First the place of one of each pair at its number, then the two to each other.
        turns.clear();
        turns.resize(meets.len() / 2, -1);
        for (i, m) in meets.iter().enumerate() {
            let at = &mut turns[m.pair as usize];
            if *at < 0 {
                *at = i as i32;
            } else {
                other[i] = *at as u32;
                other[*at as usize] = i as u32;
            }
        }
    }

    /// Follow each outline once round.
    fn follow(&mut self, rings: &Rings, level: i32, out: &mut Rings) -> bool {
        let Self { meets, other, turns, ring_of, .. } = self;
        let raw = &rings.points[..];
        const DONE: i32 = i32::MAX;
        // The ring that a meeting is on: they are in order.
        ring_of.clear();
        if rings.len() > 1 {
            ring_of.reserve(meets.len());
            let mut k = 0;
            for m in meets.iter() {
                while rings.ends[k] <= m.edge as usize {
                    k += 1;
                }
                ring_of.push(k as u32);
            }
        }
        for first in 0..meets.len() {
            if turns[first] != level {
                continue;
            }
            let begin = out.points.len();
            let mut i = first;
            loop {
                turns[i] = DONE;
                let put = |p: Q, points: &mut Vec<Q>| {
                    if points.len() == begin || points[points.len() - 1] != p {
                        points.push(p);
                    }
                };
                put(meets[i].at, &mut out.points);
                // On to the next meeting on the ring, by the corners between.
                let k = ring_of.get(i).map_or(0, |k| *k as usize);
                let (lo, hi) = (rings.start(k), rings.ends[k]);
                let mut j = i + 1;
                if j == meets.len() || meets[j].edge as usize >= hi {
                    j = meets.partition_point(|m| (m.edge as usize) < lo);
                }
                let (mut e, to) = (meets[i].edge as usize, meets[j].edge as usize);
                if e != to || j <= i {
                    loop {
                        e = if e + 1 == hi { lo } else { e + 1 };
                        put(raw[e], &mut out.points);
                        if e == to {
                            break;
                        }
                    }
                }
                i = other[j] as usize;
                if i == first {
                    break;
                }
                if turns[i] != level {
                    return false;
                }
            }
            out.end();
        }
        true
    }
}

/// How often the ring of the points `lo..hi` goes round the point `p` of another, to the left.
fn goes_round(r: &[Q], lo: usize, hi: usize, p: usize) -> i32 {
    // Of points as high as each other the later one is higher (as [`turn`] has it).
    let above = |i: usize| (r[i].y, i) > (r[p].y, p);
    let mut n = 0;
    let mut a = hi - 1;
    for b in lo..hi {
        match (above(a), above(b)) {
            (false, true) => n += (turn(r, a, b, p) > 0) as i32,
            (true, false) => n -= (turn(r, a, b, p) < 0) as i32,
            _ => {}
        }
        a = b;
    }
    n
}

thread_local! {
    static APART_EDGES: RefCell<Vec<(i32, i32, i32, i32, u32, Q, Q)>> = const { RefCell::new(Vec::new()) };
}

/// Whether the edges of different rings have no point in common.
pub fn rings_are_apart(rings: &Rings) -> bool {
    if rings.len() < 2 {
        return true;
    }
    APART_EDGES.with(|cell| {
        let mut edges = cell.borrow_mut();
        edges.clear();
        for (k, r) in rings.iter().enumerate() {
            let mut a = r[r.len() - 1];
            for &b in r {
                edges.push((a.x.min(b.x), a.x.max(b.x), a.y.min(b.y), a.y.max(b.y), k as u32, a, b));
                a = b;
            }
        }
        edges.sort_unstable_by_key(|e| e.0);
        edges.iter().enumerate().all(|(i, &(_, x1, y0, y1, k, a, b))| {
            edges[i + 1..].iter().take_while(|f| f.0 <= x1).all(|&(_, _, fy0, fy1, l, c, d)| {
                k == l || fy0 > y1 || fy1 < y0 || side(a, b, c).signum() * side(a, b, d).signum() > 0 || side(c, d, a).signum() * side(c, d, b).signum() > 0
            })
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use i_overlay::core::fill_rule::FillRule;
    use i_overlay::core::overlay::Overlay;
    use i_overlay::core::overlay::ShapeType;
    use i_overlay::core::overlay_rule::OverlayRule;
    use i_overlay::mesh::float::style::LineJoin;
    use i_overlay::mesh::int::outline::offset::IntOutlineOffset;
    use i_overlay::mesh::int::style::{IntLineJoin, IntOutlineStyle};
    use i_overlay::mesh::math::MathMode;

    struct Rng(u64);
    impl Rng {
        fn next(&mut self) -> f64 {
            self.0 = self.0.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            (self.0 >> 33) as f64 / (1u64 << 31) as f64
        }
    }

    fn outline(r: &[Q], d: i32) -> Vec<Vec<Vec<Q>>> {
        let join = IntLineJoin::from(&LineJoin::Miter(2.0 * (1.0f64 / 5.0).asin()));
        vec![r.to_vec()].outline(&IntOutlineStyle::new(d).line_join(join).math(MathMode::Float)).unwrap()
    }

    /// The area one covers and the other does not, but for slivers as thin as rounding makes.
    fn differ(a: &[Vec<Vec<Q>>], b: &[Vec<Vec<Q>>]) -> f64 {
        let mut o = Overlay::<i32>::new(64);
        for (s, t) in [(a, ShapeType::Subject), (b, ShapeType::Clip)] {
            s.iter().flatten().for_each(|r| o.add_contour(r, t));
        }
        o.overlay(OverlayRule::Xor, FillRule::NonZero)
            .iter()
            .map(|s| {
                let area = s.iter().map(|r| twice_area(r) as f64 / 2.0).sum::<f64>().abs();
                let round: f64 = s.iter().flat_map(|r| r.iter().zip(r.iter().cycle().skip(1))).map(|(p, q)| f64::from(p.x - q.x).hypot(f64::from(p.y - q.y))).sum();
                if area > 3.0 * round { area } else { 0.0 }
            })
            .sum()
    }

    /// Rings as they come: blocks with jogs, ragged ones, and some with next to nothing between
    /// their walls.
    fn ring(rng: &mut Rng, kind: usize) -> Vec<Q> {
        match kind {
            0 => {
                // A skyline over a flat ground, with steps from next to nothing to a storey.
                let (mut x, mut top) = (0.0, vec![]);
                for _ in 0..3 + (rng.next() * 8.0) as usize {
                    let h = 3000.0 + if rng.next() < 0.5 { rng.next() * 40.0 } else { rng.next() * 3000.0 };
                    let w = if rng.next() < 0.3 { rng.next() * 60.0 } else { 300.0 + rng.next() * 3000.0 };
                    top.extend([[x, h], [x + w, h + (rng.next() - 0.5) * 200.0]]);
                    x += w;
                }
                let mut r = vec![[0.0, 0.0], [x, 0.0]];
                r.extend(top.into_iter().rev());
                let (s, c) = (rng.next() * 6.3).sin_cos();
                r.iter().map(|p| Q::new((p[0] * c - p[1] * s) as i32, (p[0] * s + p[1] * c) as i32)).collect()
            }
            _ => {
                let n = 4 + (rng.next() * 40.0) as usize;
                let size = 600.0 + rng.next() * 12000.0;
                (0..n)
                    .map(|i| {
                        let t = (i as f64 + rng.next() * 0.8) / n as f64 * std::f64::consts::TAU;
                        let r = size * if kind == 1 { 0.8 + rng.next() * 0.2 } else { 0.2 + rng.next() };
                        Q::new((r * t.cos()) as i32, (r * t.sin()) as i32)
                    })
                    .collect()
            }
        }
    }

    #[test]
    fn a_ring_moved_is_what_i_overlay_makes_of_it() {
        let (mut rng, mut o) = (Rng(5), Offset::default());
        let mut done = [0; 3];
        for case in 0..30_000 {
            let kind = case % 3;
            let mut r = ring(&mut rng, kind);
            r.dedup();
            if twice_area(&r) <= 0 {
                continue;
            }
            for d in [-512, 512, -64, 64] {
                if let Some(rings) = o.ring(&r, d) {
                    let out: Vec<Vec<Q>> = rings.iter().map(<[Q]>::to_vec).collect();
                    done[kind] += 1;
                    let want = outline(&r, d);
                    let off = differ(std::slice::from_ref(&out), &want);
                    assert!(
                        off == 0.0,
                        "case {case}, by {d}: {off} differ\n{:?}\n{:?}\n{want:?}",
                        r.iter().map(|p| (p.x, p.y)).collect::<Vec<_>>(),
                        out.iter().map(|r| r.iter().map(|p| (p.x, p.y)).collect::<Vec<_>>()).collect::<Vec<_>>()
                    );
                }
                // The raw one, filled, always is.
                let raw = o.raw(&r, d).to_vec();
                let mut filled = Overlay::<i32>::new(64);
                filled.add_contour(&raw, ShapeType::Subject);
                let filled = filled.overlay(OverlayRule::Subject, FillRule::Positive);
                let off = differ(&filled, &outline(&r, d));
                assert!(off == 0.0, "case {case}, by {d}, raw: {off} differ\n{:?}\n{filled:?}\n{:?}", r.iter().map(|p| (p.x, p.y)).collect::<Vec<_>>(), outline(&r, d));
            }
        }
        eprintln!("done without i_overlay, of 40,000 each: {done:?}");
        assert!(done.iter().all(|d| *d > 39_980), "{done:?}");
    }

    #[test]
    fn a_union_traced_is_what_i_overlay_makes_of_it() {
        let (mut rng, mut o, mut tracer) = (Rng(9), Offset::default(), Tracer::default());
        let (mut told, mut meeting) = (0, 0);
        for case in 0..20_000 {
            let mut rings = Rings::default();
            let mut filled = Overlay::<i32>::new(64);
            for _ in 0..2 + case % 9 {
                // On a coarse grid, some of them: walls lie on walls and corners on corners.
                let (step, wide) = ([1.0, 512.0, 64.0][case % 3], 24_000.0);
                let snap = |v: f64| ((v / step).round() * step) as i32;
                let (dx, dy) = (rng.next() * wide, rng.next() * wide);
                let mut r: Vec<Q> = ring(&mut rng, case % 2).iter().map(|p| Q::new(snap(f64::from(p.x) + dx), snap(f64::from(p.y) + dy))).collect();
                r.dedup();
                if twice_area(&r) <= 0 {
                    continue;
                }
                // One that does not cross itself, some with a hole.
                let Some(moved) = o.ring(&r, 64) else { continue };
                let mut own: Vec<Vec<Q>> = moved.iter().map(<[Q]>::to_vec).collect();
                if case % 5 == 0
                    && let Some(inner) = o.ring(&r, -700)
                {
                    own.extend(inner.iter().map(|r| r.iter().rev().copied().collect()));
                }
                for r in own {
                    rings.push(&r);
                    filled.add_contour(&r, ShapeType::Subject);
                }
            }
            let mut out = Rings::default();
            if tracer.trace(&rings, 0, &mut out) {
                told += 1;
                meeting += !tracer.meets.is_empty() as usize;
                let want = filled.overlay(OverlayRule::Subject, FillRule::Positive);
                let got = vec![out.iter().map(<[Q]>::to_vec).collect::<Vec<_>>()];
                let off = differ(&got, &want);
                assert!(
                    off == 0.0,
                    "case {case}: {off} differ\n{:?}\n{got:?}\n{want:?}",
                    rings.iter().map(|r| r.iter().map(|p| (p.x, p.y)).collect::<Vec<_>>()).collect::<Vec<_>>()
                );
            }
        }
        eprintln!("told {told} of 20,000, {meeting} of them with meetings");
        assert!(told > 19_990 && meeting > 15_000);
    }
}
