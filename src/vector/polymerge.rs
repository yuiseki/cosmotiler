//! Merging the polygons of a tile that share their attributes and lie near each other, as
//! Planetiler's `FeatureMerge.mergeNearbyPolygons` (Apache-2.0) does: polygons within a distance
//! of one another are grouped; a group of several is grown by a buffer, unioned and shrunk back
//! (mitred joins, as Planetiler's JTS buffer); then polygons and holes are kept by area.
//!
//! The union and the offsets are i_overlay's. Coordinates are a tile's 4096 grid; distances and
//! areas are in pixels of a 256-pixel tile.

use std::cell::RefCell;

use i_overlay::core::fill_rule::FillRule;
use i_overlay::core::overlay::{Overlay, ShapeType};
use i_overlay::core::overlay_rule::OverlayRule;
use i_overlay::core::simplify::Simplify;
use i_overlay::float::simplify::SimplifyShape;
use i_overlay::i_float::int::point::IntPoint;
use i_overlay::i_shape::flat::buffer::FlatContoursBuffer;
use i_overlay::mesh::float::outline::offset::OutlineOffset;
use i_overlay::mesh::float::style::{LineJoin, OutlineStyle};
use i_overlay::mesh::int::outline::offset::IntOutlineOffset;
use i_overlay::mesh::int::style::{IntLineJoin, IntOutlineStyle};
use i_overlay::mesh::math::MathMode;
use rayon::prelude::*;

/// A polygon: its outer ring, then its holes.
pub type Poly = Vec<Vec<[i32; 2]>>;

const PX: f64 = 16.0;
/// Sub-grid integer scale for i_overlay's integer engine (1 tile grid unit = 64 int units;
/// 1 pixel = 1024 int units, so 0.0625 px = 64 int units and 0.5 px = 512 int units).
const INT_SCALE: i32 = 64;
const INT_SCALE_SHIFT: u32 = 6;
/// Safe maximum absolute grid coordinate before scaling by `INT_SCALE` (with miter padding).
const MAX_SAFE_GRID: i32 = 1_000_000;

type P = [f64; 2];

#[inline]
fn ring_twice_area_i64(r: &[[i32; 2]]) -> i64 {
    let n = r.len();
    if n < 3 {
        return 0;
    }
    let mut sum: i64 = 0;
    let mut prev = r[n - 1];
    for &cur in r {
        sum += prev[0] as i64 * cur[1] as i64 - cur[0] as i64 * prev[1] as i64;
        prev = cur;
    }
    sum
}

#[inline]
fn bbox_i32(r: &[[i32; 2]]) -> [i32; 4] {
    let mut b = [i32::MAX, i32::MAX, i32::MIN, i32::MIN];
    for p in r {
        if p[0] < b[0] {
            b[0] = p[0];
        }
        if p[1] < b[1] {
            b[1] = p[1];
        }
        if p[0] > b[2] {
            b[2] = p[0];
        }
        if p[1] > b[3] {
            b[3] = p[1];
        }
    }
    b
}

#[inline]
fn box_area_px2(b: [i32; 4]) -> f64 {
    if b[0] > b[2] || b[1] > b[3] {
        return 0.0;
    }
    (b[2] as i64 - b[0] as i64) as f64 * (b[3] as i64 - b[1] as i64) as f64 / 256.0
}

/// Filter a single polygon in-place by outer and hole areas (in square pixels of a 256-px tile).
/// Avoids all float conversions and cloning on the common single-polygon path.
#[inline]
fn filter_single_poly(mut poly: Poly, min_area: f64, min_hole_area: f64) -> Option<Poly> {
    if poly.is_empty() {
        return None;
    }
    // area_px2 = |twice_area| / 512.0; keep iff area_px2 > min_area.
    let min_twice = min_area * 512.0;
    if (ring_twice_area_i64(&poly[0]).abs() as f64) <= min_twice {
        return None;
    }
    if min_hole_area > 0.0 && poly.len() > 1 {
        let mut i = 1;
        while i < poly.len() {
            if (ring_twice_area_i64(&poly[i]).abs() as f64) <= min_twice {
                poly.remove(i);
            } else {
                i += 1;
            }
        }
    }
    Some(poly)
}

fn px(r: &[[i32; 2]]) -> Vec<P> {
    r.iter().map(|p| [p[0] as f64 / PX, p[1] as f64 / PX]).collect()
}

fn signed(r: &[P]) -> f64 {
    let n = r.len();
    (0..n).map(|i| r[i][0] * r[(i + 1) % n][1] - r[(i + 1) % n][0] * r[i][1]).sum::<f64>() / 2.0
}

fn bbox(r: &[P]) -> [f64; 4] {
    let mut b = [f64::MAX, f64::MAX, f64::MIN, f64::MIN];
    for p in r {
        b = [b[0].min(p[0]), b[1].min(p[1]), b[2].max(p[0]), b[3].max(p[1])];
    }
    b
}

fn inside(r: &[P], p: P) -> bool {
    let mut c = false;
    let n = r.len();
    for i in 0..n {
        let (a, b) = (r[i], r[(i + 1) % n]);
        if (a[1] > p[1]) != (b[1] > p[1]) && p[0] < (b[0] - a[0]) * (p[1] - a[1]) / (b[1] - a[1]) + a[0] {
            c = !c;
        }
    }
    c
}

fn seg_dist2(p: P, a: P, b: P) -> f64 {
    let (dx, dy) = (b[0] - a[0], b[1] - a[1]);
    let l = dx * dx + dy * dy;
    let t = if l == 0.0 { 0.0 } else { (((p[0] - a[0]) * dx + (p[1] - a[1]) * dy) / l).clamp(0.0, 1.0) };
    let (x, y) = (a[0] + t * dx - p[0], a[1] + t * dy - p[1]);
    x * x + y * y
}

fn segs_cross(a: P, b: P, c: P, d: P) -> bool {
    let o = |p: P, q: P, r: P| (q[0] - p[0]) * (r[1] - p[1]) - (q[1] - p[1]) * (r[0] - p[0]);
    let (d1, d2, d3, d4) = (o(c, d, a), o(c, d, b), o(a, b, c), o(a, b, d));
    ((d1 > 0.0) != (d2 > 0.0)) && ((d3 > 0.0) != (d4 > 0.0))
}

