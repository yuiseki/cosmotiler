//! Polygons that do not cross themselves. Simplifying an outline and rounding it to a tile's grid
//! can make it cross or touch itself; Planetiler repairs every such polygon
//! (`GeoUtils.snapAndFixPolygon`), as what is drawn of one depends on the program that draws it.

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
        // Four corners that all turn the same way make a ring that goes round once: most buildings.
        // (With five they can make a star.)
        if n == 4 {
            let turns = [side(r[0], r[1], r[2]), side(r[1], r[2], r[3]), side(r[2], r[3], r[0]), side(r[3], r[0], r[1])];
            if turns.iter().all(|t| *t > 0) || turns.iter().all(|t| *t < 0) {
                return true;
            }
        }
        return (0..n).all(|i| (i + 1..n).all(|j| !ring_edges_clash(r, n, i, j)));
    }
    // The edges from left to right: each is compared with those that start before it ends.
    let mut edges: Vec<(i32, i32, u32, u32)> = Vec::with_capacity(poly.iter().map(Vec::len).sum());
    for (ring, r) in poly.iter().enumerate() {
        edges.extend(r.windows(2).enumerate().map(|(i, w)| (w[0][0].min(w[1][0]), w[0][0].max(w[1][0]), ring as u32, i as u32)));
    }
    edges.sort_unstable();
    for (at, &(_, x1, ra, i)) in edges.iter().enumerate() {
        let a = &poly[ra as usize];
        for &(x0, _, rb, j) in &edges[at + 1..] {
            if x0 > x1 {
                break;
            }
            let (i, j) = (i as usize, j as usize);
            let clash = if ra == rb { ring_edges_clash(a, a.len() - 1, i.min(j), i.max(j)) } else { meet(a[i], a[i + 1], poly[rb as usize][j], poly[rb as usize][j + 1]) };
            if clash {
                return false;
            }
        }
    }
    true
}

/// The area a polygon goes round once more to the left than to the right, taking its outline to
/// the left and its holes to the right, as valid polygons on the same grid: loops the other way
/// round go, as with JTS's `buffer(0)`.
pub fn repaired(poly: &[Vec<Q>]) -> Vec<Poly> {
    let twice_area = |r: &[Q]| r.windows(2).map(|w| w[0][0] as i64 * w[1][1] as i64 - w[1][0] as i64 * w[0][1] as i64).sum::<i64>();
    let mut overlay = Overlay::<i32>::new_custom(poly.iter().map(Vec::len).sum(), IntOverlayOptions::ogc(), Default::default());
    for (i, r) in poly.iter().enumerate() {
        let area = twice_area(r);
        if r.len() < 4 || area == 0 {
            if i == 0 {
                return vec![];
            }
            continue;
        }
        let mut pts: Vec<IntPoint<i32>> = r[1..].iter().map(|p| IntPoint::new(p[0], p[1])).collect();
        if (area > 0) != (i == 0) {
            pts.reverse();
        }
        overlay.add_contour(&pts, ShapeType::Subject);
    }
    let close = |r: Vec<IntPoint<i32>>| {
        let mut q: Vec<Q> = r.iter().map(|p| [p.x, p.y]).collect();
        q.extend(q.first().copied());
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
        if !ps.iter().all(|p| is_plain(p)) {
            *ps = std::mem::take(ps).into_iter().flat_map(|p| if is_plain(&p) { vec![p] } else { repaired(&p) }).collect();
        }
        ps.iter_mut().for_each(orient);
        !ps.is_empty()
    });
    features
}
