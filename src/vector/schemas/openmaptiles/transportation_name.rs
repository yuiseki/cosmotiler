//! `transportation_name`: the names and refs of roads, aerial ways and ferries.

use super::transportation::{Route, highway_class, highway_subclass, min_zoom, routes, NETWORKS};
use super::util::{names, truthy, v};
use super::{Geom, L_TRANSPORTATION_NAME};
use crate::vector::props::{Props, TileProps, Val};
use crate::vector::linemerge::LineMerge;
use crate::vector::tiler::{TileFeature, TileGeom};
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

/// A name line of any size is kept, to be merged with those it meets before the short ones go
/// (Planetiler's `setMinPixelSize(0)`): without the shortest ways the ones around them end a
/// unit of the grid apart.
static ANY_SIZE: [(u8, f64); 1] = [(u8::MAX, 0.0)];

fn line(p: Props, min: u8) -> (Class, Draw) {
    (Class { layer: L_TRANSPORTATION_NAME, props: p, min, max: u8::MAX, min_px: Some(&ANY_SIZE) }, Draw::Line)
}

fn road(t: &[(&str, &str)], rels: &[Member<'_>], at: Option<[f64; 2]>, ne: &Index, out: &mut Made) {
    let Some(hw) = v(t, "highway").filter(|s| !s.is_empty()) else { return };
    if truthy(t, "area") {
        return;
    }
    let name = v(t, "name").filter(|s| !s.is_empty());
    let tag_ref = v(t, "ref").filter(|s| !s.is_empty());
    // Most roads have neither name, ref, nor route relations: skip routes() and tag copying.
    if name.is_none() && tag_ref.is_none() && rels.is_empty() {
        return;
    }
    let rs: Vec<Route<'_>> = routes(t, rels, at, ne);
    let with_network = rs.iter().find(|r| r.network_type.is_some());
    let r#ref = with_network.map(|r| r.r#ref).filter(|s| !s.is_empty()).or(tag_ref);
    if name.is_none() && r#ref.is_none() {
        return;
    }
    // Planetiler's class here ignores public_transport. Avoid allocating unless present.
    let filtered: Vec<(&str, &str)>;
    let t2: &[(&str, &str)] = if v(t, "public_transport").is_some() {
        filtered = t.iter().copied().filter(|(k, _)| *k != "public_transport").collect();
        &filtered
    } else {
        t
    };
    let Some(class) = highway_class(t2) else { return };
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
    let Some(min) = min_zoom(t2, class, &rs).map(|m| m.max(floor)) else { return };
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
    if let Some(s) = highway_subclass(class, t2) {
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
    out.push((Class { layer: L_TRANSPORTATION_NAME, props: p, min: 10, max: u8::MAX, min_px: None }, Draw::Point));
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

/// The length a name line must have at `zoom`, in metres, where OpenMapTiles gives one.
fn min_metres(zoom: u8) -> Option<f64> {
    match zoom {
        6 | 7 => Some(20_000.0),
        8 => Some(14_000.0),
        9 => Some(8_000.0),
        10 => Some(4_000.0),
        11 => Some(2_000.0),
        _ => None,
    }
}

/// Pixels of a 256-pixel tile to a metre at the equator, as Planetiler's meter thresholds.
fn px_per_m(zoom: u8) -> f64 {
    256.0 * (1u64 << zoom) as f64 / 40_075_016.685_578_49
}

pub(super) fn layer_id() -> u8 {
    L_TRANSPORTATION_NAME
}

/// The buffer the layer's features are cut with at `zoom`: where a name line has a length to
/// reach in metres (zooms 6 to 11), as wide as that length, so that a line is measured with what
/// follows it past the edge (Planetiler's `setBufferPixelOverrides(MIN_LENGTH)`); elsewhere
/// `usual`. [`tile`] trims what it kept back to `usual`.
pub(super) fn buffer_px(zoom: u8, usual: f64) -> f64 {
    min_metres(zoom).map_or(usual, |m| m * px_per_m(zoom))
}

/// `line` without the segments wholly outside the tile and `buffer` units (of the 4096 grid)
/// around it, in the pieces left; the first point past a segment inside stays, as in
/// Planetiler's `FeatureMerge.removeDetailOutsideTile`.
fn remove_detail_outside(line: &[[i32; 2]], buffer: i32, out: &mut Vec<Vec<[i32; 2]>>) {
    let (lo, hi) = (-buffer, 4096 + buffer);
    let inside = |a: [i32; 2], b: [i32; 2]| a[0].min(b[0]) <= hi && a[0].max(b[0]) >= lo && a[1].min(b[1]) <= hi && a[1].max(b[1]) >= lo;
    let Some(&last) = line.last() else { return };
    let mut current: Vec<[i32; 2]> = vec![];
    let mut was_in = false;
    for w in line.windows(2) {
        let now_in = inside(w[0], w[1]);
        if now_in || was_in {
            current.push(w[0]);
        } else if !current.is_empty() {
            if current.len() >= 2 {
                out.push(std::mem::take(&mut current));
            } else {
                current.clear();
            }
        }
        was_in = now_in;
    }
    if inside(last, last) || was_in {
        current.push(last);
    }
    if current.len() >= 2 {
        out.push(current);
    }
}

/// Name lines merged as Planetiler's OpenMapTiles profile merges them (`mergeLineStrings` with a
/// length limit): below zoom 14, lines shorter than a few kilometres go up to zoom 11, and at zooms
/// 12 and 13 those shorter than their label would be (6 pixels a character of the name, or of the
/// ref); unnamed ones go. Lines are merged and measured within their tile.
pub(super) fn tile(zoom: u8, features: Vec<TileFeature>, props: &TileProps<'_>, tolerance: f64) -> Vec<TileFeature> {
    let metres = min_metres(zoom);
    let px_per_m = px_per_m(zoom);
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
    let me = L_TRANSPORTATION_NAME;
    // Points (motorway junctions) are not lines: they stay.
    let features: Vec<TileFeature> = features.into_iter().filter(|f| f.layer != me || !matches!(f.geom, TileGeom::Lines(_)) || min_px(f) < f64::MAX).collect();
    let mut merged = crate::vector::linemerge::merge_layer(features, me, |f| Some(LineMerge::line_strings(min_px(f), tolerance)));
    if metres.is_some() {
        // Cut with the wider buffer of these zooms: back to the usual one, lines and points.
        let buffer = (super::BUFFER_PX[me as usize] * 16.0) as i32;
        let (lo, hi) = (-buffer, 4096 + buffer);
        merged.retain_mut(|f| {
            if f.layer != me {
                return true;
            }
            match &mut f.geom {
                TileGeom::Lines(ls) => {
                    let mut kept = Vec::with_capacity(ls.len());
                    for l in ls.iter() {
                        remove_detail_outside(l, buffer, &mut kept);
                    }
                    *ls = kept;
                    !ls.is_empty()
                }
                TileGeom::Point(p) => p[0] >= lo && p[0] <= hi && p[1] >= lo && p[1] <= hi,
                _ => true,
            }
        });
    }
    merged
}
