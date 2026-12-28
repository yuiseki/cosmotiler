//! `aeroway`: runways, taxiways, aprons, helipads as polygons and lines, gates as points.

use super::util::{is, v};
use super::{Geom, layer};
use crate::vector::props::Props;
use crate::vector::schema::{Class, Draw, Made};

const POLYGONS: &[&str] = &["aerodrome", "heliport", "runway", "helipad", "taxiway", "apron"];

static LINE_MIN_PX: [(u8, f64); 1] = [(u8::MAX, 1.0)];
static POLYGON_MIN_PX: [(u8, f64); 1] = [(u8::MAX, 2.0)];

pub(super) fn make(t: &[(&str, &str)], g: Geom, out: &mut Made) {
    let (class, min, draw) = match g {
        Geom::Polygon => match is(t, "aeroway", POLYGONS).or_else(|| is(t, "area:aeroway", POLYGONS)) {
            Some(c) => (c, 10, Draw::Polygon),
            None => return,
        },
        Geom::Line => match is(t, "aeroway", &["runway", "taxiway"]) {
            Some(c) => (c, 10, Draw::Line),
            None => return,
        },
        Geom::Point => match is(t, "aeroway", &["gate"]) {
            Some(c) => (c, 14, Draw::Point),
            None => return,
        },
    };
    let min_px: Option<&'static [(u8, f64)]> = match draw {
        Draw::Polygon => Some(&POLYGON_MIN_PX),
        Draw::Line => Some(&LINE_MIN_PX),
        _ => None,
    };
    let mut p = Props::new().with("class", class);
    if let Some(r) = v(t, "ref") {
        p.set("ref", r, 0);
    }
    out.push((Class { layer: layer("aeroway"), props: p, min, max: u8::MAX, min_px }, draw));
}