/// Whether two polygons (rings in pixels) are within `d` of each other, as JTS's
/// `isWithinDistance`: overlapping, one inside the other, or edges that close.
///
/// Two points within `d` of each other, one on each polygon, both lie where the two boxes grown
/// by `d` meet: only the edges that reach there are compared, and those of `b` are put in a grid
/// so that an edge of `a` meets the ones near it only. (Two woods of ten thousand points each,
/// side by side, are a hundred million pairs of edges otherwise.)
fn within(a: &[Vec<P>], ba: [f64; 4], b: &[Vec<P>], bb: [f64; 4], d: f64) -> bool {
    if ba[0] - d > bb[2] || bb[0] - d > ba[2] || ba[1] - d > bb[3] || bb[1] - d > ba[3] {
        return false;
    }
    let holds = |poly: &[Vec<P>], p: P| inside(&poly[0], p) && !poly[1..].iter().any(|h| inside(h, p));
    if holds(a, b[0][0]) || holds(b, a[0][0]) {
        return true;
    }
    // Where the grown boxes meet.
    let (x0, y0) = (ba[0].max(bb[0]) - d, ba[1].max(bb[1]) - d);
    let (x1, y1) = (ba[2].min(bb[2]) + d, ba[3].min(bb[3]) + d);
    let reaches = |p: P, q: P| p[0].min(q[0]) <= x1 && p[0].max(q[0]) >= x0 && p[1].min(q[1]) <= y1 && p[1].max(q[1]) >= y0;
    let edges = |poly: &[Vec<P>]| -> Vec<(P, P)> {
        let mut out = vec![];
        for r in poly {
            for i in 0..r.len() {
                let (p, q) = (r[i], r[(i + 1) % r.len()]);
                if reaches(p, q) {
                    out.push((p, q));
                }
            }
        }
        out
    };
    let ea = edges(a);
    if ea.is_empty() {
        return false;
    }
    let eb = edges(b);
    if eb.is_empty() {
        return false;
    }
    let d2 = d * d;
    let close = |(p, q): (P, P), (r, s): (P, P)| segs_cross(p, q, r, s) || seg_dist2(p, r, s) <= d2 || seg_dist2(q, r, s) <= d2 || seg_dist2(r, p, q) <= d2 || seg_dist2(s, p, q) <= d2;
    if ea.len() * eb.len() <= 256 {
        return ea.iter().any(|&e| eb.iter().any(|&f| close(e, f)));
    }
    // The edges of `b` by the cells of a grid they pass (their boxes), about one edge a cell.
    let g = ((eb.len() as f64).sqrt().ceil() as usize).clamp(1, 512);
    let (w, h) = (((x1 - x0) / g as f64).max(f64::MIN_POSITIVE), ((y1 - y0) / g as f64).max(f64::MIN_POSITIVE));
    let cell = |v: f64, v0: f64, size: f64| (((v - v0) / size).floor().max(0.0) as usize).min(g - 1);
    let span = |(p, q): (P, P), grow: f64| {
        (
            cell(p[0].min(q[0]) - grow, x0, w),
            cell(p[0].max(q[0]) + grow, x0, w),
            cell(p[1].min(q[1]) - grow, y0, h),
            cell(p[1].max(q[1]) + grow, y0, h),
        )
    };
    // Counting sort into cells: starts, then the edges of each cell one after another.
    let mut starts = vec![0u32; g * g + 1];
    for &e in &eb {
        let (cx0, cx1, cy0, cy1) = span(e, 0.0);
        for cy in cy0..=cy1 {
            for cx in cx0..=cx1 {
                starts[cy * g + cx + 1] += 1;
            }
        }
    }
    for i in 0..g * g {
        starts[i + 1] += starts[i];
    }
    let mut next = starts.clone();
    let mut cells = vec![0u32; starts[g * g] as usize];
    for (i, &e) in eb.iter().enumerate() {
        let (cx0, cx1, cy0, cy1) = span(e, 0.0);
        for cy in cy0..=cy1 {
            for cx in cx0..=cx1 {
                cells[next[cy * g + cx] as usize] = i as u32;
                next[cy * g + cx] += 1;
            }
        }
    }
    for &e in &ea {
        let (cx0, cx1, cy0, cy1) = span(e, d);
        for cy in cy0..=cy1 {
            for cx in cx0..=cx1 {
                let c = cy * g + cx;
                if cells[starts[c] as usize..starts[c + 1] as usize].iter().any(|&i| close(e, eb[i as usize])) {
                    return true;
                }
            }
        }
    }
    false
}

fn find(parent: &mut [usize], i: usize) -> usize {
    let mut r = i;
    while parent[r] != r {
        r = parent[r];
    }
    let mut i = i;
    while parent[i] != r {
        let next = parent[i];
        parent[i] = r;
        i = next;
    }
    r
}

/// A shape for i_overlay: outer counter-clockwise, holes clockwise, open rings.
fn shape(poly: &[Vec<P>]) -> Vec<Vec<P>> {
    poly.iter()
        .enumerate()
        .map(|(i, r)| {
            let mut r: Vec<P> = r.clone();
            if r.len() > 1 && r.first() == r.last() {
                r.pop();
            }
            if (signed(&r) > 0.0) != (i == 0) {
                r.reverse();
            }
            r
        })
        .collect()
}

/// The polygons of a group grown by `buffer`, unioned and shrunk back (float fallback for
/// out-of-range coordinates).
fn buffer_union_unbuffer_float(group: &[Vec<Vec<P>>], buffer: f64) -> Vec<Vec<Vec<P>>> {
    // JTS's default mitre limit, 5: joins sharper than this are bevelled.
    let style = |d: f64| OutlineStyle::new(d).line_join(LineJoin::Miter(2.0 * (1.0f64 / 5.0).asin()));
    if buffer <= 0.0 {
        let all: Vec<Vec<Vec<P>>> = group.iter().map(|p| shape(p)).collect();
        return all.simplify_shape(FillRule::NonZero);
    }
    let all: Vec<Vec<Vec<P>>> = group.iter().map(|p| shape(p)).collect();
    let union = all.outline(&style(buffer));
    union.outline(&style(-buffer))
}

/// Convert a single grid ring to an i_overlay integer contour (CCW if `want_ccw`, CW otherwise,
/// open ring) scaled by `INT_SCALE`. Returns `false` if any coordinate exceeds `MAX_SAFE_GRID`.
#[inline]
fn fill_int_ring(r: &[[i32; 2]], want_ccw: bool, pts: &mut Vec<IntPoint<i32>>) -> bool {
    pts.clear();
    let mut len = r.len();
    if len > 1 && r[0] == r[len - 1] {
        len -= 1;
    }
    if len < 3 {
        return true;
    }
    let area = ring_twice_area_i64(&r[..len]);
    if area == 0 {
        return true;
    }
    let reverse = (area > 0) != want_ccw;
    pts.reserve(len);
    if reverse {
        for p in r[..len].iter().rev() {
            if p[0].abs() > MAX_SAFE_GRID || p[1].abs() > MAX_SAFE_GRID {
                return false;
            }
            pts.push(IntPoint::new(p[0] << INT_SCALE_SHIFT, p[1] << INT_SCALE_SHIFT));
        }
    } else {
        for p in &r[..len] {
            if p[0].abs() > MAX_SAFE_GRID || p[1].abs() > MAX_SAFE_GRID {
                return false;
            }
            pts.push(IntPoint::new(p[0] << INT_SCALE_SHIFT, p[1] << INT_SCALE_SHIFT));
        }
    }
    true
}

/// Convert a grid polygon to i_overlay integer contours (outer CCW, holes CW, open rings) scaled
/// by `INT_SCALE`. Returns `false` if any coordinate exceeds `MAX_SAFE_GRID`.
fn push_int_shape(poly: &Poly, out: &mut Vec<Vec<IntPoint<i32>>>) -> bool {
    for (i, r) in poly.iter().enumerate() {
        let mut pts = Vec::new();
        if !fill_int_ring(r, i == 0, &mut pts) {
            return false;
        }
        if !pts.is_empty() {
            out.push(pts);
        }
    }
    true
}

#[inline]
fn unscale_round(v: i32) -> i32 {
    v.saturating_add(INT_SCALE >> 1) >> INT_SCALE_SHIFT
}

/// JTS's default mitre limit is 5: `1 / cos(turn/2) <= 5` <=> `1 + cos(turn) >= 2/25 = 0.08`.
const MIN_MITER_DENOM: f64 = 0.08;

#[derive(Clone, Copy)]
struct OffsetEdge {
    b: IntPoint<i32>,
    ux: f64,
    uy: f64,
    len: f64,
    a_top: IntPoint<i32>,
    b_top: IntPoint<i32>,
}

