//! `roads` (`layers/Roads.java`): highways by kind with their zooms (earlier for motorways and US
//! routes), shields from road route relations ordered by country (`locales/`), and railways,
//! aerialways, piers, ferries and runways.

use super::country::Countries;
use super::names::set_names;
use std::collections::HashMap;

use super::{ANY_SIZE, TWO_PX, class, is, layer, merge_lines, v};
use crate::vector::linemerge::LineMerge;
use crate::vector::props::{Props, TileProps};
use crate::vector::tiler::{TileFeature, TileGeom};
use crate::vector::schema::{Draw, Made, Member, Shape};

/// The relations whose ways the layer reads: road routes.
pub fn reads(t: &[(&str, &str)]) -> bool {
    is(t, "type", &["route"]) && is(t, "route", &["road"])
}

/// A network as the country writes it (`normalizeNetwork`).
fn normalize(country: Option<&str>, network: &str) -> String {
    match country {
        Some("US") => {
            for suffix in [":Local", ":Express"] {
                if let Some(n) = network.strip_suffix(suffix) {
                    return n.to_string();
                }
            }
            network.to_string()
        }
        Some("NL") if network.starts_with("NL:S:") => "NL:S-road".to_string(),
        _ => network.to_string(),
    }
}

/// Where a network's shields come among others (`networkRank`).
fn rank(country: Option<&str>, network: &str) -> usize {
    let order: &[&str] = match country {
        Some("US") => &["US:I", "US:US", "US:"],
        Some("NL") => &["NL:A", "NL:N", "NL:S-road"],
        _ => &[],
    };
    order.iter().position(|p| network.starts_with(p)).unwrap_or(1000)
}

/// Shields (text, network): without spaces, once each, by rank then text, six at most.
pub fn shields(country: Option<&str>, routes: &[(Option<&str>, String)]) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = vec![];
    for (r, n) in routes {
        let Some(r) = r else { continue };
        let s = (r.chars().filter(|c| !c.is_whitespace()).collect::<String>(), n.clone());
        if !out.contains(&s) {
            out.push(s);
        }
    }
    out.sort_by(|a, b| rank(country, &a.1).cmp(&rank(country, &b.1)).then_with(|| a.0.cmp(&b.0)));
    out.truncate(6);
    out
}

const NETWORK_KEYS: [&str; 6] = ["network_1", "network_2", "network_3", "network_4", "network_5", "network_6"];
const SHIELD_KEYS: [&str; 6] = ["shield_text_1", "shield_text_2", "shield_text_3", "shield_text_4", "shield_text_5", "shield_text_6"];

fn bridge_tunnel(t: &[(&str, &str)], p: &mut Props) {
    if v(t, "bridge").is_some() && !is(t, "bridge", &["no"]) {
        p.set("is_bridge", true, 12);
    } else if v(t, "tunnel").is_some() && !is(t, "tunnel", &["no"]) {
        p.set("is_tunnel", true, 12);
    }
}

/// The roads whose links Protomaps simplifies at low zooms, with their links.
const LINKS: [(&str, &str); 4] = [("motorway", "motorway_link"), ("trunk", "trunk_link"), ("primary", "primary_link"), ("secondary", "secondary_link")];

/// Protomaps' `LinkSimplify` (BSD-3-Clause): below zoom 12, a link both of whose ends do not
/// touch its road (anywhere) or another link (at an end) is an off-ramp and goes. Then lines are
/// merged as Planetiler's `mergeLineStrings(items, 0.5, 0.1, 4)`.
pub fn tile(zoom: u8, features: Vec<TileFeature>, props: &mut TileProps<'_>) -> Vec<TileFeature> {
    let l = layer("roads");
    let mut fs = features;
    if zoom < 12 {
        for (main, link) in LINKS {
            let hw = |f: &TileFeature| -> Option<bool> {
                if f.layer != l || !matches!(f.geom, TileGeom::Lines(_)) {
                    return None;
                }
                match props.get(f.props).str("_highway") {
                    Some(h) if h == link => Some(true),
                    Some(h) if h == main => Some(false),
                    _ => None,
                }
            };
            if !fs.iter().any(|f| hw(f) == Some(true)) {
                continue;
            }
            let mut degrees: HashMap<[i32; 2], u32> = HashMap::new();
            for f in &fs {
                let (Some(is_link), TileGeom::Lines(ls)) = (hw(f), &f.geom) else { continue };
                for line in ls {
                    if is_link {
                        *degrees.entry(line[0]).or_default() += 1;
                        *degrees.entry(line[line.len() - 1]).or_default() += 1;
                    } else {
                        for c in line {
                            *degrees.entry(*c).or_default() += 1;
                        }
                    }
                }
            }
            let mut out = Vec::with_capacity(fs.len());
            for mut f in fs {
                if hw(&f) == Some(true)
                    && let TileGeom::Lines(ls) = f.geom
                {
                    let kept: Vec<_> = ls.into_iter().filter(|line| degrees[&line[0]] >= 2 && degrees[&line[line.len() - 1]] >= 2).collect();
                    if kept.is_empty() {
                        continue;
                    }
                    f.geom = TileGeom::Lines(kept);
                }
                out.push(f);
            }
            fs = out;
        }
    }
    merge_lines(fs, "roads", LineMerge::line_strings(0.5, 0.1))
}

