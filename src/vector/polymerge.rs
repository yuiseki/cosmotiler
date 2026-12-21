//! Merging the polygons of a tile that share their attributes and lie near each other, as
//! Planetiler's `FeatureMerge.mergeNearbyPolygons` (Apache-2.0) does: polygons within a distance
//! of one another are grouped; a group of several is grown by a buffer, unioned and shrunk back
//! (mitred joins, as Planetiler's JTS buffer); then polygons and holes are kept by area.
//!
//! The union and the offsets are i_overlay's. Coordinates are a tile's 4096 grid; distances and
//! areas are in pixels of a 256-pixel tile.

use i_overlay::core::fill_rule::FillRule;
use i_overlay::float::simplify::SimplifyShape;
use i_overlay::mesh::float::outline::offset::OutlineOffset;
use i_overlay::mesh::float::style::{LineJoin, OutlineStyle};

/// A polygon: its outer ring, then its holes.
pub type Poly = Vec<Vec<[i32; 2]>>;

const PX: f64 = 16.0;

type P = [f64; 2];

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

/// The polygons of a group grown by `buffer`, unioned and shrunk back.
fn buffer_union_unbuffer(group: &[Vec<Vec<P>>], buffer: f64) -> Vec<Vec<Vec<P>>> {
    // JTS's default mitre limit, 5: joins sharper than this are bevelled.
    let style = |d: f64| OutlineStyle::new(d).line_join(LineJoin::Miter(2.0 * (1.0f64 / 5.0).asin()));
    let mut grown: Vec<Vec<Vec<P>>> = vec![];
    if buffer <= 0.0 {
        // mergeOverlappingPolygons: a plain union.
        let all: Vec<Vec<Vec<P>>> = group.iter().map(|p| shape(p)).collect();
        return all.simplify_shape(FillRule::NonZero);
    }
    for poly in group {
        grown.extend(shape(poly).outline(&style(buffer)));
    }
    let union = grown.simplify_shape(FillRule::NonZero);
    union.outline(&style(-buffer))
}

/// Polygons within `min_dist` of each other merged into one, then those whose outer ring is larger
/// than `min_area` kept, with the holes larger than it (Planetiler compares holes with `min_area`
/// too, when `min_hole_area` is above zero).
pub fn merge_nearby(polys: Vec<Poly>, min_area: f64, min_hole_area: f64, min_dist: f64, buffer: f64) -> Vec<Poly> {
    let rings: Vec<Vec<Vec<P>>> = polys.iter().map(|p| p.iter().map(|r| px(r)).collect()).collect();
    let boxes: Vec<[f64; 4]> = rings.iter().map(|p| bbox(&p[0])).collect();
    let n = rings.len();
    let mut parent: Vec<usize> = (0..n).collect();
    // Pairs by their boxes first: sorted by left edge, a sweep.
    let mut order: Vec<usize> = (0..n).collect();
    order.sort_by(|&a, &b| boxes[a][0].total_cmp(&boxes[b][0]));
    for (k, &i) in order.iter().enumerate() {
        for &j in &order[k + 1..] {
            if boxes[j][0] - min_dist > boxes[i][2] {
                break;
            }
            if find(&mut parent, i) != find(&mut parent, j) && within(&rings[i], boxes[i], &rings[j], boxes[j], min_dist) {
                let (a, b) = (find(&mut parent, i), find(&mut parent, j));
                parent[a.max(b)] = a.min(b);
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
    let mut out = vec![];
    for g in groups {
        if g.len() == 1 {
            let i = g[0];
            if box_area(boxes[i]) < min_area {
                continue;
            }
            if let Some(p) = extract(&polys[i], &rings[i], min_area, min_hole_area) {
                out.push(p);
            }
            continue;
        }
        let group: Vec<Vec<Vec<P>>> = g.iter().map(|&i| rings[i].clone()).collect();
        let merged = buffer_union_unbuffer(&group, buffer);
        let all: Vec<P> = merged.iter().flat_map(|s| s.first().into_iter().flatten().copied()).collect();
        if all.is_empty() || box_area(bbox(&all)) < min_area {
            continue;
        }
        for s in merged {
            // To the grid, rings closed.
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
            if grid.is_empty() {
                continue;
            }
            let pxs: Vec<Vec<P>> = grid.iter().map(|r| px(r)).collect();
            if let Some(p) = extract(&grid, &pxs, min_area, min_hole_area) {
                out.push(p);
            }
        }
    }
    out
}

/// Planetiler's `extractPolygons`: the polygon if its outer ring is larger than `min_area`, with
/// the holes larger than `min_area` (all of them when `min_hole_area` is not above zero).
fn extract(poly: &Poly, rings: &[Vec<P>], min_area: f64, min_hole_area: f64) -> Option<Poly> {
    if signed(&rings[0]).abs() <= min_area {
        return None;
    }
    let mut p = vec![poly[0].clone()];
    for (h, r) in poly[1..].iter().zip(&rings[1..]) {
        if min_hole_area <= 0.0 || signed(r).abs() > min_area {
            p.push(h.clone());
        }
    }
    Some(p)
}

/// The polygons of the features of layer `layer` that `which` picks merged by [`merge_nearby`], each
/// feature on its own (the tiler has already brought the polygons of one set of properties
/// together); a feature left with none goes.
pub fn merge_layer(
    features: Vec<crate::vector::tiler::TileFeature>,
    layer: u8,
    which: impl Fn(&crate::vector::tiler::TileFeature) -> bool,
    min_area: f64,
    min_hole_area: f64,
    min_dist: f64,
    buffer: f64,
) -> Vec<crate::vector::tiler::TileFeature> {
    use crate::vector::tiler::TileGeom;
    let mut out = Vec::with_capacity(features.len());
    for mut f in features {
        if f.layer == layer
            && which(&f)
            && let TileGeom::Polygons(ps) = f.geom
        {
            let ps = merge_nearby(ps, min_area, min_hole_area, min_dist, buffer);
            if ps.is_empty() {
                continue;
            }
            f.geom = TileGeom::Polygons(ps);
        }
        out.push(f);
    }
    out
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
}
