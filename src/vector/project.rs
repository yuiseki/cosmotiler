//! Lines and rings from longitude/latitude to face coordinates (SPEC.md section 5, vector):
//! an edge is straight in longitude/latitude, so where it bends in face coordinates points are added.

use crate::geom::Pt;
use crate::hpx::{FaceXY, to_face};

/// A quarter of a pixel of a 4096 extent tile at Norder 12, in face units.
pub const TOL: f64 = 1.0 / (4096.0 * 4096.0 * 4.0);

/// The pieces of a line, one per face it runs through, in order.
pub fn project_line(line: &[Pt], tol: f64) -> Vec<(u8, Vec<Pt>)> {
    project_line_by(|lat| lat, line, tol)
}

/// [`project_line`] for faces cut by another latitude, `cut_lat` of the one given (the authalic
/// one of a geodetic one). Edges are straight in the latitude given: every point added to one is
/// converted itself.
pub fn project_line_by(cut_lat: impl Fn(f64) -> f64, line: &[Pt], tol: f64) -> Vec<(u8, Vec<Pt>)> {
    let mut out: Vec<(u8, Vec<Pt>)> = vec![];
    if line.is_empty() {
        return out;
    }
    let vertex = |ll: Pt| {
        let cut = cut_lat(ll[1]);
        End { ll, cut, at: to_face(ll[0], cut) }
    };
    let mut prev = vertex(line[0]);
    out.push((prev.at.face, vec![[prev.at.x, prev.at.y]]));
    for &ll in &line[1..] {
        let next = vertex(unwrap_lon(prev.ll, ll));
        edge(&cut_lat, prev, next, tol, 0, &mut out);
        prev = next;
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

/// An end of an edge: as given, the latitude faces are cut by, and where it is in its face.
#[derive(Clone, Copy)]
struct End {
    ll: Pt,
    cut: f64,
    at: FaceXY,
}

/// Edges longer than this in longitude or latitude, in degrees, are looked at in three places and
/// not only in the middle, where one that bends both ways (an S) can meet its chord.
const LONG_EDGE: f64 = 1.0;

/// Over less than this, in degrees, the authalic latitude is as good as linear: the mean of two is
/// within 1 mm (a hundredth of [`TOL`]) of that of the middle, and saves converting it.
const LINEAR_LAT: f64 = 0.02;

fn edge(cut_lat: &impl Fn(f64) -> f64, a: End, b: End, tol: f64, depth: u32, out: &mut Vec<(u8, Vec<Pt>)>) {
    if a.at.face != b.at.face && depth >= 48 {
        // The two ends sit on either side of a face edge: end here, start the next face.
        out.last_mut().unwrap().1.push(snap(a.at));
        out.push((b.at.face, vec![snap(b.at), [b.at.x, b.at.y]]));
        return;
    }
    let ll = [(a.ll[0] + b.ll[0]) / 2.0, (a.ll[1] + b.ll[1]) / 2.0];
    let cut = if (b.ll[1] - a.ll[1]).abs() < LINEAR_LAT { (a.cut + b.cut) / 2.0 } else { cut_lat(ll[1]) };
    let mid = End { ll, cut, at: to_face(ll[0], cut) };
    let strays = |t: f64, p: FaceXY| {
        let chord = [a.at.x + (b.at.x - a.at.x) * t, a.at.y + (b.at.y - a.at.y) * t];
        p.face != a.at.face || (p.x - chord[0]).powi(2) + (p.y - chord[1]).powi(2) > tol * tol
    };
    let (dlon, dlat) = (b.ll[0] - a.ll[0], b.ll[1] - a.ll[1]);
    let bends = || {
        let chord = [(a.at.x + b.at.x) / 2.0, (a.at.y + b.at.y) / 2.0];
        (mid.at.x - chord[0]).powi(2) + (mid.at.y - chord[1]).powi(2) > tol * tol
            || (dlon.abs().max(dlat.abs()) > LONG_EDGE && [0.25, 0.75].iter().any(|&t| strays(t, to_face(a.ll[0] + dlon * t, cut_lat(a.ll[1] + dlat * t)))))
    };
    // An edge that ends in another face, or leaves its face and comes back, is split there too.
    if a.at.face != b.at.face || mid.at.face != a.at.face || (depth < 20 && bends()) {
        edge(cut_lat, a, mid, tol, depth + 1, out);
        edge(cut_lat, mid, b, tol, depth + 1, out);
        return;
    }
    out.last_mut().unwrap().1.push([b.at.x, b.at.y]);
}

/// A point next to a face edge, put on it.
fn snap(p: FaceXY) -> Pt {
    let e = 1e-9;
    let s = |v: f64| {
        if v < e {
            0.0
        } else if v > 1.0 - e {
            1.0
        } else {
            v
        }
    };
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
    chains.into_iter().map(|(face, cs)| (face, crate::coast::land(cs, &unit))).filter(|(_, ps)| !ps.is_empty()).collect()
}
