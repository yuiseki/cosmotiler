//! `landuse`: residential, commercial and industrial areas, schools, hospitals, cemeteries,
//! pitches and the like.

use super::util::{is, v};
use super::{Geom, layer};
use crate::vector::props::Props;
use crate::vector::schema::{Class, Draw, Made};

static MIN_PX: [(u8, f64); 3] = [(6, 1.0), (7, 2.0), (13, 4.0)];
static RESIDENTIAL_MIN_PX: [(u8, f64); 1] = [(u8::MAX, 0.1)];

pub(super) fn make(t: &[(&str, &str)], g: Geom, out: &mut Made) {
    if g != Geom::Polygon {
        return;
    }
    let mapped = is(t, "landuse", &["railway", "cemetery", "military", "quarry", "residential", "commercial", "industrial", "garages", "retail"]).is_some()
        || is(t, "amenity", &["bus_station", "school", "university", "kindergarten", "college", "library", "hospital", "grave_yard"]).is_some()
        || is(t, "leisure", &["stadium", "pitch", "playground", "track"]).is_some()
        || is(t, "tourism", &["theme_park", "zoo"]).is_some()
        || is(t, "place", &["suburb", "quarter", "neighbourhood"]).is_some()
        || is(t, "waterway", &["dam"]).is_some();
    if !mapped {
        return;
    }
    // The first of these tags, whatever its value (as OpenMapTiles' SQL reads the columns).
    let Some(c) = ["landuse", "amenity", "leisure", "tourism", "place", "waterway"].iter().find_map(|k| v(t, k)) else { return };
    let c = if c == "grave_yard" { "cemetery" } else { c };
    let low = matches!(c, "residential" | "suburb" | "quarter" | "neighbourhood");
    let min_px: &'static [(u8, f64)] = if c == "residential" { &RESIDENTIAL_MIN_PX } else { &MIN_PX };
    let p = Props::new().with("class", c);
    out.push((Class { layer: layer("landuse"), props: p, min: if low { 6 } else { 9 }, max: u8::MAX, min_px: Some(min_px) }, Draw::Polygon));
}
