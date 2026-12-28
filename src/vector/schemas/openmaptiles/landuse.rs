//! `landuse`: residential, commercial and industrial areas, schools, hospitals, cemeteries,
//! pitches and the like.

use super::{Geom, L_LANDUSE};
use crate::vector::props::Props;
use crate::vector::schema::{Class, Draw, Made};

static MIN_PX: [(u8, f64); 3] = [(6, 1.0), (7, 2.0), (13, 4.0)];
static RESIDENTIAL_MIN_PX: [(u8, f64); 1] = [(u8::MAX, 0.1)];

pub(super) fn make(t: &[(&str, &str)], g: Geom, out: &mut Made) {
    if g != Geom::Polygon {
        return;
    }
    let mut mapped = false;
    let mut landuse_v: Option<&str> = None;
    let mut amenity_v: Option<&str> = None;
    let mut leisure_v: Option<&str> = None;
    let mut tourism_v: Option<&str> = None;
    let mut place_v: Option<&str> = None;
    let mut waterway_v: Option<&str> = None;
    for &(k, val) in t {
        if val.is_empty() {
            continue;
        }
        match k {
            "landuse" => {
                if landuse_v.is_none() {
                    landuse_v = Some(val);
                }
                if matches!(val, "railway" | "cemetery" | "military" | "quarry" | "residential" | "commercial" | "industrial" | "garages" | "retail") {
                    mapped = true;
                }
            }
            "amenity" => {
                if amenity_v.is_none() {
                    amenity_v = Some(val);
                }
                if matches!(val, "bus_station" | "school" | "university" | "kindergarten" | "college" | "library" | "hospital" | "grave_yard") {
                    mapped = true;
                }
            }
            "leisure" => {
                if leisure_v.is_none() {
                    leisure_v = Some(val);
                }
                if matches!(val, "stadium" | "pitch" | "playground" | "track") {
                    mapped = true;
                }
            }
            "tourism" => {
                if tourism_v.is_none() {
                    tourism_v = Some(val);
                }
                if matches!(val, "theme_park" | "zoo") {
                    mapped = true;
                }
            }
            "place" => {
                if place_v.is_none() {
                    place_v = Some(val);
                }
                if matches!(val, "suburb" | "quarter" | "neighbourhood") {
                    mapped = true;
                }
            }
            "waterway" => {
                if waterway_v.is_none() {
                    waterway_v = Some(val);
                }
                if val == "dam" {
                    mapped = true;
                }
            }
            _ => {}
        }
    }
    if !mapped {
        return;
    }
    // The first of these tags, whatever its value (as OpenMapTiles' SQL reads the columns).
    let Some(c) = landuse_v.or(amenity_v).or(leisure_v).or(tourism_v).or(place_v).or(waterway_v) else { return };
    let c = if c == "grave_yard" { "cemetery" } else { c };
    let low = matches!(c, "residential" | "suburb" | "quarter" | "neighbourhood");
    let min_px: &'static [(u8, f64)] = if c == "residential" { &RESIDENTIAL_MIN_PX } else { &MIN_PX };
    let p = Props::new().with("class", c);
    out.push((Class { layer: L_LANDUSE, props: p, min: if low { 6 } else { 9 }, max: u8::MAX, min_px: Some(min_px) }, Draw::Polygon));
}
