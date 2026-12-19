//! `transportation_name`: the names and refs of roads, aerial ways and ferries.
//!
//! Not yet here: motorway junctions (which need the class of the roads through a node), and the
//! joining of lines across tiles before short ones are dropped.

use super::transportation::{Route, highway_class, highway_subclass, min_zoom, routes, NETWORKS};
use super::util::{names, truthy, v};
use super::{Geom, layer};
use crate::vector::props::{Props, TileProps, Val};
use crate::vector::tiler::{EXTENT, TileFeature, TileGeom};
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

/// Below zoom 14, Planetiler drops name lines shorter than the label would be (6 pixels a
/// character of the name, or of the ref) from zoom 12, and shorter than a few kilometres below.
/// Here a line is measured within its tile, as cosmotiler joins lines tile by tile.
pub(super) fn tile(zoom: u8, features: Vec<TileFeature>, props: &TileProps<'_>) -> Vec<TileFeature> {
    if zoom >= 14 {
        return features;
    }
    let me = layer("transportation_name");
    let metres = match zoom {
        6 | 7 => Some(20_000.0),
        8 => Some(14_000.0),
        9 => Some(8_000.0),
        10 => Some(4_000.0),
        11 => Some(2_000.0),
        _ => None,
    };
    let px_per_m = 256.0 * (1u64 << zoom) as f64 / 40_075_016.685_578_49;
    let mut out = Vec::with_capacity(features.len());
    for mut f in features {
        if f.layer != me {
            out.push(f);
            continue;
        }
        let TileGeom::Lines(ls) = &mut f.geom else {
            out.push(f);
            continue;
        };
        let p = props.get(f.props);
        let text = |k| match p.get(k) {
            Some(Val::Str(s)) => Some(s.encode_utf16().count() as f64),
            _ => None,
        };
        let min_px = match metres {
            Some(m) => m * px_per_m,
            None => match text("name").or(text("ref")) {
                Some(n) => n * 6.0,
                None => f64::MAX,
            },
        };
        let len_px = |l: &Vec<[i32; 2]>| l.windows(2).map(|w| (((w[1][0] - w[0][0]) as f64).powi(2) + ((w[1][1] - w[0][1]) as f64).powi(2)).sqrt()).sum::<f64>() * 256.0 / EXTENT;
        ls.retain(|l| len_px(l) >= min_px);
        if !ls.is_empty() {
            out.push(f);
        }
    }
    out
}