/// Returns `true` if a closed integer ring has positive area and no two non-adjacent edges
/// intersect (strictly or touching), guaranteeing it is a simple CCW polygon that needs no
/// self-intersection cleaning via `contour_overlay`.
fn is_simple_ccw_ring(ring: &[IntPoint<i32>]) -> bool {
    let n = ring.len();
    if n < 3 {
        return false;
    }
    let mut twice_area: i64 = 0;
    let mut prev = ring[n - 1];
    for &cur in ring {
        twice_area += prev.x as i64 * cur.y as i64 - cur.x as i64 * prev.y as i64;
        prev = cur;
    }
    if twice_area <= 0 {
        return false;
    }
    let orient = |a: IntPoint<i32>, b: IntPoint<i32>, c: IntPoint<i32>| -> i64 {
        (b.x as i64 - a.x as i64) * (c.y as i64 - a.y as i64) - (b.y as i64 - a.y as i64) * (c.x as i64 - a.x as i64)
    };
    let on_seg = |a: IntPoint<i32>, b: IntPoint<i32>, p: IntPoint<i32>| -> bool {
        p.x >= a.x.min(b.x) && p.x <= a.x.max(b.x) && p.y >= a.y.min(b.y) && p.y <= a.y.max(b.y)
    };
    for i in 0..n {
        let a = ring[i];
        let b = ring[(i + 1) % n];
        let ax0 = a.x.min(b.x);
        let ax1 = a.x.max(b.x);
        let ay0 = a.y.min(b.y);
        let ay1 = a.y.max(b.y);
        let j_end = if i == 0 { n - 1 } else { n };
        for j in (i + 2)..j_end {
            let c = ring[j];
            let d = ring[(j + 1) % n];
            if c.x.max(d.x) < ax0 || c.x.min(d.x) > ax1 || c.y.max(d.y) < ay0 || c.y.min(d.y) > ay1 {
                continue;
            }
            let d1 = orient(c, d, a);
            let d2 = orient(c, d, b);
            let d3 = orient(a, b, c);
            let d4 = orient(a, b, d);
            if ((d1 > 0 && d2 < 0) || (d1 < 0 && d2 > 0)) && ((d3 > 0 && d4 < 0) || (d3 < 0 && d4 > 0)) {
                return false;
            }
            if (d1 == 0 && on_seg(c, d, a))
                || (d2 == 0 && on_seg(c, d, b))
                || (d3 == 0 && on_seg(a, b, c))
                || (d4 == 0 && on_seg(a, b, d))
            {
                return false;
            }
        }
    }
    true
}

/// Build an offset closed contour (suitable for `Overlay::add_contour(..., Subject)` with
/// `FillRule::Positive`) for a CCW outer ring with signed `offset` (positive expands, negative
/// shrinks). Returns `true` when the resulting ring is guaranteed simple and non-self-intersecting.
fn build_offset_ring(ring: &[IntPoint<i32>], offset: i32, edges: &mut Vec<OffsetEdge>, out: &mut Vec<IntPoint<i32>>) -> bool {
    edges.clear();
    out.clear();
    let n = ring.len();
    if n < 3 {
        return false;
    }
    let d = offset as f64;
    let abs_d2 = d.abs() * 2.0;
    let mut prev_pt = ring[n - 1];
    for &cur_pt in ring {
        let vx = (cur_pt.x - prev_pt.x) as f64;
        let vy = (cur_pt.y - prev_pt.y) as f64;
        let len2 = vx * vx + vy * vy;
        if len2 > 0.0 {
            let len = len2.sqrt();
            let inv = len.recip();
            let ux = vx * inv;
            let uy = vy * inv;
            let ox = (uy * d).round() as i32;
            let oy = (-ux * d).round() as i32;
            edges.push(OffsetEdge {
                b: cur_pt,
                ux,
                uy,
                len,
                a_top: IntPoint::new(prev_pt.x.saturating_add(ox), prev_pt.y.saturating_add(oy)),
                b_top: IntPoint::new(cur_pt.x.saturating_add(ox), cur_pt.y.saturating_add(oy)),
            });
            prev_pt = cur_pt;
        }
    }
    let m = edges.len();
    if m < 3 {
        return false;
    }
    let mut all_outer = true;
    let mut has_loop = false;
    let mut push = |p: IntPoint<i32>| {
        if out.last() != Some(&p) {
            out.push(p);
        }
    };
    for i in 0..m {
        let prev = edges[i];
        let next = edges[(i + 1) % m];
        // cross = next x prev; for CCW left turn (convex corner), next x prev < 0.
        let cross = next.ux * prev.uy - next.uy * prev.ux;
        let dot = prev.ux * next.ux + prev.uy * next.uy;
        let outer_corner = if cross.abs() > 1e-12 {
            (cross > 0.0) == (offset < 0)
        } else {
            dot < 0.0
        };
        if outer_corner {
            let denom = 1.0 + dot;
            if denom >= MIN_MITER_DENOM {
                let mx = prev.b.x.saturating_add(((prev.uy + next.uy) * (d / denom)).round() as i32);
                let my = prev.b.y.saturating_add(((-prev.ux - next.ux) * (d / denom)).round() as i32);
                push(IntPoint::new(mx, my));
            } else {
                push(prev.b_top);
                push(next.a_top);
            }
        } else {
            all_outer = false;
            // For an inner corner between two sufficiently long edges meeting at a moderate angle
            // (60°..120°, e.g. building corners when shrinking), the two offset lines intersect
            // strictly within both segments. Emitting that single miter vertex avoids creating a
            // 3-vertex self-intersecting loop for `Overlay` to resolve.
            if prev.len > abs_d2 && next.len > abs_d2 && (-0.5..=0.5).contains(&dot) {
                let denom = 1.0 + dot;
                let mx = prev.b.x.saturating_add(((prev.uy + next.uy) * (d / denom)).round() as i32);
                let my = prev.b.y.saturating_add(((-prev.ux - next.ux) * (d / denom)).round() as i32);
                push(IntPoint::new(mx, my));
            } else {
                has_loop = true;
                push(prev.b_top);
                push(prev.b);
                push(next.a_top);
            }
        }
    }
    if out.len() > 1 && out.first() == out.last() {
        out.pop();
    }
    if out.len() < 3 {
        return false;
    }
    all_outer || (!has_loop && out.len() <= 12 && is_simple_ccw_ring(out))
}

/// The most points of a ring whose raw offset is filled by its winding.
const MAX_RAW_OFFSET: usize = 16;

struct IntScratch {
    union_overlay: Overlay<i32>,
    contour_overlay: Overlay<i32>,
    flat_buf: FlatContoursBuffer<i32>,
    edges: Vec<OffsetEdge>,
    in_ring: Vec<IntPoint<i32>>,
    ring: Vec<IntPoint<i32>>,
    contours: Vec<Vec<IntPoint<i32>>>,
    clean_ring: Vec<IntPoint<i32>>,
    clean_left: Vec<IntPoint<i32>>,
}

impl IntScratch {
    fn new() -> Self {
        Self {
            union_overlay: Overlay::new(64),
            contour_overlay: Overlay::new(32),
            flat_buf: FlatContoursBuffer::with_capacity(64),
            edges: Vec::with_capacity(32),
            in_ring: Vec::with_capacity(32),
            ring: Vec::with_capacity(64),
            contours: Vec::with_capacity(16),
            clean_ring: Vec::with_capacity(64),
            clean_left: Vec::with_capacity(16),
        }
    }
}

thread_local! {
    static INT_SCRATCH: RefCell<IntScratch> = RefCell::new(IntScratch::new());
}

/// Spread lower 16 bits into even bit positions for 2D Morton (Z-order) coding.
#[inline]
fn part1by1(mut x: u32) -> u32 {
    x &= 0x0000_FFFF;
    x = (x | (x << 8)) & 0x00FF_00FF;
    x = (x | (x << 4)) & 0x0F0F_0F0F;
    x = (x | (x << 2)) & 0x3333_3333;
    x = (x | (x << 1)) & 0x5555_5555;
    x
}

#[inline]
fn morton_key(b: [i32; 4]) -> u32 {
    let cx = (((b[0] as i64 + b[2] as i64) >> 1).clamp(-32768, 32767) + 32768) as u32;
    let cy = (((b[1] as i64 + b[3] as i64) >> 1).clamp(-32768, 32767) + 32768) as u32;
    part1by1(cx) | (part1by1(cy) << 1)
}

type IntShapes = Vec<Vec<Vec<IntPoint<i32>>>>;

