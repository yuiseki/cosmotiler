//! Lines and rings from longitude/latitude to face coordinates (SPEC.md section 5, vector):
//! an edge is straight in longitude/latitude, so where it bends in face coordinates points are added.

use crate::geom::Pt;
use crate::hpx::{FaceXY, to_face};

/// A quarter of a pixel of a 4096 extent tile at Norder 12, in face units.
pub const TOL: f64 = 1.0 / (4096.0 * 4096.0 * 4.0);

/// The pieces of a line, one per face it runs through, in order.
pub fn project_line(line: &[Pt], tol: f64) -> Vec<(u8, Vec<Pt>)> {
    let mut out: Vec<(u8, Vec<Pt>)> = vec![];
    if line.is_empty() {
        return out;
    }
    let first = to_face(line[0][0], line[0][1]);
    out.push((first.face, vec![[first.x, first.y]]));
    let mut prev = (line[0], first);
    for &ll in &line[1..] {
        let ll = unwrap_lon(prev.0, ll);
        let f = to_face(ll[0], ll[1]);
        edge(prev, (ll, f), tol, 0, &mut out);
        prev = (ll, f);
    }
    out.retain(|(_, pts)| pts.len() >= 2);
    out
}

/// A closed ring that lies in one face, or None when it runs across faces.
pub fn project_ring(ring: &[Pt], tol: f64) -> Option<(u8, Vec<Pt>)> {
    let mut pieces = project_line(ring, tol);
    if pieces.len() != 1 {
        return None;
    }
    let (face, mut pts) = pieces.pop().unwrap();
    // Unwrapping longitudes can leave the closing point a turn away; it projects the same.
    let n = pts.len();
    if n >= 2 {
        pts[n - 1] = pts[0];
    }
    Some((face, pts))
}

/// Longitude of b moved by whole turns to within 180 degrees of a.
fn unwrap_lon(a: Pt, b: Pt) -> Pt {
    let mut lon = b[0];
    while lon - a[0] > 180.0 {
        lon -= 360.0;
    }
    while lon - a[0] < -180.0 {
        lon += 360.0;
    }
    [lon, b[1]]
}

fn edge(a: (Pt, FaceXY), b: (Pt, FaceXY), tol: f64, depth: u32, out: &mut Vec<(u8, Vec<Pt>)>) {
    let mid_ll = [(a.0[0] + b.0[0]) / 2.0, (a.0[1] + b.0[1]) / 2.0];
    if a.1.face != b.1.face {
        if depth >= 48 {
            // The two ends sit on either side of a face edge: end here, start the next face.
            out.last_mut().unwrap().1.push(snap(a.1));
            out.push((b.1.face, vec![snap(b.1), [b.1.x, b.1.y]]));
            return;
        }
        let mid = to_face(mid_ll[0], mid_ll[1]);
        edge(a, (mid_ll, mid), tol, depth + 1, out);
        edge((mid_ll, mid), b, tol, depth + 1, out);
        return;
    }
    let mid = to_face(mid_ll[0], mid_ll[1]);
    let chord = [(a.1.x + b.1.x) / 2.0, (a.1.y + b.1.y) / 2.0];
    if depth < 20 && mid.face == a.1.face && ((mid.x - chord[0]).powi(2) + (mid.y - chord[1]).powi(2)) > tol * tol {
        edge(a, (mid_ll, mid), tol, depth + 1, out);
        edge((mid_ll, mid), b, tol, depth + 1, out);
        return;
    }
    if mid.face != a.1.face {
        // Leaves the face and comes back within one edge: split there too.
        edge(a, (mid_ll, mid), tol, depth + 1, out);
        edge((mid_ll, mid), b, tol, depth + 1, out);
        return;
    }
    out.last_mut().unwrap().1.push([b.1.x, b.1.y]);
}

/// A point next to a face edge, put on it.
fn snap(p: FaceXY) -> Pt {
    let e = 1e-9;
    let s = |v: f64| if v < e { 0.0 } else if v > 1.0 - e { 1.0 } else { v };
    let (x, y) = (s(p.x), s(p.y));
    if x != p.x || y != p.y {
        return [x, y];
    }
    // Not within e of an edge: put the nearest coordinate on its edge.
    let d = [p.x, 1.0 - p.x, p.y, 1.0 - p.y];
    let i = (0..4).min_by(|&i, &j| d[i].total_cmp(&d[j])).unwrap();
    match i {
        0 => [0.0, p.y],
        1 => [1.0, p.y],
        2 => [p.x, 0.0],
        _ => [p.x, 1.0],
    }
}

