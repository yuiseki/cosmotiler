//! `boundaries` (`layers/Boundaries.java`): ways of administrative boundary relations of level 8
//! or lower, from zoom 6; below, Natural Earth's lines (see [`super::natural_earth`]).

use super::{ANY_SIZE, class, is, v};
use crate::vector::props::Props;
use crate::vector::schema::{Draw, Made, Member, Shape};

/// The relations whose ways the layer reads: administrative, disputed and claimed boundaries.
pub fn reads(t: &[(&str, &str)]) -> bool {
    v(t, "type") == Some("boundary") && is(t, "boundary", &["administrative", "disputed", "claim"])
}

/// (admin level, disputed) of a relation the layer reads, none above level 8 or without one.
fn record(t: &[(&str, &str)]) -> Option<(i64, bool)> {
    if !reads(t) {
        return None;
    }
    let level = super::parse_int(v(t, "admin_level"))?;
    if level > 8 {
        return None;
    }
    let disputed = is(t, "boundary", &["disputed"]) || is(t, "disputed", &["yes"]) || v(t, "disputed_by").is_some() || v(t, "claimed_by").is_some();
    Some((level, disputed))
}

pub fn make(t: &[(&str, &str)], s: Shape, rels: &[Member<'_>], out: &mut Made) {
    if !s.line || rels.is_empty() || is(t, "natural", &["coastline"]) || is(t, "maritime", &["yes"]) {
        return;
    }
    let recs: Vec<(i64, bool)> = rels.iter().filter_map(|r| record(r.tags)).collect();
    let Some(level) = recs.iter().map(|r| r.0).min() else { return };
    let (kind, min) = match level {
        2 => ("country", 6),
        3 | 4 => ("region", 6),
        5 | 6 => ("county", 8),
        _ => ("locality", 10),
    };
    let disputed = recs.iter().any(|r| r.1)
        || is(t, "boundary", &["disputed", "claim"])
        || is(t, "disputed", &["yes"])
        || v(t, "disputed_by").is_some()
        || v(t, "claimed_by").is_some();
    let sort_rank = 289 - disputed as i64;
    let mut p = Props::new().with("kind", kind).with("kind_detail", level).with("sort_rank", sort_rank);
    if disputed {
        p.set("disputed", true, 0);
    }
    out.push((class("boundaries", p, min, 15, &ANY_SIZE), Draw::Line));
}
