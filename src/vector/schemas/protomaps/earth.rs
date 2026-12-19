//! `earth` (`layers/Earth.java`): the land from zoom 6 (made from coastlines; below, Natural
//! Earth's), cliffs from 12 and island labels from 6.

use super::{ONE_PX, class, names::set_names};
use crate::vector::props::Props;
use crate::vector::schema::{Class, Draw, Made, Shape};

/// Protomaps' simplification tolerance for water lines, in pixels.
pub const PIXEL_TOLERANCE: f64 = 0.2;
/// The smallest polygon Protomaps keeps of earth and water, in square pixels.
pub const MIN_AREA: f64 = 1.0;
/// The buffer Protomaps merges earth and water polygons with, in pixels.
pub const BUFFER: f64 = 0.0625;

/// The land made from coastlines.
pub fn land() -> Class {
    class("earth", Props::new().with("kind", "earth"), 6, 15, &ONE_PX)
}

/// The lowest zoom at which a polygon of this Web Mercator area is `px` pixels across (as the
/// square root of its area) on 256-pixel tiles, as Planetiler's minimum pixel size of points made
/// from polygons; 15 (where Protomaps shows any) at most.
pub fn min_zoom_for_px(area_world: f64, px: f64) -> u8 {
    let size = area_world.max(0.0).sqrt() * 256.0;
    (0..15).find(|z| size * (1u64 << z) as f64 >= px).unwrap_or(15)
}

pub fn make(t: &[(&str, &str)], s: Shape, out: &mut Made) {
    if s.line && !s.polygon && super::is(t, "natural", &["cliff"]) {
        let mut p = Props::new().with("min_zoom", 13i64).with("kind", "cliff");
        set_names(&mut p, t, 0);
        out.push((class("earth", p, 12, 15, &ONE_PX), Draw::Line));
    }
    if s.polygon && super::is(t, "place", &["island"]) {
        let mut p = Props::new().with("kind", "island");
        set_names(&mut p, t, 0);
        let min = min_zoom_for_px(s.area_world, 20.0).max(6);
        out.push((class("earth", p, min, 15, &ONE_PX), Draw::PointOnSurface));
    }
}
