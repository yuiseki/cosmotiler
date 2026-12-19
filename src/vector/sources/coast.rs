//! Land polygons from OpenStreetMap coastlines (natural=coastline: land on the left).
//!
//! Closed coastlines are islands (counter-clockwise) or water inside land (clockwise). Coastlines
//! are cut at the edge of the box (the extract's bounds, or its data's bounding box): those that
//! run out at the edge are closed by walking the box counter-clockwise, which keeps the land on the
//! left. Without any coastline the whole box is land.
//!
//! A coastline can also stop inside the box: where a way is missing (a small gap, joined here), or
//! in an extract that holds pieces of a coast far from its own area, without the bounds that would
//! cut them away. Those ends are taken out to the nearest edge, a guess that can cross land and
//! other coasts; `land_counted` says how many there were.

use rayon::prelude::*;

use crate::vector::geom::{Polygon, Pt, Rect, assemble_open, clip_line, contains, signed_area};

/// Flat Y-band spatial index for fast exact point-in-ring tests on large coastline polygons
/// (e.g. planet-scale ocean polygons with tens of millions of vertices queried by ~700k islands).
struct RingIndex {
    bb: Rect,
    y0: f64,
    inv_dy: f64,
    /// CSR offsets per Y-band (`nbands + 1` entries); empty when the ring is small enough for direct scan.
    offsets: Vec<u32>,
    /// Edge start indices into the ring (`ring[e] -> ring[e + 1]`).
    edges: Vec<u32>,
}

