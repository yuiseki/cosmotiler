//! Merging the lines of a tile that share their attributes: joining them where they meet,
//! breaking small loops, removing short stubs, simplifying between junctions, joining the
//! straightest pairs at junctions and dropping what is still short.
//!
//! A port of Planetiler's `LoopLineMerger` (Apache-2.0, Copyright Michael Barry and Planetiler
//! contributors), step for step and in the same order, so that tiles agree with Planetiler's.
//! Coordinates are a tile's 4096 grid (sixteenths of a pixel, Planetiler's snapping grid);
//! lengths and tolerances are in pixels of a 256-pixel tile.

use std::cmp::Ordering;
use std::collections::{BinaryHeap, HashMap};
use std::hash::{BuildHasherDefault, Hasher};

#[derive(Default)]
struct FastHasher(u64);

impl Hasher for FastHasher {
    #[inline]
    fn finish(&self) -> u64 {
        self.0
    }
    #[inline]
    fn write(&mut self, bytes: &[u8]) {
        for &b in bytes {
            self.0 = (self.0.rotate_left(5) ^ b as u64).wrapping_mul(0x517cc1b727220a95);
        }
    }
    #[inline]
    fn write_i32(&mut self, i: i32) {
        self.0 = (self.0.rotate_left(5) ^ i as u32 as u64).wrapping_mul(0x517cc1b727220a95);
    }
    #[inline]
    fn write_usize(&mut self, i: usize) {
        self.0 = (self.0.rotate_left(5) ^ i as u64).wrapping_mul(0x517cc1b727220a95);
    }
}

type FastMap<K, V> = HashMap<K, V, BuildHasherDefault<FastHasher>>;

/// What to do, as Planetiler's setters: a value at or below zero leaves the step out (`tolerance`
/// only below zero: zero still removes collinear points).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LineMerge {
    /// Lines shorter than this are dropped at the end.
    pub min_length: f64,
    /// Loops shorter than this keep only their shortest way between the ends.
    pub loop_min_length: f64,
    /// Dangling lines shorter than this are removed.
    pub stub_min_length: f64,
    /// Douglas-Peucker tolerance between junctions.
    pub tolerance: f64,
    /// Join the straightest pairs of lines at junctions of three or more.
    pub merge_strokes: bool,
}

impl LineMerge {
    /// As Planetiler's `FeatureMerge.mergeLineStrings(features, minLength, tolerance, buffer)`.
    pub fn line_strings(min_length: f64, tolerance: f64) -> LineMerge {
        LineMerge { min_length, loop_min_length: min_length, stub_min_length: min_length.min(0.5), tolerance, merge_strokes: true }
    }
}

const PX: f64 = 16.0;

type C = [i32; 2];

struct Node {
    c: C,
    edges: Vec<usize>,
}

/// One way along a line. The two ways of a line are next to each other, first the way it was given
/// (the main one), and share its points ([`Merger::lines`]).
struct Edge {
    from: usize,
    to: usize,
    length: f64,
    removed: bool,
}

fn is_main(e: usize) -> bool {
    e.is_multiple_of(2)
}

/// The same line the other way.
fn reverse(e: usize) -> usize {
    e ^ 1
}

struct Merger {
    opts: LineMerge,
    nodes: Vec<Node>,
    edges: Vec<Edge>,
    /// The points of edges `2 * i` and, backwards, `2 * i + 1`.
    lines: Vec<Vec<C>>,
    output: Vec<usize>,
}

fn dist(a: C, b: C) -> f64 {
    (((a[0] - b[0]) as f64).powi(2) + ((a[1] - b[1]) as f64).powi(2)).sqrt() / PX
}

fn length(cs: &[C]) -> f64 {
    cs.windows(2).map(|w| dist(w[0], w[1])).sum()
}

