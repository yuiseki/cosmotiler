//! Cutting only for the tiles of a box: features far larger than the map (a country, on the map of
//! a town) are cut to it first, zoom by zoom, rather than into every tile they cover.

use crate::core::projection::WebMercator;
use crate::vector::geom::{Pt, Rect, clip_line, clip_polygon_with_tol};
use crate::vector::tiler::{FaceFeature, FaceGeom};

/// At zoom `z`, in the face's coordinates (0 to 1): the tiles that meet the box, and one more on
/// every side, which is more than any layer's buffer.
fn tiles(z: u8, bounds: [f64; 4]) -> Rect {
    let (ix0, ix1, iy0, iy1) = WebMercator::tile_range(z, bounds);
    let n = (1u64 << z) as f64;
    Rect { x0: (f64::from(ix0) - 1.0) / n, y0: (f64::from(iy0) - 1.0) / n, x1: (f64::from(ix1) + 2.0) / n, y1: (f64::from(iy1) + 2.0) / n }
}

fn bbox(geom: &FaceGeom) -> Option<Rect> {
    let mut b: Option<Rect> = None;
    let mut add = |p: &Pt| {
        let r = b.get_or_insert(Rect { x0: p[0], y0: p[1], x1: p[0], y1: p[1] });
        (r.x0, r.y0, r.x1, r.y1) = (r.x0.min(p[0]), r.y0.min(p[1]), r.x1.max(p[0]), r.y1.max(p[1]));
    };
    match geom {
        FaceGeom::Point(p) => add(p),
        FaceGeom::Lines(ls) => ls.iter().flatten().for_each(&mut add),
        FaceGeom::Polygons(ps) => ps.iter().flat_map(|(o, _)| o).for_each(&mut add),
    }
    b
}

fn clip(geom: &FaceGeom, r: &Rect, tile: f64) -> Option<FaceGeom> {
    match geom {
        FaceGeom::Point(p) => (p[0] >= r.x0 && p[0] <= r.x1 && p[1] >= r.y0 && p[1] <= r.y1).then(|| geom.clone()),
        FaceGeom::Lines(ls) => {
            let ls: Vec<_> = ls.iter().flat_map(|l| clip_line(l, r)).filter(|l| l.len() >= 2).collect();
            (!ls.is_empty()).then_some(FaceGeom::Lines(ls))
        }
        FaceGeom::Polygons(ps) => {
            let ps: Vec<_> = ps
                .iter()
                .flat_map(|(o, hs)| {
                    // As precise as a cut to one tile.
                    clip_polygon_with_tol(o, hs, r, tile / 1024.0)
                })
                .collect();
            (!ps.is_empty()).then_some(FaceGeom::Polygons(ps))
        }
    }
}

/// Precomputed per-zoom tile bounding boxes for [`for_tiles`], avoiding repeated Web Mercator
/// transcendental projections on every feature.
pub struct TileBounds {
    rects: [Rect; 24],
}

impl TileBounds {
    pub fn new(bounds: [f64; 4], min: u8, max: u8) -> Self {
        let mut rects = [Rect { x0: 0.0, y0: 0.0, x1: 0.0, y1: 0.0 }; 24];
        for z in min..=max.min(23) {
            rects[z as usize] = tiles(z, bounds);
        }
        Self { rects }
    }

    /// Returns `true` if `f` lies completely inside the box at every zoom in `lo..=hi` (so it
    /// can be kept as-is without cloning or clipping).
    #[inline]
    pub fn contains_whole(&self, f: &FaceFeature, min: u8, max: u8) -> bool {
        let (lo, hi) = (f.min.max(min), f.max.min(max));
        if lo > hi {
            return true;
        }
        let Some(b) = bbox(&f.geom) else { return false };
        // The padded tile rect shrinks monotonically with zoom, so containment at `hi` implies
        // containment at every zoom `z <= hi`.
        let r = self.rects[hi as usize];
        b.x0 >= r.x0 && b.x1 <= r.x1 && b.y0 >= r.y0 && b.y1 <= r.y1
    }

    pub fn for_tiles(&self, f: &FaceFeature, min: u8, max: u8) -> Vec<FaceFeature> {
        let (lo, hi) = (f.min.max(min), f.max.min(max));
        let Some(b) = bbox(&f.geom) else { return vec![] };
        let mut out = vec![];
        let mut whole: Option<u8> = None;
        for z in lo..=hi {
            let r = self.rects[z as usize];
            if b.x0 > r.x1 || b.x1 < r.x0 || b.y0 > r.y1 || b.y1 < r.y0 {
                break;
            }
            if b.x0 >= r.x0 && b.x1 <= r.x1 && b.y0 >= r.y0 && b.y1 <= r.y1 {
                whole = Some(z);
                continue;
            }
            // Nothing of it near the tiles of one zoom: nor near those of the next.
            let Some(geom) = clip(&f.geom, &r, 1.0 / (1u64 << z) as f64) else { break };
            out.push(FaceFeature { min: z, max: z, geom, ..*f });
        }
        if let Some(z) = whole {
            out.insert(0, FaceFeature { min: lo, max: z, ..f.clone() });
        }
        out
    }
}

/// The feature as what is to be cut for the tiles of the box from zoom `min` to `max`: itself for
/// the zooms where it is not larger than they are, then for each zoom what of it is near them.
pub fn for_tiles(f: &FaceFeature, bounds: [f64; 4], min: u8, max: u8) -> Vec<FaceFeature> {
    let tb = TileBounds::new(bounds, f.min.max(min), f.max.min(max));
    tb.for_tiles(f, min, max)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// About the middle of the world, a box of one tile at zoom 10.
    const BOX: [f64; 4] = [0.1, 0.1, 0.2, 0.2];

    fn feature(geom: FaceGeom) -> FaceFeature {
        FaceFeature { face: 0, layer: 0, props: 0, min: 0, max: 14, geom }
    }

    fn square(a: f64, b: f64) -> FaceGeom {
        FaceGeom::Polygons(vec![(vec![[a, a], [b, a], [b, b], [a, b], [a, a]], vec![])])
    }

    #[test]
    fn a_large_feature_is_cut_to_the_tiles_of_each_zoom() {
        let f = feature(square(0.4, 0.6));
        let got = for_tiles(&f, BOX, 0, 14);
        // Whole while the tiles are larger than it is, then once for each zoom.
        assert_eq!((got[0].min, got[0].geom.clone()), (0, f.geom.clone()));
        let mut next = got[0].max + 1;
        for g in &got[1..] {
            assert_eq!((g.min, g.max), (next, next));
            let b = bbox(&g.geom).unwrap();
            let n = f64::from(1u32 << next);
            // At most the tiles of the box and one more on each side.
            let (ix0, ix1, _, _) = WebMercator::tile_range(next, BOX);
            assert!((b.x1 - b.x0) * n <= f64::from(ix1 - ix0 + 3) + 1e-6, "zoom {next}: {b:?}");
            next += 1;
        }
        assert_eq!(next, 15);
    }

    #[test]
    fn a_small_one_is_itself_and_one_beyond_ends_where_the_tiles_leave_it() {
        let near = feature(square(0.5004, 0.5005));
        let got = for_tiles(&near, BOX, 0, 10);
        assert_eq!((got.len(), got[0].min, got[0].max), (1, 0, 10));
        let far = for_tiles(&feature(square(0.7, 0.71)), BOX, 0, 14);
        assert!(!far.is_empty() && far.iter().all(|f| f.max < 5));
        assert_eq!(for_tiles(&near, BOX, 0, 14).last().unwrap().max, 14);
    }
}
