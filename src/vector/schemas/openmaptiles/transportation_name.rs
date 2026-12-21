//! `transportation_name`: the names and refs of roads, aerial ways and ferries.
//!
//! Not yet here: the joining of lines across tiles before short ones are dropped.

use super::transportation::{Route, highway_class, highway_subclass, min_zoom, routes, NETWORKS};
use super::util::{names, truthy, v};
use super::{Geom, layer};
use crate::vector::props::{Props, TileProps, Val};
use crate::vector::linemerge::LineMerge;
use crate::vector::tiler::TileFeature;
use super::natural_earth::Index;
use crate::vector::schema::{Class, Draw, Made, Member, Shape};

/// The most routes a road's attributes list (`route_1_*` to `route_6_*`).
pub const ROUTES: usize = 6;
pub const ROUTE_KEYS: [[&str; 4]; ROUTES] = [
    ["route_1_network", "route_1_ref", "route_1_name", "route_1_colour"],
    ["route_2_network", "route_2_ref", "route_2_name", "route_2_colour"],
    ["route_3_network", "route_3_ref", "route_3_name", "route_3_colour"],
    ["route_4_network", "route_4_ref", "route_4_name", "route_4_colour"],
    ["route_5_network", "route_5_ref", "route_5_name", "route_5_colour"],
    ["route_6_network", "route_6_ref", "route_6_name", "route_6_colour"],
];

fn line(p: Props, min: u8) -> (Class, Draw) {
    (Class { layer: layer("transportation_name"), props: p, min, max: u8::MAX, min_px: None }, Draw::Line)
}

