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

use crate::vector::geom::{Polygon, Pt, Rect, RingIndex, assemble_open, clip_line, clip_polygon_with_tol, signed_area};

/// Ends of coastlines inside the box closer than this (in the box's units: degrees for an extract)
/// are joined, end to start, as a way left out between them. Gaps of up to 0.02 degree were seen
/// in the pieces of Hudson Bay's coast in an extract around Lake Superior.
pub const GAP: f64 = 0.03;

pub fn land(chains: Vec<Vec<Pt>>, b: &Rect) -> Vec<Polygon> {
    land_counted(chains, b, 0.0).0
}

/// Polygons with more than `max_points` points, split along the edges of Web Mercator tiles (up
/// to zoom 6, the box `b` in longitude/latitude) until each piece has at most that many or lies in
/// one tile of zoom 6. The ocean of the planet is one polygon with the land as holes: cut whole,
/// one thread would make all its tiles, holding them in memory. The pieces meet along tile edges,
/// so from zoom 6 on no tile has a seam inside it.
pub fn split_on_tiles(polys: Vec<Polygon>, b: &Rect, max_points: usize) -> Vec<Polygon> {
    polys.into_par_iter().flat_map(|p| split_in(p, b, 0, 0, 0, max_points)).collect()
}

fn split_in(p: Polygon, b: &Rect, z: u8, x: u32, y: u32, max_points: usize) -> Vec<Polygon> {
    let points = p.0.len() + p.1.iter().map(|h| h.len()).sum::<usize>();
    if points <= max_points || z >= 6 {
        return vec![p];
    }
    let n = 1u32 << (z + 1);
    let lon = |x: u32| x as f64 / n as f64 * 360.0 - 180.0;
    let lat = |y: u32| match y {
        0 => 90.0,
        y if y == n => -90.0,
        y => (std::f64::consts::PI * (1.0 - 2.0 * y as f64 / n as f64)).sinh().atan().to_degrees(),
    };
    let kids: Vec<(u32, u32)> = vec![(2 * x, 2 * y), (2 * x + 1, 2 * y), (2 * x, 2 * y + 1), (2 * x + 1, 2 * y + 1)];
    kids.into_par_iter()
        .flat_map(|(cx, cy)| {
            let r = Rect { x0: lon(cx).max(b.x0), x1: lon(cx + 1).min(b.x1), y0: lat(cy + 1).max(b.y0), y1: lat(cy).min(b.y1) };
            if r.x0 >= r.x1 || r.y0 >= r.y1 {
                return vec![];
            }
            let pieces = if p.0.iter().all(|q| q[0] >= r.x0 && q[0] <= r.x1 && q[1] >= r.y0 && q[1] <= r.y1) {
                vec![p.clone()]
            } else {
                // Nothing dropped as a needle: the pieces are cut to tiles again, each at its zoom.
                clip_polygon_with_tol(&p.0, &p.1, &r, 0.0)
            };
            pieces.into_iter().flat_map(|q| split_in(q, b, z + 1, cx, cy, max_points)).collect::<Vec<_>>()
        })
        .collect()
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
    let (water, _, open) = land_parts(turned, b, gap);
    if open == 0 {
        // Every coast is a ring, some of them along the edge (as OpenStreetMap closes Antarctica
        // and the coasts across the antimeridian on the planet's box): what the land leaves.
        return water_of(land, b);
    }
    water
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
            (1..water.len()).filter(|&k| indices[k - 1].contains(&water[k].0.0, p0)).min_by(|&a, &c| water[a].1.total_cmp(&water[c].1)).unwrap_or(0)
        })
        .collect();
    for (o, k) in non_full.into_iter().zip(owners) {
        water[k].0.1.push(turned(o));
    }
    water.into_iter().filter(|(_, a)| *a > 0.0).map(|(p, _)| p).collect()
}

/// The highest latitude of Web Mercator, where water polygons end.
const MERCATOR_LAT: f64 = 85.0511287798066;

