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

struct Edge {
    from: usize,
    to: usize,
    length: f64,
    main: bool,
    removed: bool,
    rev: usize,
    coords: Vec<C>,
}

struct Merger {
    opts: LineMerge,
    nodes: Vec<Node>,
    edges: Vec<Edge>,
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
    let mut m = Merger { opts: *opts, nodes: vec![], edges: vec![], output: vec![] };
    let edges = node_lines(lines);
    m.build_nodes(edges);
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
            if m.edges[e].main {
                out.push(m.edges[e].coords.clone());
            }
        }
    }
    out
}

/// Lines without repeated points, split at every inner point another line (or itself) passes.
fn node_lines(lines: Vec<Vec<C>>) -> Vec<Vec<C>> {
    let total_pts: usize = lines.iter().map(Vec::len).sum();
    let mut counts: FastMap<C, u32> = FastMap::with_capacity_and_hasher(total_pts, Default::default());
    let mut coords = Vec::with_capacity(lines.len());
    for l in lines {
        let mut snapped: Vec<C> = Vec::with_capacity(l.len());
        for c in l {
            if snapped.last() != Some(&c) {
                snapped.push(c);
                *counts.entry(c).or_default() += 1;
            }
        }
        if snapped.len() >= 2 {
            coords.push(snapped);
        }
    }
    let mut out = Vec::with_capacity(coords.len());
    for cs in coords {
        let mut start = 0;
        for i in 1..cs.len().saturating_sub(1) {
            if counts[&cs[i]] > 1 {
                out.push(cs[start..=i].to_vec());
                start = i;
            }
        }
        if start == 0 {
            out.push(cs);
        } else {
            out.push(cs[start..].to_vec());
        }
    }
    out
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
        let mut back = coords.clone();
        back.reverse();
        self.edges.push(Edge { from, to, length, main: true, removed: false, rev: e + 1, coords });
        self.edges.push(Edge { from: to, to: from, length, main: false, removed: false, rev: e, coords: back });
        e
    }

    fn add_edge(&mut self, n: usize, e: usize) {
        if self.nodes[n].edges.iter().any(|&o| self.edges[o].coords == self.edges[e].coords) {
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
            let (from, to, rev) = (self.edges[e].from, self.edges[e].to, self.edges[e].rev);
            self.remove_from(from, e);
            self.remove_from(to, rev);
            self.edges[e].removed = true;
        }
    }

    fn is_loop(&self, e: usize) -> bool {
        self.edges[e].from == self.edges[e].to
    }

    fn build_nodes(&mut self, lines: Vec<Vec<C>>) {
        let mut at: FastMap<C, usize> = FastMap::with_capacity_and_hasher(lines.len() * 2, Default::default());
        for cs in lines {
            let (first, last) = (cs[0], cs[cs.len() - 1]);
            let a = match at.get(&first) {
                Some(&n) => n,
                None => {
                    let n = self.new_node(first);
                    at.insert(first, n);
                    self.output.push(n);
                    n
                }
            };
            let b = match at.get(&last) {
                Some(&n) => n,
                None => {
                    let n = self.new_node(last);
                    at.insert(last, n);
                    self.output.push(n);
                    n
                }
            };
            let len = length(&cs);
            let e = self.new_edge(a, b, cs, len);
            self.add_edge(a, e);
            if a != b {
                let r = self.edges[e].rev;
                self.add_edge(b, r);
            }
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
        let (a, b) = if self.edges[e1].main { (e2, e1) } else { (e1, e2) };
        self.remove_from(n, a);
        self.remove_from(n, b);
        let mut coords: Vec<C> = self.edges[a].coords.iter().rev().copied().collect();
        coords.extend_from_slice(&self.edges[b].coords[1..]);
        let (a_to, b_to) = (self.edges[a].to, self.edges[b].to);
        let c = self.new_edge(a_to, b_to, coords, self.edges[a].length + self.edges[b].length);
        let (ar, br) = (self.edges[a].rev, self.edges[b].rev);
        self.remove_from(a_to, ar);
        self.remove_from(b_to, br);
        self.add_edge(a_to, c);
        if a_to != b_to {
            self.add_edge(b_to, c + 1);
        }
        c
    }

    fn angle_to(&self, a: usize, b: usize) -> f64 {
        let ang = |e: usize| {
            let cs = &self.edges[e].coords;
            ((cs[1][1] - cs[0][1]) as f64).atan2((cs[1][0] - cs[0][0]) as f64)
        };
        normalize(ang(a) - ang(b)).abs()
    }

    fn stroke_merge(&mut self) {
        for k in 0..self.output.len() {
            let edges = self.nodes[self.output[k]].edges.clone();
            if edges.len() < 2 {
                continue;
            }
            let mut pairs = vec![];
            for i in 0..edges.len() {
                for j in i + 1..edges.len() {
                    if edges[i] != self.edges[edges[j]].rev {
                        pairs.push((edges[i], edges[j], self.angle_to(edges[i], edges[j])));
                    }
                }
            }
            pairs.sort_by(|x, y| x.2.total_cmp(&y.2));
            let mut merged = vec![];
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
                if !self.edges[e].main {
                    continue;
                }
                let cs = simplify(&self.edges[e].coords, self.opts.tolerance);
                let mut back = cs.clone();
                back.reverse();
                let r = self.edges[e].rev;
                self.edges[r].coords = back;
                let collapsed = cs.len() < 2 || (cs.len() == 2 && cs[0] == cs[1]);
                self.edges[e].coords = cs;
                if collapsed {
                    gone.push(e);
                }
            }
        }
        for e in gone {
            self.remove_edge(e);
        }
    }

    fn remove_duplicated_edges(&mut self) {
        for k in 0..self.output.len() {
            let edges = self.nodes[self.output[k]].edges.clone();
            let mut gone = vec![];
            for i in 0..edges.len() {
                for j in i + 1..edges.len() {
                    let (a, b) = (&self.edges[edges[i]], &self.edges[edges[j]]);
                    if b.to == a.to && a.coords == b.coords {
                        gone.push(edges[j]);
                    }
                }
            }
            for e in gone {
                self.remove_edge(e);
            }
        }
    }
}

/// The lines of each feature of layer `layer` merged by [`merge`] with the options `opts` gives
/// for it (none: left alone); a feature left with no line goes.
pub fn merge_layer(
    features: Vec<crate::vector::tiler::TileFeature>,
    layer: u8,
    opts: impl Fn(&crate::vector::tiler::TileFeature) -> Option<LineMerge>,
) -> Vec<crate::vector::tiler::TileFeature> {
    use crate::vector::tiler::TileGeom;
    let mut out = Vec::with_capacity(features.len());
    for mut f in features {
        if f.layer == layer
            && let Some(o) = opts(&f)
            && let TileGeom::Lines(ls) = f.geom
        {
            let ls = merge(ls, &o);
            if ls.is_empty() {
                continue;
            }
            f.geom = TileGeom::Lines(ls);
        }
        out.push(f);
    }
    out
}
