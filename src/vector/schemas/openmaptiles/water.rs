//! `water`: lakes, ponds, rivers' areas, docks, swimming pools, and the ocean.

use super::util::{brunnel, is, truthy, v};
use super::{Geom, layer};
use crate::vector::props::Props;
use crate::vector::schema::{Class, Draw, Made, Shape};

/// Polygons smaller than 2 pixels below zoom 11, 1 pixel up to 13.
static MIN_PX: [(u8, f64); 2] = [(10, 2.0), (13, 1.0)];

/// Whether a polygon is water in OpenMapTiles' table (`osm_water_polygon`).
pub fn mapped(t: &[(&str, &str)]) -> bool {
    (is(t, "landuse", &["reservoir", "basin", "salt_pond"]).is_some()
        || is(t, "leisure", &["swimming_pool"]).is_some()
        || is(t, "natural", &["water", "bay", "spring"]).is_some()
        || is(t, "waterway", &["dock"]).is_some()
        || is(t, "water", &["river", "stream", "canal", "ditch", "drain", "pond", "basin", "wastewater"]).is_some())
        && is(t, "covered", &["yes"]).is_none()
}

fn class(t: &[(&str, &str)]) -> &'static str {
    if is(t, "waterway", &["dock"]).is_some() {
        "dock"
    } else if is(t, "water", &["river", "stream", "canal", "ditch", "drain"]).is_some() {
        "river"
    } else if is(t, "water", &["pond", "basin", "wastewater", "salt_pond"]).is_some() {
        "pond"
    } else if is(t, "leisure", &["swimming_pool"]).is_some() {
        "swimming_pool"
    } else {
        "lake"
    }
}

pub(super) fn make(t: &[(&str, &str)], g: Geom, shape: Shape, out: &mut Made) {
    if g != Geom::Polygon || !mapped(t) || v(t, "natural") == Some("bay") {
        return;
    }
    let mut p = Props::new().with("class", class(t)).with("intermittent", truthy(t, "intermittent") as i64);
    if let Some(b) = brunnel(truthy(t, "bridge"), truthy(t, "tunnel"), false) {
        p.set("brunnel", b, 12);
    }
    // Waters are merged only with themselves.
    if shape.id != 0 {
        p.set("id", shape.id, 0);
    }
    out.push((Class { layer: layer("water"), props: p, min: 6, max: u8::MAX, min_px: Some(&MIN_PX) }, Draw::Polygon));
}

/// The ocean, made from coastlines (Planetiler reads it from the water polygons file).
pub fn ocean() -> Class {
    Class { layer: layer("water"), props: Props::new().with("class", "ocean"), min: 0, max: u8::MAX, min_px: None }
}
