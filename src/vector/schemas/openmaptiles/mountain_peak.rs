//! `mountain_peak`: peaks, volcanoes and saddles as points, ridges, cliffs and arêtes as lines.

use super::util::{elevation, is, meters, names, v};
use super::{Geom, layer};
use crate::vector::props::Props;
use crate::vector::schema::{Class, Draw, Made};

pub(super) fn make(t: &[(&str, &str)], g: Geom, out: &mut Made) {
    match g {
        Geom::Point => {
            let Some(c) = is(t, "natural", &["peak", "volcano", "saddle"]) else { return };
            let m = v(t, "ele").and_then(meters);
            let named = v(t, "name").is_some();
            if !(m.is_some_and(|m| m.abs() < 10_000.0) || named) {
                return;
            }
            let mut p = Props::new().with("class", c);
            names(&mut p, t);
            if let Some(m) = m {
                elevation(&mut p, Some(&m.to_string()));
            }
            let sort = m.map_or(0, |m| m as i64) + if v(t, "wikipedia").is_some() { 10_000 } else { 0 } + if named { 10_000 } else { 0 };
            p.set("_sort", sort, 0);
            out.push((Class { layer: layer("mountain_peak"), props: p, min: 7, max: u8::MAX, min_px: None }, Draw::Point));
        }
        Geom::Line => {
            let Some(c) = is(t, "natural", &["ridge", "cliff", "arete"]) else { return };
            let rank = 3 - v(t, "wikipedia").is_some() as i64 - v(t, "name").is_some() as i64;
            let mut p = Props::new().with("class", c).with("rank", rank);
            names(&mut p, t);
            out.push((Class { layer: layer("mountain_peak"), props: p, min: 13, max: u8::MAX, min_px: None }, Draw::Line));
        }
        Geom::Polygon => {}
    }
}
