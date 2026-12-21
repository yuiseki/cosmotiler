//! `water_name`: labels of oceans, seas, bays and straits (points) and of lakes (a point inside,
//! or along the lake's centerline when there is one).

use super::util::{is, names, truthy, v};
use super::{Geom, layer};
use crate::vector::props::Props;
use crate::vector::schema::{Class, Draw, Made, Shape};
use crate::vector::sources::lake_centerlines::Centerlines;

/// The first zoom at which a polygon of this Web Mercator area is `px` pixels across (its square
/// root), as Planetiler's minimum pixel size of a label's source polygon.
pub fn zoom_for_size(area_world: f64, px: f64) -> u8 {
    if area_world <= 0.0 {
        return u8::MAX;
    }
    (px / 256.0 / area_world.sqrt()).log2().ceil().clamp(0.0, 30.0) as u8
}

/// The least length of a centerline whose water's name has this many letters, up to zoom 13: 6
/// pixels a letter (Planetiler's `setMinPixelSizeBelowZoom(13, 6 * name.length())`).
static LINE_PX: [[(u8, f64); 1]; 256] = {
    let mut t = [[(13u8, 0.0); 1]; 256];
    let mut i = 0;
    while i < 256 {
        t[i][0].1 = 6.0 * i as f64;
        i += 1;
    }
    t
};

pub(super) fn make(t: &[(&str, &str)], g: Geom, shape: Shape, ne: &super::natural_earth::Index, centerlines: Option<&Centerlines>, out: &mut Made) {
    match g {
        Geom::Point => {
            if (is(t, "place", &["ocean", "sea"]).is_none() && is(t, "natural", &["bay", "strait"]).is_none()) || v(t, "name").is_none_or(|n| n.trim().is_empty()) {
                return;
            }
            let place = v(t, "place");
            let natural = v(t, "natural");
            // The zoom from the Natural Earth sea of that name nearby, else from the rank tag.
            let rank = shape.at.and_then(|at| ne.marine_rank(at, t)).or_else(|| v(t, "rank").and_then(|r| r.trim().parse::<i64>().ok()));
            let min = if place == Some("ocean") {
                0
            } else if let Some(r) = rank {
                r.clamp(0, 14) as u8
            } else if natural == Some("bay") {
                13
            } else {
                8
            };
            let mut p = Props::new();
            names(&mut p, t);
            if let Some(c) = natural.or(place) {
                p.set("class", c, 0);
            }
            p.set("intermittent", truthy(t, "intermittent") as i64, 0);
            out.push((Class { layer: layer("water_name"), props: p, min, max: u8::MAX, min_px: None }, Draw::Point));
        }
        Geom::Polygon => {
            let Some(name) = v(t, "name").filter(|_| super::water::mapped(t) && v(t, "leisure") != Some("swimming_pool")) else { return };
            let place = v(t, "place");
            // A bay's or a sea's centerline from zoom 9, a lake's from zoom 3.
            let (c, line_from) = if v(t, "natural") == Some("bay") {
                ("bay", 9)
            } else if place == Some("sea") {
                ("sea", 9)
            } else {
                ("lake", 3)
            };
            let mut p = Props::new();
            names(&mut p, t);
            p.set("class", c, 0);
            p.set("intermittent", truthy(t, "intermittent") as i64, 0);
            let first = if matches!(place, Some("sea" | "ocean")) { 0 } else { 3 };
            let lined = centerlines.is_some_and(|l| l.contains_key(&shape.id.abs()));
            if lined {
                // Along the centerline where it is at least 6 pixels a letter of the name long
                // (Java's length of it), up to zoom 13.
                let letters = name.encode_utf16().count().min(LINE_PX.len() - 1);
                out.push((Class { layer: layer("water_name"), props: p.clone(), min: line_from, max: u8::MAX, min_px: Some(&LINE_PX[letters]) }, Draw::KeptLines));
                if first >= line_from {
                    return;
                }
            }
            // A point inside, below the centerline's first zoom when there is one. Shown where the
            // water is at least 128 pixels across, at zoom 13 too (Planetiler's
            // `setMinPixelSizeBelowZoom(13, 128)` holds at and below 13), and at 14 whatever its size.
            let min = first.max(zoom_for_size(shape.area_world, 128.0).min(14));
            let max = if lined { line_from - 1 } else { u8::MAX };
            if min <= max {
                out.push((Class { layer: layer("water_name"), props: p, min, max, min_px: None }, Draw::PointOnSurface));
            }
        }
        Geom::Line => {}
    }
}