/// Fast integer-only convexity check for a CCW ring (no `sqrt`/`div`, returns `false` on the
/// first concave vertex). Used to skip `build_offset_ring` on large concave rings that would
/// fall back to `i_overlay::outline` anyway.
#[inline]
fn is_convex_ccw_ring(ring: &[IntPoint<i32>]) -> bool {
    let n = ring.len();
    if n < 3 {
        return false;
    }
    let mut prev = ring[n - 2];
    let mut cur = ring[n - 1];
    for &next in ring {
        let cross = (cur.x as i64 - prev.x as i64) * (next.y as i64 - cur.y as i64)
            - (cur.y as i64 - prev.y as i64) * (next.x as i64 - cur.x as i64);
        if cross < 0 {
            return false;
        }
        prev = cur;
        cur = next;
    }
    true
}

/// Offset and union a slice of polygons (each either single-ring or holed) into `IntShapes`.
/// Returns `None` if any coordinate exceeds `MAX_SAFE_GRID` or `outline` fails (triggering float
/// fallback). Must NOT be called while `INT_SCRATCH` is already borrowed on the current thread.
fn offset_and_union_chunk(
    polys: &[Poly],
    indices: &[usize],
    int_offset: i32,
    join: IntLineJoin,
) -> Option<IntShapes> {
    let style_pos = IntOutlineStyle::new(int_offset).line_join(join).math(MathMode::Float);
    INT_SCRATCH.with(|cell| {
        let mut sc = cell.borrow_mut();
        let IntScratch { union_overlay, contour_overlay, flat_buf, edges, in_ring, ring, contours, .. } = &mut *sc;
        union_overlay.clear();
        let mut added_any = false;
        for &i in indices {
            let poly = &polys[i];
            if poly.is_empty() {
                continue;
            }
            if poly.len() == 1 {
                if !fill_int_ring(&poly[0], true, in_ring) {
                    return None;
                }
                if in_ring.len() < 3 {
                    continue;
                }
                added_any = true;
                if (in_ring.len() <= MAX_RAW_OFFSET || is_convex_ccw_ring(in_ring))
                    && build_offset_ring(in_ring, int_offset, edges, ring)
                {
                    union_overlay.add_contour(ring, ShapeType::Subject);
                } else if in_ring.len() <= MAX_RAW_OFFSET && is_simple_ccw_ring(in_ring) {
                    // A small simple ring, as most buildings are: the winding of its raw offset is
                    // right (tests/polymerge_reference.rs finds it wrong from some 30 points on).
                    contour_overlay.clear();
                    contour_overlay.add_contour(ring, ShapeType::Subject);
                    contour_overlay.overlay_into(OverlayRule::Subject, FillRule::Positive, flat_buf);
                    for r in &flat_buf.ranges {
                        union_overlay.add_contour(&flat_buf.points[r.clone()], ShapeType::Subject);
                    }
                } else {
                    // A large ring, or one that touches or crosses itself: filling its raw offset
                    // by the winding loses inlets that should close.
                    if std::slice::from_ref(in_ring).outline_into(&style_pos, flat_buf).is_err() {
                        return None;
                    }
                    for r in &flat_buf.ranges {
                        union_overlay.add_contour(&flat_buf.points[r.clone()], ShapeType::Subject);
                    }
                }
            } else {
                contours.clear();
                if !push_int_shape(poly, contours) {
                    return None;
                }
                if contours.is_empty() {
                    continue;
                }
                if contours.outline_into(&style_pos, flat_buf).is_err() {
                    return None;
                }
                if !flat_buf.ranges.is_empty() {
                    added_any = true;
                    for r in &flat_buf.ranges {
                        union_overlay.add_contour(&flat_buf.points[r.clone()], ShapeType::Subject);
                    }
                }
            }
        }
        if !added_any {
            return Some(Vec::new());
        }
        Some(union_overlay.overlay(OverlayRule::Subject, FillRule::Positive))
    })
}

#[inline]
fn bbox_int(r: &[IntPoint<i32>]) -> [i32; 4] {
    let mut b = [i32::MAX, i32::MAX, i32::MIN, i32::MIN];
    for p in r {
        if p.x < b[0] { b[0] = p.x; }
        if p.y < b[1] { b[1] = p.y; }
        if p.x > b[2] { b[2] = p.x; }
        if p.y > b[3] { b[3] = p.y; }
    }
    b
}

#[inline]
fn boxes_overlap(a: [i32; 4], b: [i32; 4]) -> bool {
    a[0] <= b[2] && b[0] <= a[2] && a[1] <= b[3] && b[1] <= a[3]
}

#[inline]
fn inside_int(r: &[IntPoint<i32>], p: IntPoint<i32>) -> bool {
    let n = r.len();
    if n < 3 {
        return false;
    }
    let mut c = false;
    let (px, py) = (p.x as f64, p.y as f64);
    let mut a = r[n - 1];
    for &b in r {
        if (a.y > p.y) != (b.y > p.y) {
            let ax = a.x as f64;
            let ay = a.y as f64;
            let bx = b.x as f64;
            let by = b.y as f64;
            if px < (bx - ax) * (py - ay) / (by - ay) + ax {
                c = !c;
            }
        }
        a = b;
    }
    c
}

/// Union a batch of already-valid `IntShapes` into one `IntShapes`, bypassing any shape or hole
/// whose bounding box cannot intersect any other batch element (moving bypassed rings without
/// cloning). Must NOT be called while `INT_SCRATCH` is already borrowed on the current thread.
fn union_shapes_batch(batch: &mut [IntShapes]) -> IntShapes {
    if batch.len() == 1 {
        return std::mem::take(&mut batch[0]);
    }
    let mut batch_bbs: [[i32; 4]; 8] = [[i32::MAX, i32::MAX, i32::MIN, i32::MIN]; 8];
    let n = batch.len();
    debug_assert!(n <= 8);
    for (bi, shapes) in batch.iter().enumerate() {
        let mut bb = [i32::MAX, i32::MAX, i32::MIN, i32::MIN];
        for s in shapes {
            if let Some(outer) = s.first() {
                for p in outer {
                    if p.x < bb[0] { bb[0] = p.x; }
                    if p.y < bb[1] { bb[1] = p.y; }
                    if p.x > bb[2] { bb[2] = p.x; }
                    if p.y > bb[3] { bb[3] = p.y; }
                }
            }
        }
        batch_bbs[bi] = bb;
    }
    let overlaps_other = |bi: usize, b: [i32; 4]| -> bool {
        for bj in 0..n {
            if bj != bi && batch_bbs[bj][0] <= batch_bbs[bj][2] && boxes_overlap(b, batch_bbs[bj]) {
                return true;
            }
        }
        false
    };

    let mut bypassed_shapes: IntShapes = Vec::new();
    let mut bypassed_holes: Vec<(Vec<IntPoint<i32>>, [i32; 4])> = Vec::new();
    let mut merged = INT_SCRATCH.with(|cell| {
        let mut sc = cell.borrow_mut();
        sc.union_overlay.clear();
        let mut added = false;
        for (bi, shapes) in batch.iter_mut().enumerate() {
            for s in shapes.drain(..) {
                if s.is_empty() {
                    continue;
                }
                let sb = bbox_int(&s[0]);
                if !overlaps_other(bi, sb) {
                    bypassed_shapes.push(s);
                    continue;
                }
                added = true;
                let mut rings = s.into_iter();
                let outer = rings.next().unwrap();
                sc.union_overlay.add_contour(&outer, ShapeType::Subject);
                for h in rings {
                    if h.is_empty() {
                        continue;
                    }
                    let hb = bbox_int(&h);
                    if !overlaps_other(bi, hb) {
                        bypassed_holes.push((h, hb));
                    } else {
                        sc.union_overlay.add_contour(&h, ShapeType::Subject);
                    }
                }
            }
        }
        if !added {
            return Vec::new();
        }
        sc.union_overlay.overlay(OverlayRule::Subject, FillRule::Positive)
    });

    if !bypassed_holes.is_empty() {
        if merged.len() == 1 {
            merged[0].extend(bypassed_holes.into_iter().map(|(h, _)| h));
        } else if !merged.is_empty() {
            let outer_bbs: Vec<[i32; 4]> = merged.iter().map(|s| bbox_int(&s[0])).collect();
            for (h, hb) in bypassed_holes {
                let p = h[0];
                for (si, &ob) in outer_bbs.iter().enumerate() {
                    if boxes_overlap(hb, ob) && inside_int(&merged[si][0], p) {
                        merged[si].push(h);
                        break;
                    }
                }
            }
        }
    }
    if !bypassed_shapes.is_empty() {
        merged.extend(bypassed_shapes);
    }
    merged
}

