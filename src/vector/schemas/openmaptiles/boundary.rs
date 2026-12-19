//! `boundary`: administrative boundaries, drawn from the ways of `boundary=administrative`
//! relations with the lowest admin level among them, and the outlines of aboriginal lands.
//!
//! Not yet here: Natural Earth below zoom 5, and `adm0_l`/`adm0_r` (the countries on either side
//! of a national border, which Planetiler finds from the countries' polygons).

use super::util::{is, names, truthy, v};
use super::{Geom, layer};
use crate::vector::props::Props;
use crate::vector::schema::{Class, Draw, Made, Member};

/// Whether a relation is an administrative boundary whose ways make the layer.
pub fn reads(t: &[(&str, &str)]) -> bool {
    v(t, "type") == Some("boundary") && v(t, "boundary") == Some("administrative") && v(t, "admin_level").is_some()
}

/// The admin level, rounded, as Planetiler reads it: the first number in the tag.
fn admin_level(t: &[(&str, &str)]) -> Option<i64> {
    let s = v(t, "admin_level")?;
    let start = s.find(|c: char| c.is_ascii_digit() || c == '-' || c == '.')?;
    let num: String = s[start..].chars().take_while(|c| c.is_ascii_digit() || *c == '.' || *c == '-').collect();
    num.parse::<f64>().ok().map(|f| (f as f32 + 0.5).floor() as i64)
}

fn disputed(t: &[(&str, &str)]) -> bool {
    truthy(t, "disputed") || truthy(t, "dispute") || v(t, "border_status") == Some("dispute") || v(t, "disputed_by").is_some() || v(t, "claimed_by").is_some()
}

fn edit_name(n: &str) -> String {
    n.replace(" at ", "").chars().filter(|c| !matches!(c, ' ' | '\t' | '\n' | '\x0B' | '\x0C' | '\r')).collect::<String>().replace("Extentof", "")
}

static ALL_ZOOMS: [(u8, f64); 1] = [(u8::MAX, 0.0)];
static POLYGON_MIN_PX: [(u8, f64); 1] = [(12, 4.0)];

/// A way of administrative boundary relations: the lowest level among them, disputed if any is.
pub(super) fn way_in(t: &[(&str, &str)], g: Geom, rels: &[Member<'_>], out: &mut Made) {
    if g != Geom::Line {
        return;
    }
    let mut level = i64::MAX;
    let mut is_disputed = false;
    let mut disputed_name: Option<&str> = None;
    let mut claimed_by: Option<&str> = None;
    for r in rels.iter().filter(|r| reads(r.tags)) {
        let Some(l) = admin_level(r.tags).filter(|l| (2..=10).contains(l)) else { continue };
        let d = disputed(r.tags);
        is_disputed |= d;
        level = level.min(l);
        if d {
            disputed_name = disputed_name.or(v(r.tags, "name"));
            claimed_by = claimed_by.or(v(r.tags, "claimed_by"));
        }
    }
    if level > 10 {
        return;
    }
    if disputed(t) {
        is_disputed = true;
        disputed_name = disputed_name.or(v(t, "name"));
        claimed_by = claimed_by.or(v(t, "claimed_by"));
    }
    let maritime = truthy(t, "maritime") || v(t, "natural") == Some("coastline") || v(t, "boundary_type") == Some("maritime");
    let min = if maritime && level == 2 {
        4
    } else if level <= 4 {
        5
    } else if level <= 6 {
        9
    } else if level <= 8 {
        11
    } else {
        12
    };
    let mut p = Props::new().with("admin_level", level).with("disputed", is_disputed as i64).with("maritime", maritime as i64);
    if let Some(c) = claimed_by {
        p.set("claimed_by", c, 0);
    }
    if let Some(n) = disputed_name {
        p.set("disputed_name", edit_name(n), 0);
    }
    out.push((Class { layer: layer("boundary"), props: p, min, max: u8::MAX, min_px: Some(&ALL_ZOOMS) }, Draw::Line));
}

/// Aboriginal lands, as polygons with their names.
pub(super) fn make(t: &[(&str, &str)], g: Geom, out: &mut Made) {
    if g != Geom::Polygon || is(t, "boundary", &["aboriginal_lands"]).is_none() || v(t, "type") != Some("boundary") {
        return;
    }
    let mut p = Props::new();
    names(&mut p, t);
    p.set("class", "aboriginal_lands", 0);
    out.push((Class { layer: layer("boundary"), props: p, min: 4, max: u8::MAX, min_px: Some(&POLYGON_MIN_PX) }, Draw::Polygon));
}
