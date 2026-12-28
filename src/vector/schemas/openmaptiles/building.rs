//! `building`: building outlines and parts from zoom 13, with 3D heights and colours at 14.

use super::util::meters;
use super::{Geom, L_BUILDING};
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
    let mut mapped = false;
    let mut colour_val: Option<&str> = None;
    let mut material_val: Option<&str> = None;
    let mut height_val: Option<&str> = None;
    let mut b_height_val: Option<&str> = None;
    let mut min_height_val: Option<&str> = None;
    let mut b_min_height_val: Option<&str> = None;
    let mut levels_val: Option<&str> = None;
    let mut b_levels_val: Option<&str> = None;
    let mut min_level_val: Option<&str> = None;
    let mut b_min_level_val: Option<&str> = None;

    for &(k, val) in t {
        if val.is_empty() {
            continue;
        }
        match k {
            "building" | "building:part" => {
                if matches!(val, "no" | "none" | "No") {
                    return;
                }
                mapped = true;
            }
            "aeroway" => {
                if matches!(val, "terminal" | "hangar") {
                    mapped = true;
                }
            }
            "man_made" => {
                if val == "bridge" {
                    return;
                }
            }
            "location" => {
                if val == "underground" {
                    return;
                }
            }
            "building:colour" => colour_val = Some(val),
            "building:material" => material_val = Some(val),
            "height" => height_val = Some(val),
            "building:height" => b_height_val = Some(val),
            "min_height" => min_height_val = Some(val),
            "building:min_height" => b_min_height_val = Some(val),
            "levels" => levels_val = Some(val),
            "building:levels" => b_levels_val = Some(val),
            "min_level" => min_level_val = Some(val),
            "building:min_level" => b_min_level_val = Some(val),
            _ => {}
        }
    }
    if !mapped {
        return;
    }
    let colour = colour_val
        .map(str::to_lowercase)
        .or_else(|| material_val.and_then(material_colour).map(str::to_string));
    let height = height_val.or(b_height_val).and_then(meters);
    let min_height = min_height_val.or(b_min_height_val).and_then(meters);
    let levels = number(levels_val).or_else(|| number(b_levels_val));
    let min_levels = number(min_level_val).or_else(|| number(b_min_level_val));
    let render_height = height.unwrap_or_else(|| levels.map_or(5.0, |l| l * 3.66)).ceil() as i64;
    let render_min_height = min_height.unwrap_or_else(|| min_levels.map_or(0.0, |l| l * 3.66)).floor() as i64;
    if render_height >= 3660 || render_min_height >= 3660 {
        return;
    }
    let mut p = Props::new()
        .with_from("render_height", render_height, 14)
        .with_from("render_min_height", render_min_height, 14);
    if let Some(c) = colour {
        p.set("colour", c, 14);
    }
    out.push((Class { layer: L_BUILDING, props: p, min: 13, max: u8::MAX, min_px: Some(&MIN_PX) }, Draw::Polygon));
}
