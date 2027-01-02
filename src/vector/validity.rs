//! Polygons that do not cross themselves. Simplifying an outline and rounding it to a tile's grid
//! can make it cross or touch itself; Planetiler repairs every such polygon
//! (`GeoUtils.snapAndFixPolygon`), as what is drawn of one depends on the program that draws it.

use std::cell::RefCell;

use i_overlay::core::fill_rule::FillRule;
use i_overlay::core::overlay::{IntOverlayOptions, Overlay, ShapeType};
use i_overlay::core::overlay_rule::OverlayRule;
use i_overlay::i_float::int::point::IntPoint;

use crate::vector::polymerge::Poly;
use crate::vector::tiler::{TileFeature, TileGeom};

type Q = [i32; 2];

/// Which side of the line from `a` to `b` a point is on: positive to the left, 0 on it.
fn side(a: Q, b: Q, p: Q) -> i64 {
    (b[0] as i64 - a[0] as i64) * (p[1] as i64 - a[1] as i64) - (b[1] as i64 - a[1] as i64) * (p[0] as i64 - a[0] as i64)
}

fn boxes_meet(a: Q, b: Q, c: Q, d: Q) -> bool {
    a[0].max(b[0]) >= c[0].min(d[0]) && c[0].max(d[0]) >= a[0].min(b[0]) && a[1].max(b[1]) >= c[1].min(d[1]) && c[1].max(d[1]) >= a[1].min(b[1])
}

/// Whether two edges have a point in common.
fn meet(a: Q, b: Q, c: Q, d: Q) -> bool {
    boxes_meet(a, b, c, d) && side(c, d, a).signum() * side(c, d, b).signum() <= 0 && side(a, b, c).signum() * side(a, b, d).signum() <= 0
}

/// Whether the edge from `b` to `c` runs back over the one from `a` to `b`.
fn folds(a: Q, b: Q, c: Q) -> bool {
    side(a, b, c) == 0 && (b[0] as i64 - a[0] as i64) * (c[0] as i64 - b[0] as i64) + (b[1] as i64 - a[1] as i64) * (c[1] as i64 - b[1] as i64) <= 0
}

/// Whether edge `i` and edge `j` (`i < j`) of a closed ring of `n` edges have more in common than
/// the point where one follows the other.
fn ring_edges_clash(r: &[Q], n: usize, i: usize, j: usize) -> bool {
    if j == i + 1 {
        folds(r[i], r[j], r[j + 1])
    } else if i == 0 && j == n - 1 {
        folds(r[j], r[0], r[1])
    } else {
        meet(r[i], r[i + 1], r[j], r[j + 1])
    }
}

thread_local! {
    static PLAIN_EDGES: RefCell<Vec<(i32, i32, i32, i32, u32, u32)>> = const { RefCell::new(Vec::new()) };
    static REPAIR_PTS: RefCell<Vec<IntPoint<i32>>> = const { RefCell::new(Vec::new()) };
}

/// Whether the edges of a polygon's closed rings have no point in common but where one follows
/// another: it is then valid as it is. (One whose hole touches its outline in a point is valid
/// too; [`repaired`] gives it back.)
pub fn is_plain(poly: &[Vec<Q>]) -> bool {
    if poly.iter().any(|r| r.len() < 4) {
        return false;
    }
    if let [r] = poly
        && r.len() <= 17
    {
        let n = r.len() - 1;
        // A non-degenerate triangle never self-intersects.
        if n == 3 {
            return side(r[0], r[1], r[2]) != 0;
        }
        // Four corners that all turn the same way make a ring that goes round once: most buildings.
        // (With five they can make a star.)
        if n == 4 {
            let t0 = side(r[0], r[1], r[2]);
            let t1 = side(r[1], r[2], r[3]);
            let t2 = side(r[2], r[3], r[0]);
            let t3 = side(r[3], r[0], r[1]);
            if (t0 > 0 && t1 > 0 && t2 > 0 && t3 > 0) || (t0 < 0 && t1 < 0 && t2 < 0 && t3 < 0) {
                return true;
            }
        }
        return (0..n).all(|i| (i + 1..n).all(|j| !ring_edges_clash(r, n, i, j)));
    }
    // The edges from left to right: each is compared with those that start before it ends.
    PLAIN_EDGES.with(|cell| {
        let mut edges = cell.borrow_mut();
        edges.clear();
        for (ring, r) in poly.iter().enumerate() {
            edges.extend(r.windows(2).enumerate().map(|(i, w)| {
                let (a, b) = (w[0], w[1]);
                (a[0].min(b[0]), a[0].max(b[0]), a[1].min(b[1]), a[1].max(b[1]), ring as u32, i as u32)
            }));
        }
        edges.sort_unstable_by_key(|e| (e.0, e.1, e.4, e.5));
        for (at, &(_, x1, y0, y1, ra, i)) in edges.iter().enumerate() {
            let a = &poly[ra as usize];
            for &(x0, _, fy0, fy1, rb, j) in &edges[at + 1..] {
                if x0 > x1 {
                    break;
                }
                if fy0 > y1 || fy1 < y0 {
                    continue;
                }
                let (i, j) = (i as usize, j as usize);
                let clash =
                    if ra == rb { ring_edges_clash(a, a.len() - 1, i.min(j), i.max(j)) } else { meet(a[i], a[i + 1], poly[rb as usize][j], poly[rb as usize][j + 1]) };
                if clash {
                    return false;
                }
            }
        }
        true
    })
}