fn road(t: &[(&str, &str)], rels: &[Member<'_>], at: Option<[f64; 2]>, ne: &Index, out: &mut Made) {
    let rs: Vec<Route<'_>> = routes(t, rels, at, ne);
    let with_network = rs.iter().find(|r| r.network_type.is_some());
    let mut r#ref = v(t, "ref");
    if let Some(r) = with_network.filter(|r| !r.r#ref.is_empty()) {
        r#ref = Some(r.r#ref);
    }
    let name = v(t, "name").filter(|s| !s.is_empty());
    let r#ref = r#ref.filter(|s| !s.is_empty());
    let Some(hw) = v(t, "highway").filter(|s| !s.is_empty()) else { return };
    // Planetiler's class here ignores public_transport.
    let t2: Vec<(&str, &str)> = t.iter().copied().filter(|(k, _)| *k != "public_transport").collect();
    let Some(class) = highway_class(&t2) else { return };
    if truthy(t, "area") || (name.is_none() && r#ref.is_none()) {
        return;
    }
    let link = hw.ends_with("_link");
    let base = class.strip_suffix("_construction").unwrap_or(class);
    let floor = if base == "trunk" {
        8
    } else if base == "motorway" {
        6
    } else if link {
        13
    } else {
        12
    };
    let Some(min) = min_zoom(&t2, class, &rs).map(|m| m.max(floor)) else { return };
    let mut p = Props::new();
    names(&mut p, t);
    if let Some(r) = r#ref {
        p.set("ref", r, 0);
        p.set("ref_length", r.encode_utf16().count() as i64, 0);
    }
    match with_network.and_then(|r| r.network_type) {
        Some(n) => p.set("network", NETWORKS[n as usize], 0),
        None if r#ref.is_some() => p.set("network", "road", 0),
        None => {}
    }
    p.set("class", class, 0);
    if let Some(s) = highway_subclass(class, &t2) {
        p.set("subclass", s, 0);
    }
    let mut seen: Vec<(Option<&str>, &str, Option<&str>, Option<&str>)> = vec![];
    for r in &rs {
        let key = (r.network, r.r#ref, r.name, r.colour);
        if seen.contains(&key) {
            continue;
        }
        seen.push(key);
        let Some(keys) = ROUTE_KEYS.get(seen.len() - 1) else { break };
        let vals = [r.network, Some(r.r#ref).filter(|s| !s.is_empty()), r.name, r.colour];
        for (k, x) in keys.iter().zip(vals) {
            if let Some(x) = x {
                p.set(k, x, 0);
            }
        }
    }
    if matches!(hw, "footway" | "steps") {
        if let Some(l) = v(t, "layer").and_then(|x| x.trim().parse::<i64>().ok()).filter(|l| *l != 0) {
            p.set("layer", l, 12);
        }
        if let Some(l) = v(t, "level").and_then(|x| x.trim().parse::<i64>().ok()) {
            p.set("level", l, 12);
        }
        if truthy(t, "indoor") {
            p.set("indoor", 1i64, 12);
        }
    }
    out.push(line(p, min));
}

/// The classes of road a motorway junction takes its own from, lowest first (Planetiler's
/// `HighwayClass`: links and other roads tell a junction nothing).
const JUNCTION_ROADS: [&str; 6] = ["unclassified", "tertiary", "secondary", "primary", "trunk", "motorway"];

/// Whether a node is a motorway junction: it waits for the roads through it.
pub(super) fn is_junction(t: &[(&str, &str)]) -> bool {
    v(t, "highway") == Some("motorway_junction")
}

/// What a way tells the junctions on it: its place among [`JUNCTION_ROADS`], from 1; else 0.
pub(super) fn junction_rank(t: &[(&str, &str)]) -> u8 {
    v(t, "highway").and_then(|h| JUNCTION_ROADS.iter().position(|r| *r == h)).map_or(0, |i| i as u8 + 1)
}

/// A motorway junction on a road of this rank: a point from zoom 10, of the road's class.
pub(super) fn junction(t: &[(&str, &str)], rank: u8, out: &mut Made) {
    let Some(road) = JUNCTION_ROADS.get(rank.wrapping_sub(1) as usize) else { return };
    let Some(class) = highway_class(&[("highway", road)]) else { return };
    let mut p = Props::new();
    names(&mut p, t);
    if let Some(r) = v(t, "ref") {
        p.set("ref", r, 0);
        p.set("ref_length", r.encode_utf16().count() as i64, 0);
    }
    p.set("class", class, 0);
    p.set("subclass", "junction", 0);
    if let Some(l) = v(t, "layer").and_then(|x| x.trim().parse::<i64>().ok()).filter(|l| *l != 0) {
        p.set("layer", l, 0);
    }
    out.push((Class { layer: layer("transportation_name"), props: p, min: 10, max: u8::MAX, min_px: None }, Draw::Point));
}

pub(super) fn make(t: &[(&str, &str)], g: Geom, shape: Shape, rels: &[Member<'_>], ne: &Index, out: &mut Made) {
    if g != Geom::Line {
        return;
    }
    road(t, rels, shape.at, ne, out);
    let named = v(t, "name").is_some_and(|s| !s.is_empty());
    if named && matches!(v(t, "aerialway"), Some("chair_lift" | "drag_lift" | "platter" | "t-bar" | "gondola" | "cable_car" | "j-bar" | "mixed_lift")) {
        let mut p = Props::new();
        names(&mut p, t);
        p.set("class", "aerialway", 0);
        p.set("subclass", v(t, "aerialway").unwrap(), 0);
        out.push(line(p, 12));
    }
    if named && v(t, "route") == Some("ferry") {
        let mut p = Props::new();
        names(&mut p, t);
        p.set("class", "ferry", 0);
        out.push(line(p, 12));
    }
}

/// Name lines merged as Planetiler's OpenMapTiles profile merges them (`mergeLineStrings` with a
/// length limit): below zoom 14, lines shorter than a few kilometres go up to zoom 11, and at zooms
/// 12 and 13 those shorter than their label would be (6 pixels a character of the name, or of the
/// ref); unnamed ones go. Lines are merged and measured within their tile.
pub(super) fn tile(zoom: u8, features: Vec<TileFeature>, props: &TileProps<'_>, tolerance: f64) -> Vec<TileFeature> {
    let metres = match zoom {
        6 | 7 => Some(20_000.0),
        8 => Some(14_000.0),
        9 => Some(8_000.0),
        10 => Some(4_000.0),
        11 => Some(2_000.0),
        _ => None,
    };
    let px_per_m = 256.0 * (1u64 << zoom) as f64 / 40_075_016.685_578_49;
    let min_px = |f: &TileFeature| -> f64 {
        if zoom >= 14 {
            return 0.0;
        }
        if let Some(m) = metres {
            return m * px_per_m;
        }
        let p = props.get(f.props);
        let text = |k| match p.get(k) {
            Some(Val::Str(s)) => Some(s.encode_utf16().count() as f64),
            _ => None,
        };
        text("name").or(text("ref")).map_or(f64::MAX, |n| n * 6.0)
    };
    let me = layer("transportation_name");
    // Points (motorway junctions) are not lines: they stay.
    let features: Vec<TileFeature> = features.into_iter().filter(|f| f.layer != me || !matches!(f.geom, crate::vector::tiler::TileGeom::Lines(_)) || min_px(f) < f64::MAX).collect();
    crate::vector::linemerge::merge_layer(features, me, |f| Some(LineMerge::line_strings(min_px(f), tolerance)))
}