/// Hierarchical spatial union of grown polygons for large groups: sorting by 2D Morton order and
/// unioning local chunks bottom-up eliminates interior shared edges early, dramatically shrinking
/// the sweepline size and enabling parallel reduction across cores for massive urban blocks.
fn grow_and_union_hierarchical(
    polys: &[Poly],
    boxes_i: &[[i32; 4]],
    group_indices: &[usize],
    int_offset: i32,
    join: IntLineJoin,
) -> Option<IntShapes> {
    const LEAF_CHUNK: usize = 16;
    const MERGE_FANIN: usize = 6;
    const PAR_LEAF_THRESHOLD: usize = 128;
    const PAR_MERGE_THRESHOLD: usize = 12;

    if group_indices.len() <= LEAF_CHUNK {
        return offset_and_union_chunk(polys, group_indices, int_offset, join);
    }

    let mut ordered: Vec<(u32, usize)> = group_indices.iter().map(|&i| (morton_key(boxes_i[i]), i)).collect();
    ordered.sort_unstable_by_key(|&(k, _)| k);
    let sorted_idx: Vec<usize> = ordered.into_iter().map(|(_, i)| i).collect();

    let mut level: Vec<IntShapes> = if sorted_idx.len() >= PAR_LEAF_THRESHOLD {
        let res: Option<Vec<IntShapes>> = sorted_idx
            .par_chunks(LEAF_CHUNK)
            .map(|chunk| offset_and_union_chunk(polys, chunk, int_offset, join))
            .collect();
        res?
    } else {
        let mut out = Vec::with_capacity(sorted_idx.len().div_ceil(LEAF_CHUNK));
        for chunk in sorted_idx.chunks(LEAF_CHUNK) {
            out.push(offset_and_union_chunk(polys, chunk, int_offset, join)?);
        }
        out
    };

    level.retain(|s| !s.is_empty());
    while level.len() > 1 {
        level = if level.len() >= PAR_MERGE_THRESHOLD {
            level.par_chunks_mut(MERGE_FANIN).map(union_shapes_batch).collect()
        } else {
            level.chunks_mut(MERGE_FANIN).map(union_shapes_batch).collect()
        };
        level.retain(|s| !s.is_empty());
    }
    Some(level.pop().unwrap_or_default())
}

/// Remove the points an overlay has split its straight edges at into `out` (reusing `left`
/// scratch): those within two units (a five-hundredth of a pixel) of the line from the point kept
/// before to the one after. Rounded to the grid they would be corners.
fn without_splits_into(r: &[IntPoint<i32>], out: &mut Vec<IntPoint<i32>>, left: &mut Vec<IntPoint<i32>>) {
    const TOLERANCE2: f64 = 4.0;
    out.clear();
    left.clear();
    let on_the_way = |a: IntPoint<i32>, b: IntPoint<i32>, c: IntPoint<i32>| {
        let (dx, dy) = ((c.x - a.x) as f64, (c.y - a.y) as f64);
        let (ex, ey) = ((b.x - a.x) as f64, (b.y - a.y) as f64);
        let (l2, along, across) = (dx * dx + dy * dy, dx * ex + dy * ey, dx * ey - dy * ex);
        along >= 0.0 && along <= l2 && across * across <= TOLERANCE2 * l2
    };
    let n = r.len();
    for (i, &b) in r.iter().enumerate() {
        let c = r[(i + 1) % n];
        if let Some(&a) = out.last()
            && on_the_way(a, b, c)
            && left.iter().all(|&p| on_the_way(a, p, c))
        {
            left.push(b);
        } else {
            out.push(b);
            left.clear();
        }
    }
}

/// Merge a multi-polygon group entirely in `i_overlay`'s integer engine, avoiding float adapter
/// setup, float round-trips, redundant per-polygon overlays for convex polygons, and double
/// overlays on single-contour unbuffering.
fn merge_group_int(
    polys: &[Poly],
    boxes_i: &[[i32; 4]],
    group_indices: &[usize],
    min_area: f64,
    min_hole_area: f64,
    buffer: f64,
    out: &mut Vec<Poly>,
) -> bool {
    let int_offset = (buffer * PX * INT_SCALE as f64).round() as i32;
    if buffer > 0.0 && int_offset == 0 {
        return false;
    }
    let merged = if buffer <= 0.0 {
        let Some(m) = INT_SCRATCH.with(|cell| {
            let mut sc = cell.borrow_mut();
            sc.contours.clear();
            for &i in group_indices {
                if !push_int_shape(&polys[i], &mut sc.contours) {
                    return None;
                }
            }
            if sc.contours.is_empty() {
                return Some(Vec::new());
            }
            Some(sc.contours.simplify(FillRule::NonZero, Default::default()))
        }) else {
            return false;
        };
        m
    } else {
        let join = IntLineJoin::from(&LineJoin::Miter(2.0 * (1.0f64 / 5.0).asin()));
        let Some(grown) = grow_and_union_hierarchical(polys, boxes_i, group_indices, int_offset, join) else {
            return false;
        };
        if grown.is_empty() {
            return true;
        }
        // A single contour whose offset is known to be simple needs no outline of its own.
        let simple = (grown.len() == 1 && grown[0].len() == 1 && grown[0][0].len() <= 12)
            .then(|| {
                INT_SCRATCH.with(|cell| {
                    let IntScratch { edges, ring, .. } = &mut *cell.borrow_mut();
                    build_offset_ring(&grown[0][0], -int_offset, edges, ring).then(|| vec![vec![ring.clone()]])
                })
            })
            .flatten();
        if let Some(shape) = simple {
            shape
        } else {
            let style_neg = IntOutlineStyle::new(-int_offset).line_join(join).math(MathMode::Float);
            if grown.len() >= 2 {
                let parts: Option<Vec<IntShapes>> = grown
                    .par_iter()
                    .map(|s| std::slice::from_ref(s).outline(&style_neg).ok())
                    .collect();
                let Some(parts) = parts else {
                    return false;
                };
                parts.into_iter().flatten().collect()
            } else {
                let Ok(shrunk) = grown.outline(&style_neg) else {
                    return false;
                };
                shrunk
            }
        }
    };
    if merged.is_empty() {
        return true;
    }
    // Check overall bounding box in grid coordinates before building rings.
    let mut gb = [i32::MAX, i32::MAX, i32::MIN, i32::MIN];
    for s in &merged {
        if let Some(outer) = s.first() {
            for p in outer {
                if p.x < gb[0] { gb[0] = p.x; }
                if p.y < gb[1] { gb[1] = p.y; }
                if p.x > gb[2] { gb[2] = p.x; }
                if p.y > gb[3] { gb[3] = p.y; }
            }
        }
    }
    if gb[0] > gb[2] {
        return true;
    }
    let scale_px = PX * INT_SCALE as f64;
    let total_box_px2 = (gb[2] as i64 - gb[0] as i64) as f64 * (gb[3] as i64 - gb[1] as i64) as f64 / (scale_px * scale_px);
    if total_box_px2 < min_area {
        return true;
    }
    INT_SCRATCH.with(|cell| {
        let IntScratch { clean_ring, clean_left, .. } = &mut *cell.borrow_mut();
        for s in merged {
            let mut grid: Poly = Vec::with_capacity(s.len());
            for r in s {
                without_splits_into(&r, clean_ring, clean_left);
                let mut q: Vec<[i32; 2]> = Vec::with_capacity(clean_ring.len() + 1);
                for p in clean_ring.iter() {
                    let v = [unscale_round(p.x), unscale_round(p.y)];
                    if q.last() != Some(&v) {
                        q.push(v);
                    }
                }
                if let Some(&f) = q.first()
                    && q.last() != Some(&f)
                {
                    q.push(f);
                }
                if q.len() >= 4 {
                    grid.push(q);
                }
            }
            if let Some(p) = filter_single_poly(grid, min_area, min_hole_area) {
                out.push(p);
            }
        }
    });
    true
}

