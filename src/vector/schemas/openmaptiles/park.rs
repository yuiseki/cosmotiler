//! `park`: national parks, nature reserves and protected areas, with a label point each.

use super::util::{is, names, v};
use super::{Geom, layer};
use crate::vector::props::Props;
use crate::vector::schema::{Class, Draw, Made, Shape};

fn protect_class(c: &str) -> Option<&'static str> {
    Some(match c {
        "1a" | "3" | "5" => "conservation",
        "1b" => "wilderness_preserve",
        "2" => "national_park",
        "4" => "wildlife_refuge",
        "6" => "sustainable",
        _ => return None,
    })
}

fn class(t: &[(&str, &str)]) -> String {
    let boundary = v(t, "boundary");
    if v(t, "maritime").is_some_and(|m| m == "yes" || m == "1" || m == "true") {
        "marine".into()
    } else if boundary == Some("national_park") {
        "national_park".into()
    } else if boundary == Some("protected_area") {
        v(t, "protected_area")
            .map(str::to_string)
            .or_else(|| v(t, "protect_class").and_then(protect_class).map(str::to_string))
            .or_else(|| v(t, "protection_title").map(str::to_string))
            .unwrap_or_else(|| "protected_area".into())
    } else if v(t, "leisure") == Some("nature_reserve") {
        "nature_reserve".into()
    } else if v(t, "leisure") == Some("recreation_ground") {
        "recreation_ground".into()
    } else if v(t, "historic").is_some() {
        "historic".into()
    } else {
        "nature_reserve".into()
    }
}

/// The zoom a park's label starts at: where its area passes 70,000 m² × 2^(20 − zoom), from 5 to 14.
fn label_zoom(area_world: f64) -> u8 {
    let world_70k = (70_000f64.sqrt() / 40_075_016.685_578_49).powi(2);
    if area_world <= 0.0 {
        return 14;
    }
    (20.0 - (area_world / world_70k).log2()).floor().clamp(5.0, 14.0) as u8
}

static MIN_PX: [(u8, f64); 1] = [(u8::MAX, 2.0)];

pub(super) fn make(t: &[(&str, &str)], g: Geom, shape: Shape, out: &mut Made) {
    if g != Geom::Polygon {
        return;
    }
    let mapped = is(t, "leisure", &["nature_reserve"]).is_some()
        || is(t, "boundary", &["national_park", "protected_area", "aboriginal_lands"]).is_some()
        || is(t, "historic", &["archaeological_site", "battlefield", "district"]).is_some();
    if !mapped {
        return;
    }
    let c = class(t);
    let named = v(t, "name").is_some();
    let mut outline = Props::new().with_from("class", c.as_str(), 5);
    let mut label = Props::new().with("class", c.as_str());
    if named {
        let mut n = Props::new();
        names(&mut n, t);
        for a in &n.attrs {
            if !a.key.starts_with("name:") || a.key == "name:latin" || a.key == "name:nonlatin" {
                outline.set(a.key, a.val.clone(), 5);
            }
        }
        label.attrs.extend(n.attrs);
        let wiki = v(t, "wikipedia").is_some() || v(t, "wikidata").is_some();
        let sort = ((c == "national_park") as i64) << 40 | (wiki as i64) << 39 | (shape.area_world.max(1e-30).log2() * 1000.0 + 200_000.0).max(0.0) as i64;
        label.set("_sort", sort, 0);
    }
    out.push((Class { layer: layer("park"), props: outline, min: 4, max: u8::MAX, min_px: Some(&MIN_PX) }, Draw::Polygon));
    if named {
        out.push((Class { layer: layer("park"), props: label, min: label_zoom(shape.area_world), max: u8::MAX, min_px: None }, Draw::PointOnSurface));
    }
}
