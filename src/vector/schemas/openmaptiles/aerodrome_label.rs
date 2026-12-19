//! `aerodrome_label`: airports, at the centroid of their area, with their class and codes.

use super::util::{elevation, is, names, v};
use super::{Geom, layer};
use crate::vector::props::Props;
use crate::vector::schema::{Class, Draw, Made};

/// The class: from `aerodrome`, `aerodrome:type` and `military`, the first that fits.
pub(super) fn class(t: &[(&str, &str)]) -> &'static str {
    let a = v(t, "aerodrome");
    let ty = v(t, "aerodrome:type");
    if a == Some("international") || ty == Some("international") {
        "international"
    } else if a == Some("public") || ty.is_some_and(|x| x.contains("public") || x == "civil") {
        "public"
    } else if a == Some("regional") || ty == Some("regional") {
        "regional"
    } else if a == Some("military") || ty.is_some_and(|x| x.contains("military")) || v(t, "military") == Some("airfield") {
        "military"
    } else if a == Some("private") || ty == Some("private") {
        "private"
    } else {
        "other"
    }
}

pub(super) fn make(t: &[(&str, &str)], g: Geom, out: &mut Made) {
    if g == Geom::Line || is(t, "aeroway", &["aerodrome"]).is_none() {
        return;
    }
    let class = class(t);
    let iata = v(t, "iata");
    let mut p = Props::new();
    names(&mut p, t);
    elevation(&mut p, v(t, "ele"));
    if let Some(x) = iata {
        p.set("iata", x, 0);
    }
    if let Some(x) = v(t, "icao") {
        p.set("icao", x, 0);
    }
    p.set("class", class, 0);
    let min = if iata.is_some() && class == "international" { 8 } else { 10 };
    let draw = if g == Geom::Point { Draw::Point } else { Draw::Centroid };
    out.push((Class { layer: layer("aerodrome_label"), props: p, min, max: u8::MAX, min_px: None }, draw));
}