/// Lines merged as Planetiler merges them, in the order it gives them.
pub fn merge(lines: Vec<Vec<C>>, opts: &LineMerge) -> Vec<Vec<C>> {
    if lines.is_empty() {
        return lines;
    }
    // Fast path for a single simple open line (no repeated vertex): avoids graph & HashMap setup.
    if lines.len() == 1 {
        let l = &lines[0];
        let mut snapped: Vec<C> = Vec::with_capacity(l.len());
        for &c in l {
            if snapped.last() != Some(&c) {
                snapped.push(c);
            }
        }
        if snapped.len() < 2 {
            return vec![];
        }
        let simple = if snapped.len() <= 16 {
            // O(n^2) is faster than hashing for short lines.
            !(0..snapped.len()).any(|i| snapped[i + 1..].contains(&snapped[i]))
        } else {
            let mut seen: FastMap<C, ()> = FastMap::with_capacity_and_hasher(snapped.len(), Default::default());
            snapped.iter().all(|&c| seen.insert(c, ()).is_none())
        };
        if simple {
            let len = length(&snapped);
            if opts.stub_min_length > 0.0 && len < opts.stub_min_length {
                return vec![];
            }
            let cs = if opts.tolerance >= 0.0 {
                let s = simplify(&snapped, opts.tolerance);
                if s.len() < 2 || (s.len() == 2 && s[0] == s[1]) {
                    return vec![];
                }
                s
            } else {
                snapped
            };
            if opts.min_length > 0.0 && len < opts.min_length {
                return vec![];
            }
            return vec![cs];
        }
    }
    let mut m = Merger { opts: *opts, nodes: vec![], edges: vec![], lines: vec![], output: vec![] };
    m.build_nodes(&lines);
    drop(lines);
    m.degree_two_merge();
    if opts.loop_min_length > 0.0 {
        m.break_loops();
        m.degree_two_merge();
    }
    if opts.stub_min_length > 0.0 {
        m.remove_short_stub_edges();
    }
    if opts.tolerance >= 0.0 {
        m.simplify();
        m.remove_duplicated_edges();
        m.degree_two_merge();
    }
    if opts.merge_strokes {
        m.stroke_merge();
        m.degree_two_merge();
    }
    if opts.min_length > 0.0 {
        m.remove_short_edges();
    }
    let mut out = vec![];
    for &n in &m.output {
        for &e in &m.nodes[n].edges {
            if is_main(e) {
                out.push(std::mem::take(&mut m.lines[e / 2]));
            }
        }
    }
    out
}

/// The points of lines numbered in the order they are first met.
struct Numbers {
    /// Open addressing: the number of the point at each place, `u32::MAX` where there is none.
    table: Vec<u32>,
    shift: u32,
    points: Vec<C>,
}

impl Numbers {
    /// Room for `n` points.
    fn new(n: usize) -> Numbers {
        let size = (n * 2).next_power_of_two().max(2);
        Numbers { table: vec![u32::MAX; size], shift: u64::BITS - size.ilog2(), points: Vec::with_capacity(n) }
    }

    fn of(&mut self, c: C) -> u32 {
        let key = u64::from(c[0] as u32) << 32 | u64::from(c[1] as u32);
        let mut at = ((key ^ key >> 29).wrapping_mul(0x9E37_79B9_7F4A_7C15) >> self.shift) as usize;
        loop {
            match self.table[at] {
                u32::MAX => {
                    let n = self.points.len() as u32;
                    self.table[at] = n;
                    self.points.push(c);
                    return n;
                }
                n if self.points[n as usize] == c => return n,
                _ => at = (at + 1) & (self.table.len() - 1),
            }
        }
    }
}

/// Douglas-Peucker as Planetiler's (`DouglasPeuckerSimplifier`, lines): the ends always kept.
fn simplify(cs: &[C], tolerance: f64) -> Vec<C> {
    if cs.len() <= 2 {
        return cs.to_vec();
    }
    let sq = (tolerance * PX) * (tolerance * PX);
    let mut out = vec![cs[0]];
    sub_simplify(cs, &mut out, 0, cs.len() - 1, sq);
    out.push(cs[cs.len() - 1]);
    out
}