fn highway(t: &[(&str, &str)], s: Shape, rels: &[Member<'_>], out: &mut Made) {
    let Some(hw) = v(t, "highway") else { return };
    if matches!(hw, "proposed" | "abandoned" | "razed" | "demolished" | "removed" | "construction" | "elevator") {
        return;
    }
    let is_major_us = matches!(hw, "motorway" | "motorway_link" | "trunk" | "trunk_link");
    let has_road_rels = !rels.is_empty() && rels.iter().any(|r| reads(r.tags));
    let needs_country = is_major_us
        || (has_road_rels
            && rels
                .iter()
                .filter(|r| reads(r.tags))
                .any(|r| v(r.tags, "network").is_some_and(|n| n.starts_with("US:") || n.starts_with("NL:"))));
    let country = if needs_country { s.at.and_then(|p| Countries::shipped().code(p)) } else { None };
    let mut networks = vec![];
    let mut routes = vec![];
    if has_road_rels {
        for r in rels.iter().filter(|r| reads(r.tags)) {
            if let Some(n) = v(r.tags, "network") {
                let n = normalize(country, n);
                routes.push((v(r.tags, "ref"), n.clone()));
                networks.push(n);
            }
        }
    }
    let shields = if routes.is_empty() { vec![] } else { shields(country, &routes) };
    // Kind and detail, the last rule that matches giving each.
    let mut kind = "other";
    let mut detail = hw;
    if let Some(sv) = v(t, "service") {
        detail = sv;
    }
    match hw {
        "motorway" | "motorway_link" => kind = "highway",
        "trunk" | "trunk_link" | "primary" | "primary_link" | "secondary" | "secondary_link" | "tertiary" | "tertiary_link" => kind = "major_road",
        "residential" | "unclassified" | "road" | "raceway" => kind = "minor_road",
        "service" => (kind, detail) = ("minor_road", "service"),
        "pedestrian" | "track" | "path" | "cycleway" | "bridleway" | "footway" | "steps" => kind = "path",
        "corridor" => (kind, detail) = ("path", "corridor"),
        _ => {}
    }
    if hw == "footway"
        && let Some(f) = v(t, "footway").filter(|f| matches!(*f, "sidewalk" | "crossing"))
    {
        detail = f;
    }
    // Zooms: of the line, its name and its shields.
    let (mut min, mut name_min, mut shield_min) = (14, 14, 12);
    match (kind, hw) {
        ("highway", "motorway_link") => (min, name_min, shield_min) = (3, 11, 12),
        ("highway", _) => (min, name_min, shield_min) = (3, 11, 7),
        (_, "trunk") => (min, name_min, shield_min) = (6, 12, 8),
        (_, "trunk_link") => (min, name_min, shield_min) = (6, 12, 12),
        (_, "primary") => (min, name_min, shield_min) = (7, 12, 10),
        (_, "primary_link") => (min, name_min, shield_min) = (7, 13, 11),
        (_, "secondary") => (min, name_min, shield_min) = (9, 12, 11),
        (_, "secondary_link") => (min, name_min, shield_min) = (9, 14, 13),
        (_, "tertiary") => (min, name_min, shield_min) = (9, 13, 12),
        (_, "tertiary_link") => (min, name_min, shield_min) = (9, 14, 13),
        ("minor_road", _) => min = if detail == "service" { 13 } else { 12 },
        ("path", _) => {
            min = match detail {
                "path" | "cycleway" | "bridleway" | "footway" | "steps" => 13,
                "sidewalk" | "crossing" | "corridor" => 14,
                _ => 12,
            }
        }
        _ => {}
    }
    if country == Some("US") {
        if matches!(hw, "motorway" | "motorway_link" | "trunk" | "trunk_link") {
            min = 7;
        }
        if networks.iter().any(|n| n == "US:US") {
            min = 6;
        }
        if networks.iter().any(|n| n == "US:I") {
            min = 3;
        }
    }
    if is(t, "access", &["private", "no"]) {
        min = min.max(15);
    }
    let mut p = Props::new().with("kind", kind).with("min_zoom", min + 1);
    if let Some(r) = v(t, "ref") {
        p.set("ref", r, shield_min);
    }
    if let Some(o) = v(t, "oneway") {
        p.set("oneway", o, 14);
    }
    if let Some(a) = v(t, "access") {
        p.set("access", a, 15);
    }
    p.set("sort_rank", 400i64, 0);
    for (i, (text, network)) in shields.iter().enumerate() {
        p.set(NETWORK_KEYS[i], network.as_str(), shield_min);
        p.set(SHIELD_KEYS[i], text.as_str(), shield_min);
    }
    if let Some((text, network)) = shields.first() {
        p.set("network", network.as_str(), shield_min);
        p.set("shield_text", text.as_str(), shield_min);
    }
    p.set("kind_detail", detail, 0);
    if kind == "other"
        && let Some(sv) = v(t, "service")
    {
        p.set("service", sv, 0);
    }
    if matches!(hw, "motorway_link" | "trunk_link" | "primary_link" | "secondary_link" | "tertiary_link") {
        p.set("is_link", true, 0);
    }
    // For tile(), as Protomaps' pm:highway, which it removes before merging.
    if LINKS.iter().any(|(main, link)| hw == *main || hw == *link) {
        p.set("_highway", hw, 0);
    }
    bridge_tunnel(t, &mut p);
    set_names(&mut p, t, name_min);
    out.push((class("roads", p, min.clamp(0, 15) as u8, 15, &ANY_SIZE), Draw::Line));
}

fn other(t: &[(&str, &str)], out: &mut Made) {
    if v(t, "building").is_some()
        || is(t, "railway", &["abandoned", "razed", "demolished", "removed", "construction", "platform", "platform_edge", "proposed"])
    {
        return;
    }
    let mut matched = false;
    let (mut kind, mut detail, mut min) = ("other", None, 11);
    if let Some(r) = v(t, "railway") {
        (matched, kind, detail, min) = (true, "rail", Some(r), 11);
        let svc = v(t, "service");
        // Two rules giving the same, merged into the place of the first (Planetiler's `of`).
        if r == "service" || svc.is_some_and(|s| matches!(s, "yard" | "siding" | "crossover")) {
            min = 13;
        }
        if r == "service" && svc.is_some() {
            min = 14;
        }
        if matches!(r, "funicular" | "light_rail" | "miniature" | "monorail" | "narrow_gauge" | "preserved" | "subway" | "tram") {
            min = 14;
        }
        if r == "disused" {
            min = 15;
        }
    }
    if is(t, "aerialway", &["cable_car"]) {
        (matched, kind, detail, min) = (true, "aerialway", Some("cable_car"), 11);
    }
    if is(t, "man_made", &["pier"]) {
        (matched, kind, detail, min) = (true, "path", Some("pier"), 13);
    }
    if is(t, "route", &["ferry"]) {
        (matched, kind, min) = (true, "ferry", 11);
    }
    if is(t, "aeroway", &["taxiway"]) {
        (matched, kind, detail, min) = (true, "aeroway", Some("taxiway"), 10);
    }
    if is(t, "aeroway", &["runway"]) {
        (matched, kind, detail, min) = (true, "aeroway", Some("runway"), 9);
    }
    if !matched {
        return;
    }
    let mut p = Props::new().with("kind", kind).with("min_zoom", min + 1);
    for k in ["network", "ref", "route", "service"] {
        if let Some(x) = v(t, k) {
            p.set(k, x, 0);
        }
    }
    p.set("sort_rank", 400i64, 0);
    if let Some(d) = detail {
        p.set("kind_detail", d, 0);
    }
    bridge_tunnel(t, &mut p);
    set_names(&mut p, t, 12);
    let min_px: &'static [(u8, f64)] = if detail == Some("pier") { &TWO_PX } else { &ANY_SIZE };
    out.push((class("roads", p, min as u8, 15, min_px), Draw::Line));
}

pub fn make(t: &[(&str, &str)], s: Shape, rels: &[Member<'_>], out: &mut Made) {
    if !s.line {
        return;
    }
    highway(t, s, rels, out);
    other(t, out);
}