#[inline]
fn inside_i32(r: &[[i32; 2]], p: [i32; 2]) -> bool {
    let mut c = false;
    let n = r.len();
    if n < 3 {
        return false;
    }
    let (px, py) = (p[0] as f64, p[1] as f64);
    let mut a = r[n - 1];
    for &b in r {
        if (a[1] > p[1]) != (b[1] > p[1]) {
            let ax = a[0] as f64;
            let ay = a[1] as f64;
            let bx = b[0] as f64;
            let by = b[1] as f64;
            if px < (bx - ax) * (py - ay) / (by - ay) + ax {
                c = !c;
            }
        }
        a = b;
    }
    c
}

#[inline]
fn segs_cross_i64(a: [i32; 2], b: [i32; 2], c: [i32; 2], d: [i32; 2]) -> bool {
    let o = |p: [i32; 2], q: [i32; 2], r: [i32; 2]| {
        (q[0] as i64 - p[0] as i64) * (r[1] as i64 - p[1] as i64) - (q[1] as i64 - p[1] as i64) * (r[0] as i64 - p[0] as i64)
    };
    let (d1, d2, d3, d4) = (o(c, d, a), o(c, d, b), o(a, b, c), o(a, b, d));
    ((d1 > 0) != (d2 > 0)) && ((d3 > 0) != (d4 > 0))
}

#[inline]
fn seg_dist2_i32(p: [i32; 2], a: [i32; 2], b: [i32; 2]) -> f64 {
    let dx = (b[0] - a[0]) as f64;
    let dy = (b[1] - a[1]) as f64;
    let l = dx * dx + dy * dy;
    let t = if l == 0.0 {
        0.0
    } else {
        (((p[0] - a[0]) as f64 * dx + (p[1] - a[1]) as f64 * dy) / l).clamp(0.0, 1.0)
    };
    let x = a[0] as f64 + t * dx - p[0] as f64;
    let y = a[1] as f64 + t * dy - p[1] as f64;
    x * x + y * y
}

/// Zero-allocation distance test directly on tile-grid `[i32; 2]` rings for small simple polygons
/// (no holes, <= 24 vertices each — covers >99% of buildings).
fn within_small_i32(ra: &[[i32; 2]], ba: [i32; 4], rb: &[[i32; 2]], bb: [i32; 4], d_grid: f64) -> bool {
    if inside_i32(ra, rb[0]) || inside_i32(rb, ra[0]) {
        return true;
    }
    let d_ceil = d_grid.ceil() as i32;
    let x0 = ba[0].max(bb[0]).saturating_sub(d_ceil);
    let y0 = ba[1].max(bb[1]).saturating_sub(d_ceil);
    let x1 = ba[2].min(bb[2]).saturating_add(d_ceil);
    let y1 = ba[3].min(bb[3]).saturating_add(d_ceil);
    let d2 = d_grid * d_grid;
    let na = ra.len();
    let nb = rb.len();
    let mut pa = ra[na - 1];
    for &qa in ra {
        if pa != qa && pa[0].min(qa[0]) <= x1 && pa[0].max(qa[0]) >= x0 && pa[1].min(qa[1]) <= y1 && pa[1].max(qa[1]) >= y0 {
            let mut pb = rb[nb - 1];
            for &qb in rb {
                if pb != qb && pb[0].min(qb[0]) <= x1 && pb[0].max(qb[0]) >= x0 && pb[1].min(qb[1]) <= y1 && pb[1].max(qb[1]) >= y0 {
                    if segs_cross_i64(pa, qa, pb, qb)
                        || seg_dist2_i32(pa, pb, qb) <= d2
                        || seg_dist2_i32(qa, pb, qb) <= d2
                        || seg_dist2_i32(pb, pa, qa) <= d2
                        || seg_dist2_i32(qb, pa, qa) <= d2
                    {
                        return true;
                    }
                }
                pb = qb;
            }
        }
        pa = qa;
    }
    false
}