fn sq_seg_dist(p: C, a: C, b: C) -> f64 {
    let (px, py) = (p[0] as f64, p[1] as f64);
    let (mut x, mut y) = (a[0] as f64, a[1] as f64);
    let (dx, dy) = (b[0] as f64 - x, b[1] as f64 - y);
    if dx != 0.0 || dy != 0.0 {
        let t = ((px - x) * dx + (py - y) * dy) / (dx * dx + dy * dy);
        if t > 1.0 {
            (x, y) = (b[0] as f64, b[1] as f64);
        } else if t > 0.0 {
            x += dx * t;
            y += dy * t;
        }
    }
    (px - x).powi(2) + (py - y).powi(2)
}

fn sub_simplify(cs: &[C], out: &mut Vec<C>, first: usize, last: usize, sq: f64) {
    let mut max = sq;
    let mut index = None;
    for (i, &c) in cs.iter().enumerate().take(last).skip(first + 1) {
        let d = sq_seg_dist(c, cs[first], cs[last]);
        if d > max {
            index = Some(i);
            max = d;
        }
    }
    if let Some(i) = index {
        if i - first > 1 {
            sub_simplify(cs, out, first, i, sq);
        }
        out.push(cs[i]);
        if last - i > 1 {
            sub_simplify(cs, out, i, last, sq);
        }
    }
}

/// JTS's `Angle.normalize`: into (-π, π].
fn normalize(mut a: f64) -> f64 {
    use std::f64::consts::PI;
    while a > PI {
        a -= 2.0 * PI;
    }
    while a <= -PI {
        a += 2.0 * PI;
    }
    a
}

/// A float ordered for the heaps, smallest first.
#[derive(PartialEq)]
struct Min(f64, usize);
impl Eq for Min {}
impl PartialOrd for Min {
    fn partial_cmp(&self, o: &Self) -> Option<Ordering> {
        Some(self.cmp(o))
    }
}
impl Ord for Min {
    fn cmp(&self, o: &Self) -> Ordering {
        o.0.total_cmp(&self.0).then(o.1.cmp(&self.1))
    }
}

impl Merger {
    fn new_node(&mut self, c: C) -> usize {
        self.nodes.push(Node { c, edges: vec![] });
        self.nodes.len() - 1
    }

    /// A main edge and its reverse; the main edge's index.
    fn new_edge(&mut self, from: usize, to: usize, coords: Vec<C>, length: f64) -> usize {
        let e = self.edges.len();
        self.edges.push(Edge { from, to, length, removed: false });
        self.edges.push(Edge { from: to, to: from, length, removed: false });
        self.lines.push(coords);
        e
    }

    /// Whether two edges run through the same points in the same order.
    fn same_points(&self, a: usize, b: usize) -> bool {
        let (p, q) = (&self.lines[a / 2], &self.lines[b / 2]);
        if is_main(a) == is_main(b) { p == q } else { p.len() == q.len() && p.iter().eq(q.iter().rev()) }
    }

    fn add_edge(&mut self, n: usize, e: usize) {
        if self.nodes[n].edges.iter().any(|&o| self.same_points(o, e)) {
            return;
        }
        self.nodes[n].edges.push(e);
    }

    fn remove_from(&mut self, n: usize, e: usize) {
        if let Some(i) = self.nodes[n].edges.iter().position(|&x| x == e) {
            self.nodes[n].edges.remove(i);
        }
    }

    fn remove_edge(&mut self, e: usize) {
        if !self.edges[e].removed {
            let (from, to) = (self.edges[e].from, self.edges[e].to);
            self.remove_from(from, e);
            self.remove_from(to, reverse(e));
            self.edges[e].removed = true;
        }
    }

    fn is_loop(&self, e: usize) -> bool {
        self.edges[e].from == self.edges[e].to
    }