/// The area a polygon goes round once more to the left than to the right, taking its outline to
/// the left and its holes to the right, as valid polygons on the same grid: loops the other way
/// round go, as with JTS's `buffer(0)`.
pub fn repaired(poly: &[Vec<Q>]) -> Vec<Poly> {
    let twice_area = |r: &[Q]| r.windows(2).map(|w| w[0][0] as i64 * w[1][1] as i64 - w[1][0] as i64 * w[0][1] as i64).sum::<i64>();
    let mut overlay = Overlay::<i32>::new_custom(poly.iter().map(Vec::len).sum(), IntOverlayOptions::ogc(), Default::default());
    let empty_outer = REPAIR_PTS.with(|cell| {
        let mut pts = cell.borrow_mut();
        for (i, r) in poly.iter().enumerate() {
            let area = twice_area(r);
            if r.len() < 4 || area == 0 {
                if i == 0 {
                    return true;
                }
                continue;
            }
            pts.clear();
            pts.extend(r[1..].iter().map(|p| IntPoint::new(p[0], p[1])));
            if (area > 0) != (i == 0) {
                pts.reverse();
            }
            overlay.add_contour(&pts, ShapeType::Subject);
        }
        false
    });
    if empty_outer {
        return vec![];
    }
    let close = |r: Vec<IntPoint<i32>>| {
        let mut q: Vec<Q> = Vec::with_capacity(r.len() + 1);
        q.extend(r.iter().map(|p| [p.x, p.y]));
        if let Some(&first) = q.first() {
            q.push(first);
        }
        q
    };
    overlay.overlay(OverlayRule::Subject, FillRule::Positive).into_iter().map(|s| s.into_iter().map(close).collect()).collect()
}

/// Turn the rings of a polygon to go round their own way, the outline to the left and holes to the
/// right: rounding can turn a small one over, and readers tell by it what is a hole.
fn orient(poly: &mut Poly) {
    for (i, r) in poly.iter_mut().enumerate() {
        let twice_area: i64 = r.windows(2).map(|w| i64::from(w[0][0]) * i64::from(w[1][1]) - i64::from(w[1][0]) * i64::from(w[0][1])).sum();
        if (twice_area < 0) == (i == 0) {
            r.reverse();
        }
    }
}

/// The features of a tile with every polygon that crosses itself repaired, and all rings going
/// round their own way; those of which nothing is left go.
pub fn repair(features: Vec<TileFeature>) -> Vec<TileFeature> {
    let mut features = features;
    features.retain_mut(|f| {
        let TileGeom::Polygons(ps) = &mut f.geom else { return true };
        if let Some(first_bad) = ps.iter().position(|p| !is_plain(p)) {
            let old = std::mem::take(ps);
            let mut out = Vec::with_capacity(old.len());
            let mut iter = old.into_iter();
            for p in iter.by_ref().take(first_bad) {
                out.push(p);
            }
            if let Some(bad) = iter.next() {
                out.extend(repaired(&bad));
            }
            for p in iter {
                if is_plain(&p) {
                    out.push(p);
                } else {
                    out.extend(repaired(&p));
                }
            }
            *ps = out;
        }
        ps.iter_mut().for_each(orient);
        !ps.is_empty()
    });
    features
}
