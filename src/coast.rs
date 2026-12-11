//! Land polygons from OpenStreetMap coastlines (natural=coastline: land on the left).
//!
//! Closed coastlines are islands (counter-clockwise) or water inside land (clockwise). In a regional
//! extract, coastlines run out at its edge: those are closed by walking the data's bounding box
//! counter-clockwise, which keeps the land on the left. Without any coastline the whole box is land.

use crate::geom::{Pt, Rect, signed_area};
use crate::osm::{Polygon, assemble_open, contains};

pub fn land(chains: Vec<Vec<Pt>>, b: &Rect) -> Vec<Polygon> {
    let box_ring = vec![[b.x0, b.y0], [b.x1, b.y0], [b.x1, b.y1], [b.x0, b.y1], [b.x0, b.y0]];
    if chains.is_empty() {
        return vec![(box_ring, vec![])];
    }
    let (closed, open) = assemble_open(chains);
    let mut outers: Vec<Vec<Pt>> = vec![];
    let mut holes: Vec<Vec<Pt>> = vec![];
    for r in closed {
        if signed_area(&r) > 0.0 { outers.push(r) } else { holes.push(r) }
    }
    outers.extend(close_along_box(open, b));
    let mut polys: Vec<Polygon> = outers.into_iter().map(|o| (o, vec![])).collect();
    for h in holes {
        if let Some(p) = polys.iter_mut().find(|(o, _)| contains(o, h[0])) {
            p.1.push(h);
        }
    }
    polys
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