/// Polygons within `min_dist` of each other merged into one, then those whose outer ring is larger
/// than `min_area` kept, with the holes larger than it (Planetiler compares holes with `min_area`
/// too, when `min_hole_area` is above zero).
pub fn merge_nearby(mut polys: Vec<Poly>, min_area: f64, min_hole_area: f64, min_dist: f64, buffer: f64) -> Vec<Poly> {
    let n = polys.len();
    if n == 0 {
        return polys;
    }
    if n == 1 {
        let p = polys.pop().unwrap();
        if let Some(p) = filter_single_poly(p, min_area, min_hole_area) {
            polys.push(p);
        }
        return polys;
    }

    let boxes_i: Vec<[i32; 4]> = polys.iter().map(|p| bbox_i32(&p[0])).collect();
    let min_dist_grid_f = min_dist * PX;
    let min_dist_grid = min_dist_grid_f.ceil() as i32;
    let mut parent: Vec<usize> = (0..n).collect();
    // Lazy float rings: only materialize for large or holed polygons when bboxes overlap.
    let mut rings_cache: Vec<Option<(Vec<Vec<P>>, [f64; 4])>> = Vec::new();
    let check_and_union = |i: usize,
                           j: usize,
                           bi: [i32; 4],
                           bj: [i32; 4],
                           parent: &mut [usize],
                           rings_cache: &mut Vec<Option<(Vec<Vec<P>>, [f64; 4])>>| {
        if find(parent, i) == find(parent, j) {
            return;
        }
        let is_near = if polys[i].len() == 1 && polys[j].len() == 1 && polys[i][0].len() <= 24 && polys[j][0].len() <= 24 {
            within_small_i32(&polys[i][0], bi, &polys[j][0], bj, min_dist_grid_f)
        } else {
            if rings_cache.is_empty() {
                rings_cache.resize_with(polys.len(), || None);
            }
            for idx in [i, j] {
                if rings_cache[idx].is_none() {
                    let r: Vec<Vec<P>> = polys[idx].iter().map(|ring| px(ring)).collect();
                    let b = bbox(&r[0]);
                    rings_cache[idx] = Some((r, b));
                }
            }
            let (ra, ba) = rings_cache[i].as_ref().unwrap();
            let (rb, bb) = rings_cache[j].as_ref().unwrap();
            within(ra, *ba, rb, *bb, min_dist)
        };
        if is_near {
            let (a, b) = (find(parent, i), find(parent, j));
            parent[a.max(b)] = a.min(b);
        }
    };

    if n <= 128 {
        // Small N: 1D X-sweep.
        let mut order: Vec<usize> = (0..n).collect();
        order.sort_unstable_by_key(|&i| boxes_i[i][0]);
        for (k, &i) in order.iter().enumerate() {
            let bi = boxes_i[i];
            let x_limit = bi[2].saturating_add(min_dist_grid);
            let y_lo = bi[1].saturating_sub(min_dist_grid);
            let y_hi = bi[3].saturating_add(min_dist_grid);
            for &j in &order[k + 1..] {
                let bj = boxes_i[j];
                if bj[0] > x_limit {
                    break;
                }
                if bj[3] < y_lo || bj[1] > y_hi {
                    continue;
                }
                check_and_union(i, j, bi, bj, &mut parent, &mut rings_cache);
            }
        }
    } else {
        // Large N (e.g. up to ~70k buildings in an urban z13 tile): 2D uniform grid avoids
        // the O(N * sqrt(N)) Y-rejection scan of a 1D sweep.
        let mut gx0 = i32::MAX;
        let mut gy0 = i32::MAX;
        let mut gx1 = i32::MIN;
        let mut gy1 = i32::MIN;
        for b in &boxes_i {
            if b[0] < gx0 { gx0 = b[0]; }
            if b[1] < gy0 { gy0 = b[1]; }
            if b[2] > gx1 { gx1 = b[2]; }
            if b[3] > gy1 { gy1 = b[3]; }
        }
        let span_x = (gx1 as i64 - gx0 as i64).max(1);
        let span_y = (gy1 as i64 - gy0 as i64).max(1);
        let target_dim = ((n as f64).sqrt().ceil() as i64).clamp(16, 128);
        let min_cell = (min_dist_grid as i64 * 2).max(16);
        let cell_w = (span_x / target_dim).max(min_cell);
        let cell_h = (span_y / target_dim).max(min_cell);
        let nx = ((span_x / cell_w) + 1).clamp(1, 128) as usize;
        let ny = ((span_y / cell_h) + 1).clamp(1, 128) as usize;
        let cell_x = |v: i32| (((v as i64 - gx0 as i64) / cell_w).clamp(0, nx as i64 - 1)) as usize;
        let cell_y = |v: i32| (((v as i64 - gy0 as i64) / cell_h).clamp(0, ny as i64 - 1)) as usize;

        const MAX_CELLS_PER_POLY: usize = 16;
        let mut large: Vec<usize> = Vec::new();
        let mut starts = vec![0u32; nx * ny + 1];
        for (i, &b) in boxes_i.iter().enumerate() {
            let cx0 = cell_x(b[0]);
            let cx1 = cell_x(b[2]);
            let cy0 = cell_y(b[1]);
            let cy1 = cell_y(b[3]);
            if (cx1 - cx0 + 1) * (cy1 - cy0 + 1) > MAX_CELLS_PER_POLY {
                large.push(i);
            } else {
                for cy in cy0..=cy1 {
                    let row = cy * nx;
                    for cx in cx0..=cx1 {
                        starts[row + cx + 1] += 1;
                    }
                }
            }
        }
        for k in 0..nx * ny {
            starts[k + 1] += starts[k];
        }
        let mut next = starts.clone();
        let mut entries = vec![0u32; starts[nx * ny] as usize];
        for (i, &b) in boxes_i.iter().enumerate() {
            let cx0 = cell_x(b[0]);
            let cx1 = cell_x(b[2]);
            let cy0 = cell_y(b[1]);
            let cy1 = cell_y(b[3]);
            if (cx1 - cx0 + 1) * (cy1 - cy0 + 1) <= MAX_CELLS_PER_POLY {
                for cy in cy0..=cy1 {
                    let row = cy * nx;
                    for cx in cx0..=cx1 {
                        let c = row + cx;
                        entries[next[c] as usize] = i as u32;
                        next[c] += 1;
                    }
                }
            }
        }
        // Query each polygon against nearby cells (only j < i to test each pair once).
        for (i, &bi) in boxes_i.iter().enumerate() {
            let x_lo = bi[0].saturating_sub(min_dist_grid);
            let y_lo = bi[1].saturating_sub(min_dist_grid);
            let x_hi = bi[2].saturating_add(min_dist_grid);
            let y_hi = bi[3].saturating_add(min_dist_grid);
            let cx0 = cell_x(x_lo);
            let cx1 = cell_x(x_hi);
            let cy0 = cell_y(y_lo);
            let cy1 = cell_y(y_hi);
            for cy in cy0..=cy1 {
                let row = cy * nx;
                for cx in cx0..=cx1 {
                    let c = row + cx;
                    let slice = &entries[starts[c] as usize..starts[c + 1] as usize];
                    for &ju in slice {
                        let j = ju as usize;
                        if j >= i {
                            // Entries are inserted in ascending index order, so all remaining
                            // entries in this cell also have j >= i.
                            break;
                        }
                        let bj = boxes_i[j];
                        if bj[2] < x_lo || bj[0] > x_hi || bj[3] < y_lo || bj[1] > y_hi {
                            continue;
                        }
                        check_and_union(i, j, bi, bj, &mut parent, &mut rings_cache);
                    }
                }
            }
        }
        // Check large polygons (which span > MAX_CELLS_PER_POLY) against all other polygons.
        for &i in &large {
            let bi = boxes_i[i];
            let x_lo = bi[0].saturating_sub(min_dist_grid);
            let y_lo = bi[1].saturating_sub(min_dist_grid);
            let x_hi = bi[2].saturating_add(min_dist_grid);
            let y_hi = bi[3].saturating_add(min_dist_grid);
            for (j, &bj) in boxes_i.iter().enumerate() {
                if j == i || bj[2] < x_lo || bj[0] > x_hi || bj[3] < y_lo || bj[1] > y_hi {
                    continue;
                }
                check_and_union(i, j, bi, bj, &mut parent, &mut rings_cache);
            }
        }
    }
    let mut groups: Vec<Vec<usize>> = vec![];
    let mut at: Vec<usize> = vec![usize::MAX; n];
    for i in 0..n {
        let r = find(&mut parent, i);
        if at[r] == usize::MAX {
            at[r] = groups.len();
            groups.push(vec![]);
        }
        groups[at[r]].push(i);
    }
    let box_area = |b: [f64; 4]| (b[2] - b[0]) * (b[3] - b[1]);
    let merge_multi_group = |polys: &[Poly], g: &[usize], out: &mut Vec<Poly>| {
        // Combined bounding box of the group: growing by +buffer, unioning, and shrinking by -buffer
        // cannot exceed the group's axis-aligned bounding box (except at extreme acute miters, so
        // only prune strictly when buffer == 0 or even a padded box is under min_area; in practice
        // unbuffering returns within the original box).
        let mut gb = boxes_i[g[0]];
        for &i in &g[1..] {
            let b = boxes_i[i];
            if b[0] < gb[0] { gb[0] = b[0]; }
            if b[1] < gb[1] { gb[1] = b[1]; }
            if b[2] > gb[2] { gb[2] = b[2]; }
            if b[3] > gb[3] { gb[3] = b[3]; }
        }
        if box_area_px2(gb) < min_area {
            return;
        }
        if merge_group_int(polys, &boxes_i, g, min_area, min_hole_area, buffer, out) {
            return;
        }
        // Fallback to float engine if coordinates exceed integer safe range or buffer is sub-unit.
        let group: Vec<Vec<Vec<P>>> = g.iter().map(|&i| polys[i].iter().map(|r| px(r)).collect()).collect();
        let merged = buffer_union_unbuffer_float(&group, buffer);
        let all: Vec<P> = merged.iter().flat_map(|s| s.first().into_iter().flatten().copied()).collect();
        if all.is_empty() || box_area(bbox(&all)) < min_area {
            return;
        }
        for s in merged {
            let grid: Poly = s
                .iter()
                .map(|r| {
                    let mut q: Vec<[i32; 2]> = vec![];
                    for p in r {
                        let v = [(p[0] * PX).round() as i32, (p[1] * PX).round() as i32];
                        if q.last() != Some(&v) {
                            q.push(v);
                        }
                    }
                    if let Some(&f) = q.first()
                        && q.last() != Some(&f)
                    {
                        q.push(f);
                    }
                    q
                })
                .filter(|r| r.len() >= 4)
                .collect();
            if let Some(p) = filter_single_poly(grid, min_area, min_hole_area) {
                out.push(p);
            }
        }
    };

    let (multi_groups, multi_polys): (usize, usize) = groups
        .iter()
        .filter(|g| g.len() > 1)
        .fold((0, 0), |(c, p), g| (c + 1, p + g.len()));
    let mut out = Vec::with_capacity(groups.len());
    if multi_groups >= 4 && multi_polys >= 256 {
        // Parallelize multi-polygon groups across cores while preserving exact group output order.
        let multi_results: Vec<(usize, Vec<Poly>)> = groups
            .par_iter()
            .enumerate()
            .filter(|(_, g)| g.len() > 1)
            .map(|(gi, g)| {
                let mut local = Vec::new();
                merge_multi_group(&polys, g, &mut local);
                (gi, local)
            })
            .collect();
        let mut multi_iter = multi_results.into_iter().peekable();
        for (gi, g) in groups.iter().enumerate() {
            if g.len() == 1 {
                let i = g[0];
                if box_area_px2(boxes_i[i]) < min_area {
                    continue;
                }
                let poly = std::mem::take(&mut polys[i]);
                if let Some(p) = filter_single_poly(poly, min_area, min_hole_area) {
                    out.push(p);
                }
            } else if let Some((_, local)) = multi_iter.next_if(|(idx, _)| *idx == gi) {
                out.extend(local);
            }
        }
    } else {
        for g in groups {
            if g.len() == 1 {
                let i = g[0];
                if box_area_px2(boxes_i[i]) < min_area {
                    continue;
                }
                let poly = std::mem::take(&mut polys[i]);
                if let Some(p) = filter_single_poly(poly, min_area, min_hole_area) {
                    out.push(p);
                }
                continue;
            }
            merge_multi_group(&polys, &g, &mut out);
        }
    }
    out
}

