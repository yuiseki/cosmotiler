//! Plane geometry on face coordinates: cutting at a tile's edge and simplifying.

pub type Pt = [f64; 2];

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
    let at = |t: f64| if t == 0.0 { a } else if t == 1.0 { b } else { [a[0] + t * dx, a[1] + t * dy] };
    Some((at(t0), at(t1), t1 < 1.0))
}

/// Douglas-Peucker: drop points closer than `tol` to the line through their kept neighbours.
/// Keeps the first and the last point.
pub fn simplify(pts: &[Pt], tol: f64) -> Vec<Pt> {
    if pts.len() <= 2 {
        return pts.to_vec();
    }
    let mut keep = vec![false; pts.len()];
    keep[0] = true;
    keep[pts.len() - 1] = true;
    let mut stack = vec![(0usize, pts.len() - 1)];
    let tol2 = tol * tol;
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

fn seg_dist2(p: Pt, a: Pt, b: Pt) -> f64 {
    let (dx, dy) = (b[0] - a[0], b[1] - a[1]);
    let l2 = dx * dx + dy * dy;
    let t = if l2 == 0.0 { 0.0 } else { (((p[0] - a[0]) * dx + (p[1] - a[1]) * dy) / l2).clamp(0.0, 1.0) };
    let (ex, ey) = (a[0] + t * dx - p[0], a[1] + t * dy - p[1]);
    ex * ex + ey * ey
}