    /// The graph of the lines without repeated points, split at every inner point another line (or
    /// itself) passes.
    fn build_nodes(&mut self, lines: &[Vec<C>]) {
        let total = lines.iter().map(Vec::len).sum();
        let mut numbers = Numbers::new(total);
        let mut path: Vec<u32> = Vec::with_capacity(total);
        let mut passed: Vec<u32> = Vec::with_capacity(total);
        let mut ends = Vec::with_capacity(lines.len());
        for l in lines {
            let mut last = None;
            for &c in l {
                if last != Some(c) {
                    let n = numbers.of(c);
                    if n as usize == passed.len() {
                        passed.push(0);
                    }
                    passed[n as usize] += 1;
                    path.push(n);
                    last = Some(c);
                }
            }
            ends.push(path.len());
        }
        let mut node_of = vec![usize::MAX; numbers.points.len()];
        let mut start = 0;
        for end in ends {
            let line = &path[start..end];
            start = end;
            let mut from = 0;
            for i in 1..line.len() {
                if i + 1 == line.len() || passed[line[i] as usize] > 1 {
                    let part = &line[from..=i];
                    self.add_line(part.iter().map(|&n| numbers.points[n as usize]).collect(), [part[0], line[i]], &mut node_of);
                    from = i;
                }
            }
        }
    }

    /// A line between the points numbered `ends`.
    fn add_line(&mut self, coords: Vec<C>, ends: [u32; 2], node_of: &mut [usize]) {
        let cs = [coords[0], coords[coords.len() - 1]];
        let [a, b] = [0, 1].map(|i| {
            let n = &mut node_of[ends[i] as usize];
            if *n == usize::MAX {
                *n = self.new_node(cs[i]);
                self.output.push(*n);
            }
            *n
        });
        let len = length(&coords);
        let e = self.new_edge(a, b, coords, len);
        self.add_edge(a, e);
        if a != b {
            self.add_edge(b, reverse(e));
        }
    }

    fn degree_two_merge(&mut self) {
        for i in 0..self.output.len() {
            self.degree_two_merge_at(self.output[i]);
        }
        let nodes = &self.nodes;
        self.output.retain(|&n| !nodes[n].edges.is_empty());
    }

    fn degree_two_merge_at(&mut self, n: usize) -> Option<usize> {
        if let [a, b] = self.nodes[n].edges[..]
            && !self.is_loop(a)
            && !self.is_loop(b)
        {
            return Some(self.merge_two(n, a, b));
        }
        None
    }

    fn merge_two(&mut self, n: usize, e1: usize, e2: usize) -> usize {
        // Keep the direction of the original lines where it can.
        let (a, b) = if is_main(e1) { (e2, e1) } else { (e1, e2) };
        self.remove_from(n, a);
        self.remove_from(n, b);
        // Neither way of these lines is at a node after this, but for a loop's: `stroke_merge` may
        // still come to its other way.
        let gone = !self.is_loop(a) && !self.is_loop(b);
        let mut coords = if gone { std::mem::take(&mut self.lines[a / 2]) } else { self.lines[a / 2].clone() };
        if is_main(a) {
            coords.reverse();
        }
        let more = &self.lines[b / 2];
        if is_main(b) {
            coords.extend_from_slice(&more[1..]);
        } else {
            coords.extend(more.iter().rev().skip(1));
        }
        if gone {
            self.lines[b / 2] = vec![];
        }
        let (a_to, b_to) = (self.edges[a].to, self.edges[b].to);
        let c = self.new_edge(a_to, b_to, coords, self.edges[a].length + self.edges[b].length);
        self.remove_from(a_to, reverse(a));
        self.remove_from(b_to, reverse(b));
        self.add_edge(a_to, c);
        if a_to != b_to {
            self.add_edge(b_to, c + 1);
        }
        c
    }