/// A polygon (counter-clockwise outer ring, clockwise holes, in longitude/latitude) in face
/// coordinates: one entry per face it covers part of, with that part as polygons. A polygon in one
/// face keeps its rings. One across face edges is cut: every ring is split where it crosses an edge
/// (project_line), and in each face the pieces are closed along the face's edge, counter-clockwise,
/// so the inside stays on the left (as coastlines are closed along a box in coast::land).
///
/// Not handled: a face that the polygon covers whole, with no ring running through it.
pub fn project_polygon(outer: &[Pt], holes: &[Vec<Pt>], tol: f64) -> Vec<(u8, Vec<crate::vector::geom::Polygon>)> {
    polygon_from_lines(outer, holes, |r| project_line(r, tol))
}

/// A projected ring ends where it starts: unwrapping longitudes can leave its last point a turn
/// away, which projects the same but for rounding.
fn closes(pts: &[Pt]) -> bool {
    let (a, b) = (pts[0], pts[pts.len() - 1]);
    pts.len() >= 2 && (a[0] - b[0]).abs() < 1e-9 && (a[1] - b[1]).abs() < 1e-9
}

/// A polygon cut by a projection's `line`, which splits a line into pieces per face, every piece
/// that leaves a face ending on its edge (and the next starting on the edge of its face). A
/// polygon whose rings all stay in one face keeps them; else in each face the pieces are closed
/// along the face's edge, counter-clockwise.
pub fn polygon_from_lines(outer: &[Pt], holes: &[Vec<Pt>], line: impl Fn(&[Pt]) -> Vec<(u8, Vec<Pt>)>) -> Vec<(u8, Vec<crate::vector::geom::Polygon>)> {
    let ring_of = |r: &[Pt]| -> Option<(u8, Vec<Pt>)> {
        let mut pieces = line(r);
        if pieces.len() != 1 {
            return None;
        }
        let (face, mut pts) = pieces.pop().unwrap();
        if !closes(&pts) {
            return None;
        }
        let n = pts.len();
        pts[n - 1] = pts[0];
        Some((face, pts))
    };
    if let Some((face, o)) = ring_of(outer) {
        let hs: Vec<Option<(u8, Vec<Pt>)>> = holes.iter().map(|h| ring_of(h)).collect();
        if hs.iter().all(|h| h.as_ref().is_some_and(|(f, _)| *f == face)) {
            return vec![(face, vec![(o, hs.into_iter().map(|h| h.unwrap().1).collect())])];
        }
    }
    let mut chains: std::collections::BTreeMap<u8, Vec<Vec<Pt>>> = Default::default();
    for ring in std::iter::once(outer).chain(holes.iter().map(|h| h.as_slice())) {
        let mut pieces = line(ring);
        match pieces.len() {
            0 => {}
            1 => {
                // In one face: a closed ring, or (in Web Mercator) a ring around a pole, from one
                // edge of the face to the other, to be closed along the face's edge.
                let (face, mut pts) = pieces.pop().unwrap();
                if closes(&pts) {
                    let n = pts.len();
                    pts[n - 1] = pts[0];
                }
                chains.entry(face).or_default().push(pts);
            }
            _ => {
                // The ring starts and ends inside one face: its last piece and its first are one.
                if pieces[0].0 == pieces.last().unwrap().0 {
                    let (_, first) = pieces.remove(0);
                    pieces.last_mut().unwrap().1.extend_from_slice(&first[1..]);
                }
                for (face, pts) in pieces {
                    chains.entry(face).or_default().push(pts);
                }
            }
        }
    }
    let unit = crate::geom::Rect { x0: 0.0, y0: 0.0, x1: 1.0, y1: 1.0 };
    chains
        .into_iter()
        .map(|(face, cs)| (face, crate::coast::land(cs, &unit)))
        .filter(|(_, ps)| !ps.is_empty())
        .collect()
}