/// The polygons of the features of layer `layer` that `which` picks merged by [`merge_nearby`], each
/// feature on its own (the tiler has already brought the polygons of one set of properties
/// together); a feature left with none goes.
pub fn merge_layer(
    mut features: Vec<crate::vector::tiler::TileFeature>,
    layer: u8,
    which: impl Fn(&crate::vector::tiler::TileFeature) -> bool,
    min_area: f64,
    min_hole_area: f64,
    min_dist: f64,
    buffer: f64,
) -> Vec<crate::vector::tiler::TileFeature> {
    use crate::vector::tiler::TileGeom;
    features.retain_mut(|f| {
        if f.layer == layer && matches!(f.geom, TileGeom::Polygons(_)) && which(f) {
            let TileGeom::Polygons(ps) = std::mem::replace(&mut f.geom, TileGeom::Point([0, 0])) else { unreachable!() };
            let ps = merge_nearby(ps, min_area, min_hole_area, min_dist, buffer);
            if ps.is_empty() {
                return false;
            }
            f.geom = TileGeom::Polygons(ps);
        }
        true
    });
    features
}

#[cfg(test)]
mod tests {
    use super::*;

    /// [`within`] as it is defined: every edge of one against every edge of the other.
    fn within_all_pairs(a: &[Vec<P>], ba: [f64; 4], b: &[Vec<P>], bb: [f64; 4], d: f64) -> bool {
        if ba[0] - d > bb[2] || bb[0] - d > ba[2] || ba[1] - d > bb[3] || bb[1] - d > ba[3] {
            return false;
        }
        let holds = |poly: &[Vec<P>], p: P| inside(&poly[0], p) && !poly[1..].iter().any(|h| inside(h, p));
        if holds(a, b[0][0]) || holds(b, a[0][0]) {
            return true;
        }
        let d2 = d * d;
        for ra in a {
            for i in 0..ra.len() {
                let (p, q) = (ra[i], ra[(i + 1) % ra.len()]);
                for rb in b {
                    for j in 0..rb.len() {
                        let (r, s) = (rb[j], rb[(j + 1) % rb.len()]);
                        if segs_cross(p, q, r, s) || seg_dist2(p, r, s) <= d2 || seg_dist2(q, r, s) <= d2 || seg_dist2(r, p, q) <= d2 || seg_dist2(s, p, q) <= d2 {
                            return true;
                        }
                    }
                }
            }
        }
        false
    }

    /// A ring of `n` points around (`cx`, `cy`), its radius between `r` and `2r` from point to
    /// point, by a small generator of its own.
    fn ring(seed: &mut u64, n: usize, cx: f64, cy: f64, r: f64) -> Vec<P> {
        let mut next = || {
            *seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            (*seed >> 33) as f64 / (1u64 << 31) as f64
        };
        (0..n)
            .map(|i| {
                let t = std::f64::consts::TAU * i as f64 / n as f64;
                let rr = r * (1.0 + next());
                [cx + rr * t.cos(), cy + rr * t.sin()]
            })
            .collect()
    }

    #[test]
    fn the_grid_finds_what_every_pair_of_edges_finds() {
        let mut seed = 7u64;
        let (mut near, mut far) = (0, 0);
        for case in 0..600 {
            let n = [5, 40, 300, 1200][case % 4];
            let m = [7, 60, 500][case % 3];
            // Centres from on top of each other to well apart; some with a hole.
            let gap = (case % 50) as f64 * 0.9;
            let mut a = vec![ring(&mut seed, n, 50.0, 50.0, 10.0)];
            if case % 5 == 0 {
                a.push(ring(&mut seed, 12, 50.0, 50.0, 2.0));
            }
            let b = vec![ring(&mut seed, m, 50.0 + gap, 50.0 + (case % 7) as f64, 8.0)];
            let (ba, bb) = (bbox(&a[0]), bbox(&b[0]));
            for d in [0.0, 0.3, 3.0] {
                let want = within_all_pairs(&a, ba, &b, bb, d);
                assert_eq!(within(&a, ba, &b, bb, d), want, "case {case}, d {d}");
                assert_eq!(within(&b, bb, &a, ba, d), want, "case {case}, d {d}, the other way");
                if want { near += 1 } else { far += 1 }
            }
        }
        assert!(near > 300 && far > 300, "{near} near, {far} far");
    }

    #[test]
    fn hierarchical_union_matches_small_and_handles_holes() {
        // Build a 10x10 grid of adjacent 4x4 px (64x64 grid) squares separated by 4 grid units
        // (0.25 px < min_dist 0.5 px), plus one holed square in the middle, so all 100 polygons
        // merge into a single group (> LEAF_CHUNK = 64).
        let mut polys: Vec<Poly> = Vec::with_capacity(100);
        for gy in 0..10 {
            for gx in 0..10 {
                let x0 = gx * 68;
                let y0 = gy * 68;
                let x1 = x0 + 64;
                let y1 = y0 + 64;
                let outer = vec![[x0, y0], [x1, y0], [x1, y1], [x0, y1], [x0, y0]];
                if gx == 5 && gy == 5 {
                    let hole = vec![[x0 + 16, y0 + 16], [x0 + 16, y1 - 16], [x1 - 16, y1 - 16], [x1 - 16, y0 + 16], [x0 + 16, y0 + 16]];
                    polys.push(vec![outer, hole]);
                } else {
                    polys.push(vec![outer]);
                }
            }
        }
        let merged = merge_nearby(polys, 4.0, 4.0, 0.5, 0.5);
        assert_eq!(merged.len(), 1, "all 100 adjacent squares should merge into one polygon");
        // Outer bounding box should match [0..676, 0..676] within 1 grid unit.
        let b = bbox_i32(&merged[0][0]);
        assert!((b[0] - 0).abs() <= 1 && (b[1] - 0).abs() <= 1);
        assert!((b[2] - 676).abs() <= 1 && (b[3] - 676).abs() <= 1);
        // The 32x32 grid (2x2 px = 4 px^2) hole should either be preserved or filtered by min_hole_area=4.0.
        assert!(merged[0].len() <= 2);
    }
}
