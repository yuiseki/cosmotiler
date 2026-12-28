//! `building`: building outlines and parts from zoom 13, with 3D heights and colours at 14.

use super::util::{is, meters, v};
use super::{Geom, layer};
use crate::vector::props::Props;
use crate::vector::schema::{Class, Draw, Made};

fn material_colour(m: &str) -> Option<&'static str> {
    Some(match m {
        "cement_block" => "#6a7880",
        "brick" | "traditional" | "masonry" | "Brick" => "#bd8161",
        "plaster" => "#dadbdb",
        "wood" => "#d48741",
        "concrete" => "#d3c2b0",
        "metal" | "steel" | "tin" => "#b7b1a6",
        "stone" | "sandstone" => "#b4a995",
        "mud" | "clay" => "#9d8b75",
        "glass" => "#5a81a0",
        "timber_framing" => "#b3b0a9",
        _ => return None,
    })
}

fn number(s: Option<&str>) -> Option<f64> {
    s.and_then(|x| x.trim().parse::<f64>().ok())
}

/// Nearly every building: at zoom 13 they are merged first.
static MIN_PX: [(u8, f64); 1] = [(u8::MAX, 0.1)];

pub(super) fn make(t: &[(&str, &str)], g: Geom, out: &mut Made) {
    if g != Geom::Polygon {
        return;
    }
    let mapped = v(t, "building:part").is_some() || v(t, "building").is_some() || is(t, "aeroway", &["terminal", "hangar"]).is_some();
    let no = ["no", "none", "No"];
    if !mapped
        || is(t, "building", &no).is_some()
        || is(t, "building:part", &no).is_some()
        || is(t, "man_made", &["bridge"]).is_some()
        || is(t, "location", &["underground"]).is_some()
    {
        return;
    }
    let colour = v(t, "building:colour").map(str::to_lowercase).or_else(|| v(t, "building:material").and_then(material_colour).map(str::to_string));
    let height = v(t, "height").or_else(|| v(t, "building:height")).and_then(meters);
    let min_height = v(t, "min_height").or_else(|| v(t, "building:min_height")).and_then(meters);
    let levels = number(v(t, "levels")).or_else(|| number(v(t, "building:levels")));
    let min_levels = number(v(t, "min_level")).or_else(|| number(v(t, "building:min_level")));
    let render_height = height.unwrap_or_else(|| levels.map_or(5.0, |l| l * 3.66)).ceil() as i64;
    let render_min_height = min_height.unwrap_or_else(|| min_levels.map_or(0.0, |l| l * 3.66)).floor() as i64;
    if render_height >= 3660 || render_min_height >= 3660 {
        return;
    }
    let mut p = Props::new().with_from("render_height", render_height, 14).with_from("render_min_height", render_min_height, 14);
    if let Some(c) = colour {
        p.set("colour", c, 14);
    }
    out.push((Class { layer: layer("building"), props: p, min: 13, max: u8::MAX, min_px: Some(&MIN_PX) }, Draw::Polygon));
}