    /// The direction an edge starts in.
    fn angle(&self, e: usize) -> f64 {
        let cs = &self.lines[e / 2];
        let (a, b) = if is_main(e) { (cs[0], cs[1]) } else { (cs[cs.len() - 1], cs[cs.len() - 2]) };
        ((b[1] - a[1]) as f64).atan2((b[0] - a[0]) as f64)
    }

    fn stroke_merge(&mut self) {
        let mut edges: Vec<(usize, f64)> = vec![];
        let (mut pairs, mut merged) = (vec![], vec![]);
        for k in 0..self.output.len() {
            let n = self.output[k];
            if self.nodes[n].edges.len() < 2 {
                continue;
            }
            edges.clear();
            edges.extend(self.nodes[n].edges.iter().map(|&e| (e, self.angle(e))));
            pairs.clear();
            for (i, &(a, at)) in edges.iter().enumerate() {
                for &(b, bt) in &edges[i + 1..] {
                    if a != reverse(b) {
                        pairs.push((a, b, normalize(at - bt).abs()));
                    }
                }
            }
            pairs.sort_by(|x, y| x.2.total_cmp(&y.2));
            merged.clear();
            for &(a, b, _) in pairs.iter().rev() {
                if merged.contains(&a) || merged.contains(&b) {
                    continue;
                }
                self.merge_two(self.edges[a].from, a, b);
                merged.push(a);
                merged.push(b);
            }
        }
    }

    fn break_loops(&mut self) {
        let min = self.opts.loop_min_length;
        let mut cur_edges = Vec::new();
        for k in 0..self.output.len() {
            let n = self.output[k];
            if self.nodes[n].edges.len() <= 1 {
                continue;
            }
            cur_edges.clear();
            cur_edges.extend_from_slice(&self.nodes[n].edges);
            for &current in &cur_edges {
                if !self.nodes[n].edges.contains(&current) {
                    continue;
                }
                let cur_to = self.edges[current].to;
                let cur_from = self.edges[current].from;
                let mut loops: Vec<(usize, f64)> = vec![];
                for &other in &self.nodes[n].edges {
                    let o = &self.edges[other];
                    if o.length > min {
                        continue;
                    }
                    let rem = min - o.length;
                    let d = o.length + self.shortest(o.to, cur_to, cur_from, rem);
                    if d <= min {
                        loops.push((other, d));
                    }
                }
                if loops.len() > 1 {
                    let mut best = 0;
                    for (i, l) in loops.iter().enumerate() {
                        if l.1 < loops[best].1 {
                            best = i;
                        }
                    }
                    for (i, l) in loops.iter().enumerate() {
                        if i != best {
                            self.remove_edge(l.0);
                        }
                    }
                }
            }
        }
    }

    /// The shortest way from `start` to `end` not through `exclude`, if within `max` (A*).
    fn shortest(&self, start: usize, end: usize, exclude: usize, max: f64) -> f64 {
        if max < 0.0 || exclude == start {
            return f64::INFINITY;
        }
        if start == end {
            return 0.0;
        }
        let h0 = dist(self.nodes[start].c, self.nodes[end].c);
        if h0 > max {
            return f64::INFINITY;
        }
        let mut best: FastMap<usize, f64> = FastMap::default();
        let mut frontier: BinaryHeap<(Min, u64)> = BinaryHeap::new();
        let mut lens: Vec<f64> = vec![0.0];
        frontier.push((Min(h0, start), 0));
        while let Some((Min(_, cur), li)) = frontier.pop() {
            let len = lens[li as usize];
            if cur == end {
                return len;
            }
            for &e in &self.nodes[cur].edges {
                let nb = self.edges[e].to;
                if nb == exclude {
                    continue;
                }
                let nd = len + self.edges[e].length;
                if nd < *best.get(&nb).unwrap_or(&f64::INFINITY) {
                    best.insert(nb, nd);
                    let total = nd + dist(self.nodes[nb].c, self.nodes[end].c);
                    if total <= max {
                        lens.push(nd);
                        frontier.push((Min(total, nb), (lens.len() - 1) as u64));
                    }
                }
            }
        }
        f64::INFINITY
    }