/// The land as what `water` (water polygons of the planet, in the layout of
/// [`crate::vector::sources::water_polygons`]) leaves of the box `b`. The land made from an
/// extract's coastlines ends where the extract's data ends; this one covers the land beyond it
/// too, as land polygons of the planet would.
///
/// It is made tile by tile of zoom 6, so that the pieces meet along tile edges and no tile from
/// zoom 6 on has a seam inside it, and each difference stays small. South of Web Mercator, where
/// there are no water polygons, all is land (Antarctica); north of it nothing is (the Arctic
/// Ocean).
pub fn land_from_water(water: &[Polygon], b: &Rect) -> Vec<Polygon> {
    use i_overlay::core::fill_rule::FillRule;
    use i_overlay::core::overlay_rule::OverlayRule;
    use i_overlay::float::single::SingleFloatOverlay;

    let rect = |r: &Rect| -> Vec<Pt> { vec![[r.x0, r.y0], [r.x1, r.y0], [r.x1, r.y1], [r.x0, r.y1], [r.x0, r.y0]] };
    let mut out = vec![];
    if b.y0 < -MERCATOR_LAT {
        let south = Rect { x0: b.x0, y0: b.y0, x1: b.x1, y1: b.y1.min(-MERCATOR_LAT) };
        if south.x0 < south.x1 && south.y0 < south.y1 {
            out.push((rect(&south), vec![]));
        }
    }
    let m = Rect { x0: b.x0, y0: b.y0.max(-MERCATOR_LAT), x1: b.x1, y1: b.y1.min(MERCATOR_LAT) };
    if m.x0 >= m.x1 || m.y0 >= m.y1 {
        return out;
    }
    // The tiles of zoom 6 that meet the box, each cut to it.
    const N: u32 = 64;
    let lon = |x: u32| x as f64 / N as f64 * 360.0 - 180.0;
    let lat = |y: u32| match y {
        0 => MERCATOR_LAT,
        N => -MERCATOR_LAT,
        y => (std::f64::consts::PI * (1.0 - 2.0 * y as f64 / N as f64)).sinh().atan().to_degrees(),
    };
    let mut cells = vec![];
    for x in 0..N {
        for y in 0..N {
            let c = Rect { x0: lon(x).max(m.x0), y0: lat(y + 1).max(m.y0), x1: lon(x + 1).min(m.x1), y1: lat(y).min(m.y1) };
            if c.x0 < c.x1 && c.y0 < c.y1 {
                cells.push(c);
            }
        }
    }
    let boxes: Vec<Rect> = water
        .iter()
        .map(|(o, _)| {
            let mut r = Rect { x0: f64::MAX, y0: f64::MAX, x1: f64::MIN, y1: f64::MIN };
            for p in o {
                r = Rect { x0: r.x0.min(p[0]), y0: r.y0.min(p[1]), x1: r.x1.max(p[0]), y1: r.y1.max(p[1]) };
            }
            r
        })
        .collect();
    // A ring for i_overlay: open, turning as `ccw` says.
    let ring = |r: &[Pt], ccw: bool| -> Vec<Pt> {
        let mut r = r.to_vec();
        if r.len() > 1 && r.first() == r.last() {
            r.pop();
        }
        if (signed_area_open(&r) > 0.0) != ccw {
            r.reverse();
        }
        r
    };
    let land: Vec<Polygon> = cells
        .par_iter()
        .flat_map_iter(|c| {
            let sea: Vec<Vec<Vec<Pt>>> = water
                .iter()
                .zip(&boxes)
                .filter(|(_, w)| w.x0 < c.x1 && w.x1 > c.x0 && w.y0 < c.y1 && w.y1 > c.y0)
                .map(|((o, hs), _)| std::iter::once(ring(o, true)).chain(hs.iter().map(|h| ring(h, false))).collect())
                .collect();
            if sea.is_empty() {
                return vec![(rect(c), vec![])];
            }
            let whole = vec![ring(&rect(c), true)];
            // The overlay snaps points to its own grid: those it left within a hair of the
            // tile's edges are put back on them, so that pieces of neighbouring tiles meet.
            let eps = 1e-7;
            let snap = |p: Pt| -> Pt {
                let on = |v: f64, lo: f64, hi: f64| {
                    if (v - lo).abs() < eps {
                        lo
                    } else if (v - hi).abs() < eps {
                        hi
                    } else {
                        v.clamp(lo, hi)
                    }
                };
                [on(p[0], c.x0, c.x1), on(p[1], c.y0, c.y1)]
            };
            whole
                .overlay(&sea, OverlayRule::Difference, FillRule::NonZero)
                .into_iter()
                .filter_map(|shape| {
                    let mut rings = shape.into_iter().enumerate().map(|(i, r)| {
                        let mut r: Vec<Pt> = ring(&r.into_iter().map(snap).collect::<Vec<_>>(), i == 0);
                        r.dedup();
                        if r.first() != r.last() {
                            r.push(r[0]);
                        }
                        r
                    });
                    let outer = rings.next()?;
                    if outer.len() < 4 || signed_area(&outer) < 1e-13 {
                        return None;
                    }
                    Some((outer, rings.filter(|h| h.len() >= 4).collect()))
                })
                .collect::<Vec<Polygon>>()
        })
        .collect();
    out.extend(land);
    out
}

