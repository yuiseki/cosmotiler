//! `waterway`: rivers, canals, streams, drains and ditches as lines.

use super::util::{brunnel, is, names, truthy, v};
use super::{Geom, layer};
use crate::vector::props::Props;
use crate::vector::schema::{Class, Draw, Made};

/// Every line up to zoom 11, where they are merged first; then those of a pixel.
static MIN_PX: [(u8, f64); 2] = [(11, 0.0), (u8::MAX, 1.0)];

pub(super) fn make(t: &[(&str, &str)], g: Geom, out: &mut Made) {
    if g != Geom::Line {
        return;
    }
    let Some(c) = is(t, "waterway", &["stream", "river", "canal", "drain", "ditch"]) else { return };
    let min = if c == "river" && v(t, "name").is_some() {
        9
    } else {
        match c {
            "river" | "canal" => 12,
            _ => 13,
        }
    };
    let mut p = Props::new().with("class", c);
    names(&mut p, t);
    if let Some(b) = brunnel(truthy(t, "bridge"), truthy(t, "tunnel"), false) {
        p.set("brunnel", b, 12);
    }
    p.set("intermittent", truthy(t, "intermittent") as i64, 12);
    out.push((Class { layer: layer("waterway"), props: p, min, max: u8::MAX, min_px: Some(&MIN_PX) }, Draw::Line));
}