impl RingIndex {
    fn build(ring: &[Pt]) -> Self {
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
        let band_of = |y: f64| -> usize {
            (((y - bb.y0) * inv_dy).floor() as isize).clamp(0, nbands as isize - 1) as usize
        };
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
    fn contains(&self, ring: &[Pt], p: Pt) -> bool {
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

/// Ends of coastlines inside the box closer than this (in the box's units: degrees for an extract)
/// are joined, end to start, as a way left out between them. Gaps of up to 0.02 degree were seen
/// in the pieces of Hudson Bay's coast in an extract around Lake Superior.
pub const GAP: f64 = 0.03;

pub fn land(chains: Vec<Vec<Pt>>, b: &Rect) -> Vec<Polygon> {
    land_counted(chains, b, 0.0).0
}

/// Water from coastlines in the box: what the land ([`land_counted`]) leaves of it. Each piece of
/// water is the box or a hole of the land, less the land directly inside it. Without any
/// coastline there is none.
pub fn water(chains: Vec<Vec<Pt>>, b: &Rect, gap: f64) -> Vec<Polygon> {
    if chains.is_empty() {
        return vec![];
    }
    let land = land_counted(chains.clone(), b, gap).0;
    water_from(chains, &land, b, gap)
}

/// Water from the coastlines `chains` that made `land` in the box. Where coasts run to the edge,
/// it is made as the land is, with the coastlines turned round (water on their left): it then
/// meets the edge without holes along it. Else it is what the land leaves of the box
/// ([`water_of`]), which tells a box of sea with islands from one of land with lakes.
pub fn water_from(chains: Vec<Vec<Pt>>, land: &[Polygon], b: &Rect, gap: f64) -> Vec<Polygon> {
    let box_area = (b.x1 - b.x0) * (b.y1 - b.y0);
    let to_edge = land.iter().any(|(o, _)| o.iter().any(|&p| on_edge(p, b)) && signed_area(o) < box_area * (1.0 - 1e-12));
    if !to_edge {
        return water_of(land, b);
    }
    let turned = chains
        .into_iter()
        .map(|mut c| {
            c.reverse();
            c
        })
        .collect();
    land_counted(turned, b, gap).0
}

/// What `land` (made by [`land_counted`] in the box `b`) leaves of the box.
pub fn water_of(land: &[Polygon], b: &Rect) -> Vec<Polygon> {
    let box_ring = vec![[b.x0, b.y0], [b.x1, b.y0], [b.x1, b.y1], [b.x0, b.y1], [b.x0, b.y0]];
    let box_area = signed_area(&box_ring);
    let turned = |r: &Vec<Pt>| -> Vec<Pt> { r.iter().rev().copied().collect() };
    // The box first, then the land's holes, counter-clockwise, each with its area.
    let mut water: Vec<(Polygon, f64)> = vec![((box_ring, vec![]), box_area)];
    for (_, holes) in land {
        for h in holes {
            let h = turned(h);
            let a = signed_area(&h);
            water.push(((h, vec![]), a));
        }
    }
    // Build spatial indices for land-hole water polygons (index 1..).
    let indices: Vec<RingIndex> = water[1..].par_iter().map(|((r, _), _)| RingIndex::build(r)).collect();
    let mut full_box_land = false;
    let mut non_full: Vec<&Vec<Pt>> = Vec::with_capacity(land.len());
    for (o, _) in land {
        if signed_area(o) >= box_area * (1.0 - 1e-12) {
            full_box_land = true;
        } else {
            non_full.push(o);
        }
    }
    if full_box_land {
        water[0].1 = 0.0;
    }
    let owners: Vec<usize> = non_full
        .par_iter()
        .map(|o| {
            let p0 = o[0];
            (1..water.len())
                .filter(|&k| indices[k - 1].contains(&water[k].0.0, p0))
                .min_by(|&a, &c| water[a].1.total_cmp(&water[c].1))
                .unwrap_or(0)
        })
        .collect();
    for (o, k) in non_full.into_iter().zip(owners) {
        water[k].0.1.push(turned(o));
    }
    water.into_iter().filter(|(_, a)| *a > 0.0).map(|(p, _)| p).collect()
}

/// Land from coastlines in the box, joining ends inside the box closer than `gap`; with the number
/// of ends left inside the box (taken out to its edge, which can be wrong).
pub fn land_counted(chains: Vec<Vec<Pt>>, b: &Rect, gap: f64) -> (Vec<Polygon>, usize) {
    let box_ring = vec![[b.x0, b.y0], [b.x1, b.y0], [b.x1, b.y1], [b.x0, b.y1], [b.x0, b.y0]];
    if chains.is_empty() {
        return (vec![(box_ring, vec![])], 0);
    }
    let (closed, open) = assemble_open(chains);
    let (mut closed, open) = cut_to_box(closed, open, b);
    let (joined, open) = join_gaps(open, b, gap);
    closed.extend(joined);
    let inside_ends = open.iter().map(|c| !on_edge(c[0], b) as usize + !on_edge(c[c.len() - 1], b) as usize).sum();
    let mut outers: Vec<Vec<Pt>> = vec![];
    let mut holes: Vec<Vec<Pt>> = vec![];
    for r in closed {
        if signed_area(&r) > 0.0 { outers.push(r) } else { holes.push(r) }
    }
    if open.is_empty() && outers.is_empty() {
        // No coast crosses the box and no island is in it: land, but for any water inside it.
        outers.push(box_ring);
    }
    outers.extend(close_along_box(open, b));
    let mut polys: Vec<Polygon> = outers.into_iter().map(|o| (o, vec![])).collect();
    if !holes.is_empty() && !polys.is_empty() {
        let indices: Vec<RingIndex> = polys.par_iter().map(|(o, _)| RingIndex::build(o)).collect();
        let owners: Vec<Option<usize>> = holes
            .par_iter()
            .map(|h| {
                let p0 = h[0];
                polys
                    .iter()
                    .enumerate()
                    .find(|&(idx, (o, _))| indices[idx].contains(o, p0))
                    .map(|(idx, _)| idx)
            })
            .collect();
        for (h, owner) in holes.into_iter().zip(owners) {
            if let Some(idx) = owner {
                polys[idx].1.push(h);
            }
        }
    }
    (polys, inside_ends)
}

fn on_edge(p: Pt, b: &Rect) -> bool {
    p[0] == b.x0 || p[0] == b.x1 || p[1] == b.y0 || p[1] == b.y1
}

/// A point the clipping put next to the edge, put onto it.
fn snap(mut p: Pt, b: &Rect) -> Pt {
    let e = 1e-9 * (b.x1 - b.x0).max(b.y1 - b.y0);
    for (v, lo, hi) in [(0, b.x0, b.x1), (1, b.y0, b.y1)] {
        if (p[v] - lo).abs() <= e {
            p[v] = lo;
        }
        if (p[v] - hi).abs() <= e {
            p[v] = hi;
        }
    }
    p
}

/// Rings and chains cut to the box: the rings inside it whole, and the pieces inside of the rest,
/// as chains from edge to edge (or from an end inside the box).
fn cut_to_box(closed: Vec<Vec<Pt>>, open: Vec<Vec<Pt>>, b: &Rect) -> (Vec<Vec<Pt>>, Vec<Vec<Pt>>) {
    let inside = |p: &Pt| p[0] > b.x0 && p[0] < b.x1 && p[1] > b.y0 && p[1] < b.y1;
    let mut rings = vec![];
    let mut chains = vec![];
    let cut = |line: &[Pt], chains: &mut Vec<Vec<Pt>>| {
        for mut piece in clip_line(line, b) {
            let n = piece.len();
            piece[0] = snap(piece[0], b);
            piece[n - 1] = snap(piece[n - 1], b);
            if piece.len() >= 2 && !(piece.len() == 2 && piece[0] == piece[1]) {
                chains.push(piece);
            }
        }
    };
    for r in closed {
        if r.iter().all(inside) {
            rings.push(r);
            continue;
        }
        // Start the ring at a point not inside, so that no piece runs over its start.
        let k = r.iter().position(|p| !inside(p)).unwrap();
        let mut line: Vec<Pt> = r[k..r.len() - 1].to_vec();
        line.extend_from_slice(&r[..=k]);
        cut(&line, &mut chains);
    }
    for c in open {
        if c.iter().all(inside) {
            chains.push(c);
        } else {
            cut(&c, &mut chains);
        }
    }
    (rings, chains)
}

/// Chains whose end lies inside the box joined to the chain that starts nearest to it inside the
/// box, within `gap` (its own start too: then it closes). Returns the rings so closed, and the
/// chains left open.
fn join_gaps(mut open: Vec<Vec<Pt>>, b: &Rect, gap: f64) -> (Vec<Vec<Pt>>, Vec<Vec<Pt>>) {
    let mut rings = vec![];
    if gap <= 0.0 {
        return (rings, open);
    }
    loop {
        // The nearest pair (end of i, start of j) inside the box, j == i closing i on itself.
        let mut best: Option<(usize, usize, f64)> = None;
        for (i, c) in open.iter().enumerate() {
            let e = c[c.len() - 1];
            if on_edge(e, b) {
                continue;
            }
            for (j, o) in open.iter().enumerate() {
                if on_edge(o[0], b) {
                    continue;
                }
                let d = (o[0][0] - e[0]).hypot(o[0][1] - e[1]);
                if d <= gap && best.is_none_or(|(_, _, bd)| d < bd) {
                    best = Some((i, j, d));
                }
            }
        }
        let Some((i, j, _)) = best else { break };
        if i == j {
            let mut c = open.swap_remove(i);
            c.push(c[0]);
            rings.push(c);
        } else {
            let next = std::mem::take(&mut open[j]);
            open[i].extend(next);
            open.swap_remove(j);
        }
    }
    (rings, open)
}

/// The point of the box's edge nearest to p.
fn onto_edge(p: Pt, b: &Rect) -> Pt {
    let x = p[0].clamp(b.x0, b.x1);
    let y = p[1].clamp(b.y0, b.y1);
    let d = [y - b.y0, b.x1 - x, b.y1 - y, x - b.x0];
    match (0..4).min_by(|&i, &j| d[i].total_cmp(&d[j])).unwrap() {
        0 => [x, b.y0],
        1 => [b.x1, y],
        2 => [x, b.y1],
        _ => [b.x0, y],
    }
}

/// Distance along the box's edge, counter-clockwise from its south-west corner, of the point of
/// the edge nearest to p.
fn perimeter(p: Pt, b: &Rect) -> f64 {
    let (w, h) = (b.x1 - b.x0, b.y1 - b.y0);
    let x = p[0].clamp(b.x0, b.x1);
    let y = p[1].clamp(b.y0, b.y1);
    let d = [y - b.y0, b.x1 - x, b.y1 - y, x - b.x0]; // south, east, north, west
    let i = (0..4).min_by(|&i, &j| d[i].total_cmp(&d[j])).unwrap();
    match i {
        0 => x - b.x0,
        1 => w + (y - b.y0),
        2 => w + h + (b.x1 - x),
        _ => 2.0 * w + h + (b.y1 - y),
    }
}

fn close_along_box(open: Vec<Vec<Pt>>, b: &Rect) -> Vec<Vec<Pt>> {
    let (w, h) = (b.x1 - b.x0, b.y1 - b.y0);
    let total = 2.0 * (w + h);
    let corners = [(w, [b.x1, b.y0]), (w + h, [b.x1, b.y1]), (2.0 * w + h, [b.x0, b.y1]), (total, [b.x0, b.y0])];
    let ccw = |from: f64, to: f64| (to - from).rem_euclid(total);
    let mut used = vec![false; open.len()];
    let mut rings = vec![];
    for first in 0..open.len() {
        if used[first] {
            continue;
        }
        used[first] = true;
        let mut ring = open[first].clone();
        loop {
            let te = perimeter(*ring.last().unwrap(), b);
            // The next chain start counter-clockwise from here, this ring's own start included.
            let next = (0..open.len())
                .filter(|&i| !used[i] || i == first)
                .min_by(|&i, &j| ccw(te, perimeter(open[i][0], b)).total_cmp(&ccw(te, perimeter(open[j][0], b))))
                .unwrap();
            let ts = perimeter(open[next][0], b);
            let d = ccw(te, ts);
            let mut passed: Vec<(f64, Pt)> = corners
                .iter()
                .map(|&(t, p)| (ccw(te, t.rem_euclid(total)), p))
                .filter(|&(dt, _)| dt > 0.0 && dt < d)
                .collect();
            passed.sort_by(|a, b| a.0.total_cmp(&b.0));
            // Out to the edge, along it, and in to the next chain's start.
            let push = |ring: &mut Vec<Pt>, p: Pt| if ring.last() != Some(&p) { ring.push(p) };
            let out = onto_edge(*ring.last().unwrap(), b);
            push(&mut ring, out);
            for (_, p) in passed {
                push(&mut ring, p);
            }
            push(&mut ring, onto_edge(open[next][0], b));
            if next == first {
                let start = ring[0];
                if ring.last() != Some(&start) {
                    ring.push(start);
                }
                break;
            }
            used[next] = true;
            ring.extend_from_slice(&open[next]);
        }
        rings.push(ring);
    }
    rings
}