/// The signed area of a ring given without its closing point.
fn signed_area_open(r: &[Pt]) -> f64 {
    let n = r.len();
    (0..n).map(|i| r[i][0] * r[(i + 1) % n][1] - r[(i + 1) % n][0] * r[i][1]).sum::<f64>() / 2.0
}

/// Land from coastlines in the box, joining ends inside the box closer than `gap`; with the number
/// of ends left inside the box (taken out to its edge, which can be wrong).
pub fn land_counted(chains: Vec<Vec<Pt>>, b: &Rect, gap: f64) -> (Vec<Polygon>, usize) {
    let (polys, inside, _) = land_parts(chains, b, gap);
    (polys, inside)
}

/// [`land_counted`], with the number of coasts left open after cutting to the box and joining gaps.
fn land_parts(chains: Vec<Vec<Pt>>, b: &Rect, gap: f64) -> (Vec<Polygon>, usize, usize) {
    let box_ring = vec![[b.x0, b.y0], [b.x1, b.y0], [b.x1, b.y1], [b.x0, b.y1], [b.x0, b.y0]];
    if chains.is_empty() {
        return (vec![(box_ring, vec![])], 0, 0);
    }
    let (closed, open) = assemble_open(chains);
    let (mut closed, open) = cut_to_box(closed, open, b);
    let (joined, open) = join_gaps(open, b, gap);
    closed.extend(joined);
    let n_open = open.len();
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
                polys.iter().enumerate().find(|&(idx, (o, _))| indices[idx].contains(o, p0)).map(|(idx, _)| idx)
            })
            .collect();
        for (h, owner) in holes.into_iter().zip(owners) {
            if let Some(idx) = owner {
                polys[idx].1.push(h);
            }
        }
    }
    (polys, inside_ends, n_open)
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
        let mut pieces = vec![];
        cut(&line, &mut pieces);
        if let [piece] = pieces.as_slice()
            && piece.len() >= 4
            && piece[0] == piece[piece.len() - 1]
        {
            // On the edge but not beyond it: still a ring.
            rings.extend(pieces);
            continue;
        }
        chains.extend(pieces);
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
            let next =
                (0..open.len()).filter(|&i| !used[i] || i == first).min_by(|&i, &j| ccw(te, perimeter(open[i][0], b)).total_cmp(&ccw(te, perimeter(open[j][0], b)))).unwrap();
            let ts = perimeter(open[next][0], b);
            let d = ccw(te, ts);
            let mut passed: Vec<(f64, Pt)> = corners.iter().map(|&(t, p)| (ccw(te, t.rem_euclid(total)), p)).filter(|&(dt, _)| dt > 0.0 && dt < d).collect();
            passed.sort_by(|a, b| a.0.total_cmp(&b.0));
            // Out to the edge, along it, and in to the next chain's start.
            let push = |ring: &mut Vec<Pt>, p: Pt| {
                if ring.last() != Some(&p) {
                    ring.push(p)
                }
            };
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
        // A line across and back the same way encloses nothing.
        if ring.len() >= 4 {
            rings.push(ring);
        }
    }
    rings
}