    fn is_short_stub(&self, e: usize) -> bool {
        let x = &self.edges[e];
        !x.removed && x.length < self.opts.stub_min_length && (self.nodes[x.from].edges.len() == 1 || self.nodes[x.to].edges.len() == 1 || x.from == x.to)
    }

    fn remove_short_stub_edges(&mut self) {
        let mut check: BinaryHeap<Min> = BinaryHeap::new();
        for &n in &self.output {
            for &e in &self.nodes[n].edges {
                if self.is_short_stub(e) {
                    check.push(Min(self.edges[e].length, e));
                }
            }
        }
        while let Some(Min(_, e)) = check.pop() {
            if self.edges[e].removed {
                continue;
            }
            if self.is_short_stub(e) {
                self.remove_edge(e);
            }
            let (from, to) = (self.edges[e].from, self.edges[e].to);
            for (n, also) in [(from, true), (to, from != to)] {
                if !also {
                    continue;
                }
                if let Some(m) = self.degree_two_merge_at(n) {
                    check.push(Min(self.edges[m].length, m));
                }
                if let [other] = self.nodes[n].edges[..]
                    && self.is_short_stub(other)
                {
                    check.push(Min(self.edges[other].length, other));
                }
            }
        }
    }

    fn remove_short_edges(&mut self) {
        let min = self.opts.min_length;
        let mut buf = Vec::new();
        for k in 0..self.output.len() {
            buf.clear();
            buf.extend_from_slice(&self.nodes[self.output[k]].edges);
            for &e in &buf {
                if self.edges[e].length < min {
                    self.remove_edge(e);
                }
            }
        }
    }

    fn simplify(&mut self) {
        let mut gone = vec![];
        let mut buf = Vec::new();
        for k in 0..self.output.len() {
            buf.clear();
            buf.extend_from_slice(&self.nodes[self.output[k]].edges);
            for &e in &buf {
                if !is_main(e) {
                    continue;
                }
                let cs = &mut self.lines[e / 2];
                if cs.len() > 2 {
                    *cs = simplify(cs, self.opts.tolerance);
                }
                if cs.len() < 2 || (cs.len() == 2 && cs[0] == cs[1]) {
                    gone.push(e);
                }
            }
        }
        for e in gone {
            self.remove_edge(e);
        }
    }

    fn remove_duplicated_edges(&mut self) {
        let mut gone = vec![];
        for k in 0..self.output.len() {
            let edges = &self.nodes[self.output[k]].edges;
            for (i, &a) in edges.iter().enumerate() {
                for &b in &edges[i + 1..] {
                    if self.edges[b].to == self.edges[a].to && self.same_points(a, b) {
                        gone.push(b);
                    }
                }
            }
            for e in gone.drain(..) {
                self.remove_edge(e);
            }
        }
    }
}

/// The lines of each feature of layer `layer` merged by [`merge`] with the options `opts` gives
/// for it (none: left alone); a feature left with no line goes.
pub fn merge_layer(
    mut features: Vec<crate::vector::tiler::TileFeature>,
    layer: u8,
    opts: impl Fn(&crate::vector::tiler::TileFeature) -> Option<LineMerge>,
) -> Vec<crate::vector::tiler::TileFeature> {
    use crate::vector::tiler::TileGeom;
    features.retain_mut(|f| {
        if f.layer == layer
            && matches!(f.geom, TileGeom::Lines(_))
            && let Some(o) = opts(f)
        {
            let TileGeom::Lines(ls) = std::mem::replace(&mut f.geom, TileGeom::Point([0, 0])) else { unreachable!() };
            let ls = merge(ls, &o);
            if ls.is_empty() {
                return false;
            }
            f.geom = TileGeom::Lines(ls);
        }
        true
    });
    features
}
