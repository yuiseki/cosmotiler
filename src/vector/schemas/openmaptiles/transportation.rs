//! `transportation`: roads, paths, railways, aerial ways, ferries, and pedestrian areas, bridges
//! and piers as polygons.
//!
//! Route relations (`route=road|hiking`) give a road its network and a path its rank. Not yet
//! here: the British and Irish networks Planetiler infers from `ref` inside those countries, the
//! promotion of short trunk segments to zoom 5, and the merging of lines below zoom 14.

use super::natural_earth::Index;
use super::util::{brunnel, v};
use super::{Geom, L_TRANSPORTATION};
use crate::vector::props::Props;
use crate::vector::schema::{Class, Draw, Made, Member, Shape};

/// A route relation as Planetiler reads it.
#[derive(Debug, Clone, PartialEq)]
pub struct Route<'a> {
    pub network_type: Option<u8>,
    pub network: Option<&'a str>,
    pub r#ref: &'a str,
    pub name: Option<&'a str>,
    pub colour: Option<&'a str>,
    pub rank: i64,
}

/// Network types in Planetiler's order.
pub const NETWORKS: [&str; 14] = [
    "us-interstate",
    "us-highway",
    "us-state",
    "ca-transcanada",
    "ca-provincial-arterial",
    "ca-provincial",
    "gb-motorway",
    "gb-trunk",
    "gb-primary",
    "ie-motorway",
    "ie-national",
    "ie-regional",
    "e-road",
    "a-road",
];
fn nt(name: &str) -> u8 {
    NETWORKS.iter().position(|n| *n == name).unwrap() as u8
}

/// Whether a relation is a route whose member ways are read with it.
pub fn reads(t: &[(&str, &str)]) -> bool {
    route(t).is_some()
}

pub fn route<'a>(t: &[(&'a str, &'a str)]) -> Option<Route<'a>> {
    if !matches!(v(t, "route"), Some("road" | "hiking")) {
        return None;
    }
    let network = v(t, "network");
    let r = v(t, "ref");
    let chars = |s: &str| s.encode_utf16().count();
    let network_type = match (network, r) {
        (Some("US:I"), _) => Some(nt("us-interstate")),
        (Some("US:US"), _) => Some(nt("us-highway")),
        (Some(n), _) if n.len() == 5 && n.starts_with("US:") => Some(nt("us-state")),
        (Some(n), _) if n.starts_with("CA:transcanada") => Some(nt("ca-transcanada")),
        (Some("CA:QC:A"), _) => Some(nt("ca-provincial-arterial")),
        (Some("CA:ON:primary"), r) => {
            if r.is_some_and(|r| r.len() == 3 && r.starts_with('4')) || r == Some("QEW") {
                Some(nt("ca-provincial-arterial"))
            } else {
                Some(nt("ca-provincial"))
            }
        }
        (Some("CA:MB:PTH"), Some("75")) => Some(nt("ca-provincial-arterial")),
        (Some("CA:AB:primary"), Some("2" | "3" | "4")) => Some(nt("ca-provincial-arterial")),
        (Some("CA:BC"), Some("3" | "5" | "99")) => Some(nt("ca-provincial-arterial")),
        (Some(n), _) if n.starts_with("CA:") && (chars(n) == 5 || (chars(n) >= 6 && n.chars().nth(5) == Some(':'))) => Some(nt("ca-provincial")),
        _ => None,
    };
    let rank = match network.unwrap_or("") {
        "iwn" | "nwn" | "rwn" => 1,
        "lwn" => 2,
        _ if v(t, "osmc:symbol").is_some() || v(t, "colour").is_some() => 2,
        _ => 3,
    };
    if network.is_none() && rank >= 3 {
        return None;
    }
    Some(Route {
        network_type,
        network,
        r#ref: r.unwrap_or(""),
        name: v(t, "name").filter(|s| !s.is_empty()),
        colour: v(t, "colour").filter(|s| !s.is_empty()).or(v(t, "ref:colour").filter(|s| !s.is_empty())),
        rank,
    })
}

/// The start of a British road number (`^[ABM][0-9ABM()]+`), or an Irish one (`^[MNRL][0-9]+`).
fn ref_prefix<'a>(r: &'a str, first: &[u8], rest: impl Fn(u8) -> bool) -> Option<&'a str> {
    let b = r.as_bytes();
    if b.len() < 2 || !first.contains(&b[0]) || !rest(b[1]) {
        return None;
    }
    let n = 1 + b[1..].iter().take_while(|c| rest(**c)).count();
    Some(&r[..n])
}

/// The distinct routes a way belongs to, in Planetiler's order (network type, network, length
/// and text of `ref`); in Great Britain and Ireland also the network its `ref` names (by where
/// the way starts, in Natural Earth's country).
pub fn routes<'a>(t: &[(&'a str, &'a str)], rels: &[Member<'a>], at: Option<[f64; 2]>, ne: &Index) -> Vec<Route<'a>> {
    let mut out: Vec<Route<'a>> = vec![];
    for r in rels.iter().filter_map(|m| route(m.tags)) {
        if !out.contains(&r) {
            out.push(r);
        }
    }
    if let (Some(r), Some(at)) = (v(t, "ref"), at) {
        let hw = v(t, "highway");
        let mut add =
            |r: &'a str, ty: Option<&str>, network: Option<&'static str>| out.push(Route { network_type: ty.map(nt), network, r#ref: r, name: None, colour: None, rank: -1 });
        if let Some(m) = ref_prefix(r, b"ABM", |c| c.is_ascii_digit() || matches!(c, b'A' | b'B' | b'M' | b'(' | b')'))
            && Index::in_region(&ne.gb, at)
        {
            match hw {
                Some("motorway") => add(m, Some("gb-motorway"), Some("omt-gb-motorway")),
                Some("trunk") => add(m, Some("gb-trunk"), Some("omt-gb-trunk")),
                Some("primary" | "secondary") => add(m, Some("gb-primary"), Some("omt-gb-primary")),
                _ => add(m, None, None),
            }
        }
        if let Some(m) = ref_prefix(r, b"MNRL", |c| c.is_ascii_digit())
            && Index::in_region(&ne.ie, at)
        {
            match hw {
                Some("motorway") => add(m, Some("ie-motorway"), Some("omt-ie-motorway")),
                Some("trunk" | "primary") => add(m, Some("ie-national"), Some("omt-ie-national")),
                _ => add(m, Some("ie-regional"), Some("omt-ie-regional")),
            }
        }
    }
    out.sort_by(|a, b| {
        let k = |r: &Route<'a>| -> (i32, &'a str, usize, &'a str) {
            (r.network_type.map_or(u8::MAX as i32 + 1, |n| n as i32), r.network.unwrap_or(""), r.r#ref.encode_utf16().count(), r.r#ref)
        };
        k(a).cmp(&k(b))
    });
    out
}

/// The class of a road, path or construction, from OpenMapTiles' mapping.
pub fn highway_class(t: &[(&str, &str)]) -> Option<&'static str> {
    let hw = v(t, "highway");
    let pt = v(t, "public_transport");
    if hw.is_some_and(|s| !s.is_empty()) || pt.is_some_and(|s| !s.is_empty()) {
        let base = |h: Option<&str>| -> Option<&'static str> {
            Some(match h? {
                "motorway" | "motorway_link" => "motorway",
                "trunk" | "trunk_link" => "trunk",
                "primary" | "primary_link" => "primary",
                "secondary" | "secondary_link" => "secondary",
                "tertiary" | "tertiary_link" => "tertiary",
                "unclassified" | "residential" | "living_street" | "road" => "minor",
                "pedestrian" | "path" | "footway" | "cycleway" | "steps" | "bridleway" | "corridor" => "path",
                "service" => "service",
                "track" => "track",
                "raceway" => "raceway",
                "busway" => "busway",
                "bus_guideway" => "bus_guideway",
                "shipway" => "ferry",
                _ => return None,
            })
        };
        if let Some(c) = base(hw) {
            return Some(c);
        }
        if pt == Some("platform") {
            return Some("path");
        }
        if hw == Some("construction") {
            let c = v(t, "construction");
            return Some(match c.unwrap_or("") {
                "motorway" | "motorway_link" => "motorway_construction",
                "trunk" | "trunk_link" => "trunk_construction",
                "primary" | "primary_link" => "primary_construction",
                "secondary" | "secondary_link" => "secondary_construction",
                "tertiary" | "tertiary_link" => "tertiary_construction",
                "" | "unclassified" | "residential" | "living_street" | "road" => "minor_construction",
                "pedestrian" | "path" | "footway" | "cycleway" | "steps" | "bridleway" | "corridor" => "path_construction",
                _ if pt == Some("platform") => "path_construction",
                "service" => "service_construction",
                "track" => "track_construction",
                "raceway" => "raceway_construction",
                _ => return None,
            });
        }
        None
    } else {
        match v(t, "man_made") {
            Some("bridge") => Some("bridge"),
            Some("pier") => Some("pier"),
            _ => None,
        }
    }
}

pub fn highway_subclass<'a>(class: &str, t: &[(&'a str, &'a str)]) -> Option<&'a str> {
    if class == "path" { v(t, "public_transport").filter(|s| !s.is_empty()).or(v(t, "highway")) } else { None }
}

fn service(s: Option<&str>) -> Option<&'static str> {
    ["spur", "yard", "siding", "crossover", "driveway", "alley", "parking_aisle"].into_iter().find(|x| Some(*x) == s)
}

fn surface(s: Option<&str>) -> Option<&'static str> {
    const UNPAVED: [&str; 20] = [
        "unpaved",
        "compacted",
        "dirt",
        "earth",
        "fine_gravel",
        "grass",
        "grass_paver",
        "gravel",
        "gravel_turf",
        "ground",
        "ice",
        "mud",
        "pebblestone",
        "salt",
        "sand",
        "snow",
        "woodchips",
        "rock",
        "clay",
        "laterite",
    ];
    const PAVED: [&str; 12] =
        ["paved", "asphalt", "cobblestone", "concrete", "concrete:lanes", "concrete:plates", "metal", "paving_stones", "sett", "unhewn_cobblestone", "wood", "grade1"];
    let s = s?;
    if PAVED.contains(&s) {
        Some("paved")
    } else if UNPAVED.contains(&s) {
        Some("unpaved")
    } else {
        None
    }
}

/// imposm3's direction: 1 for yes/true/1, -1 for -1, otherwise 0.
fn direction(s: Option<&str>) -> i64 {
    match s {
        Some("yes" | "true" | "1") => 1,
        Some("-1") => -1,
        _ => 0,
    }
}

fn long(t: &[(&str, &str)], k: &str) -> i64 {
    v(t, k).and_then(|x| x.trim().parse::<i64>().ok()).unwrap_or(0)
}

fn min_zoom_for_class(class: &str) -> Option<u8> {
    Some(match class {
        "path" | "track" => 14,
        "service" | "minor" => 13,
        "raceway" => 12,
        "tertiary" | "busway" | "bus_guideway" => 11,
        "secondary" => 9,
        "primary" => 7,
        "trunk" => 6,
        "motorway" => 4,
        _ => return None,
    })
}

/// The zoom an attribute is written from when it is only for features at least `px` pixels large
/// (Planetiler's `setAttrWithMinSize`): from `from` if the feature is large enough there, and at
/// `always` whatever its size.
fn zoom_for_size(size_world: f64, px: f64, from: u8, always: u8) -> u8 {
    let zoom = (px / (size_world * 256.0)).log2().ceil();
    zoom.clamp(f64::from(from), f64::from(always)) as u8
}

/// Trunk roads shorter than this are motorways at zoom 5, to join the motorways around them. The
/// profile means 500 m, but compares pixels of zoom 0 with a length where the world is 1: it comes
/// to 128 km, so to nearly every way, and zoom 5 has the trunk roads.
const TRUNK_AS_MOTORWAY_WORLD: f64 = 500.0 / (40_075_016.685_578_49 / 256.0);

/// Every line, however short: they are merged first, and the short ones left out then.
static ANY_SIZE: [(u8, f64); 1] = [(u8::MAX, 0.0)];

const Z5_TRUNK_NETWORKS: [u8; 10] = [0, 1, 3, 4, 6, 7, 9, 10, 12, 13];
const Z5_MOTORWAY_NETWORKS: [u8; 2] = [1, 7];

fn line(p: Props, min: u8) -> (Class, Draw) {
    (Class { layer: L_TRANSPORTATION, props: p, min, max: u8::MAX, min_px: Some(&ANY_SIZE) }, Draw::Line)
}

fn link(h: Option<&str>) -> bool {
    h.is_some_and(|h| h.ends_with("_link"))
}

/// The zoom a road of this class starts at, with the routes it belongs to.
pub fn min_zoom(t: &[(&str, &str)], class: &str, routes: &[Route<'_>]) -> Option<u8> {
    let hw = v(t, "highway");
    let route_rank = routes.iter().map(|r| r.rank).fold(3, i64::min);
    let networks = || routes.iter().filter_map(|r| r.network_type);
    let with_network_for_z4 = || networks().filter(|n| !Z5_MOTORWAY_NETWORKS.contains(n)).any(|n| Z5_TRUNK_NETWORKS.contains(&n));
    let base = class.strip_suffix("_construction").unwrap_or(class);
    let mut min = if v(t, "man_made") == Some("pier") {
        Some(13)
    } else if matches!(hw, Some("residential" | "unclassified")) {
        Some(12)
    } else {
        match base {
            "service" => Some(if matches!(service(v(t, "service")), Some("parking_aisle" | "driveway")) { 14 } else { 13 }),
            "track" | "path" => Some(if route_rank == 1 {
                12
            } else if v(t, "name").is_some_and(|s| !s.is_empty()) || route_rank <= 2 || v(t, "sac_scale").is_some_and(|s| !s.is_empty()) {
                13
            } else {
                14
            }),
            "trunk" => {
                let z5 = hw == Some("trunk") && networks().any(|n| Z5_TRUNK_NETWORKS.contains(&n));
                if z5 && with_network_for_z4() {
                    min_zoom_for_class("motorway")
                } else if z5 {
                    Some(5)
                } else {
                    min_zoom_for_class("trunk")
                }
            }
            "motorway" => {
                if networks().next().is_none() || with_network_for_z4() {
                    min_zoom_for_class("motorway")
                } else {
                    Some(5)
                }
            }
            other => min_zoom_for_class(other),
        }
    };
    if link(hw) || link(v(t, "construction")) {
        min = min.map(|m| m.max(9));
    }
    min
}

#[inline]
fn is_truthy_opt(v: Option<&str>) -> bool {
    !matches!(v, None | Some("" | "0" | "false" | "no"))
}

#[derive(Default)]
struct LineTags<'a> {
    highway: Option<&'a str>,
    public_transport: Option<&'a str>,
    man_made: Option<&'a str>,
    construction: Option<&'a str>,
    area: Option<&'a str>,
    r#ref: Option<&'a str>,
    name: Option<&'a str>,
    sac_scale: Option<&'a str>,
    service: Option<&'a str>,
    ramp: Option<&'a str>,
    expressway: Option<&'a str>,
    bridge: Option<&'a str>,
    tunnel: Option<&'a str>,
    ford: Option<&'a str>,
    layer: Option<&'a str>,
    bicycle: Option<&'a str>,
    foot: Option<&'a str>,
    horse: Option<&'a str>,
    mtb_scale: Option<&'a str>,
    informal: Option<&'a str>,
    operator: Option<&'a str>,
    access: Option<&'a str>,
    toll: Option<&'a str>,
    oneway: Option<&'a str>,
    surface: Option<&'a str>,
    tracktype: Option<&'a str>,
    level: Option<&'a str>,
    indoor: Option<&'a str>,
    railway: Option<&'a str>,
    usage: Option<&'a str>,
    aerialway: Option<&'a str>,
    route: Option<&'a str>,
}

impl<'a> LineTags<'a> {
    fn scan(t: &[(&'a str, &'a str)]) -> Self {
        let mut s = Self::default();
        // Record the first occurrence of each key (even if empty, matching `v()`).
        let mut seen: u32 = 0;
        macro_rules! set_once {
            ($bit:expr, $field:ident, $val:expr) => {
                if (seen & (1u32 << $bit)) == 0 {
                    seen |= 1u32 << $bit;
                    if !$val.is_empty() {
                        s.$field = Some($val);
                    }
                }
            };
        }
        for &(k, val) in t {
            match k {
                "highway" => set_once!(0, highway, val),
                "public_transport" => set_once!(1, public_transport, val),
                "man_made" => set_once!(2, man_made, val),
                "construction" => set_once!(3, construction, val),
                "area" => set_once!(4, area, val),
                "ref" => set_once!(5, r#ref, val),
                "name" => set_once!(6, name, val),
                "sac_scale" => set_once!(7, sac_scale, val),
                "service" => set_once!(8, service, val),
                "ramp" => set_once!(9, ramp, val),
                "expressway" => set_once!(10, expressway, val),
                "bridge" => set_once!(11, bridge, val),
                "tunnel" => set_once!(12, tunnel, val),
                "ford" => set_once!(13, ford, val),
                "layer" => set_once!(14, layer, val),
                "bicycle" => set_once!(15, bicycle, val),
                "foot" => set_once!(16, foot, val),
                "horse" => set_once!(17, horse, val),
                "mtb_scale" => set_once!(18, mtb_scale, val),
                "informal" => set_once!(19, informal, val),
                "operator" => set_once!(20, operator, val),
                "access" => set_once!(21, access, val),
                "toll" => set_once!(22, toll, val),
                "oneway" => set_once!(23, oneway, val),
                "surface" => set_once!(24, surface, val),
                "tracktype" => set_once!(25, tracktype, val),
                "level" => set_once!(26, level, val),
                "indoor" => set_once!(27, indoor, val),
                "railway" => set_once!(28, railway, val),
                "usage" => set_once!(29, usage, val),
                "aerialway" => set_once!(30, aerialway, val),
                "route" => set_once!(31, route, val),
                _ => {}
            }
        }
        s
    }

    fn highway_class(&self) -> Option<&'static str> {
        let hw = self.highway;
        let pt = self.public_transport;
        if hw.is_some() || pt.is_some() {
            let base = |h: Option<&str>| -> Option<&'static str> {
                Some(match h? {
                    "motorway" | "motorway_link" => "motorway",
                    "trunk" | "trunk_link" => "trunk",
                    "primary" | "primary_link" => "primary",
                    "secondary" | "secondary_link" => "secondary",
                    "tertiary" | "tertiary_link" => "tertiary",
                    "unclassified" | "residential" | "living_street" | "road" => "minor",
                    "pedestrian" | "path" | "footway" | "cycleway" | "steps" | "bridleway" | "corridor" => "path",
                    "service" => "service",
                    "track" => "track",
                    "raceway" => "raceway",
                    "busway" => "busway",
                    "bus_guideway" => "bus_guideway",
                    "shipway" => "ferry",
                    _ => return None,
                })
            };
            if let Some(c) = base(hw) {
                return Some(c);
            }
            if pt == Some("platform") {
                return Some("path");
            }
            if hw == Some("construction") {
                return Some(match self.construction.unwrap_or("") {
                    "motorway" | "motorway_link" => "motorway_construction",
                    "trunk" | "trunk_link" => "trunk_construction",
                    "primary" | "primary_link" => "primary_construction",
                    "secondary" | "secondary_link" => "secondary_construction",
                    "tertiary" | "tertiary_link" => "tertiary_construction",
                    "" | "unclassified" | "residential" | "living_street" | "road" => "minor_construction",
                    "pedestrian" | "path" | "footway" | "cycleway" | "steps" | "bridleway" | "corridor" => "path_construction",
                    _ if pt == Some("platform") => "path_construction",
                    "service" => "service_construction",
                    "track" => "track_construction",
                    "raceway" => "raceway_construction",
                    _ => return None,
                });
            }
            None
        } else {
            match self.man_made {
                Some("bridge") => Some("bridge"),
                Some("pier") => Some("pier"),
                _ => None,
            }
        }
    }

    fn min_zoom(&self, class: &str, routes: &[Route<'_>]) -> Option<u8> {
        let hw = self.highway;
        let route_rank = routes.iter().map(|r| r.rank).fold(3, i64::min);
        let networks = || routes.iter().filter_map(|r| r.network_type);
        let with_network_for_z4 = || networks().filter(|n| !Z5_MOTORWAY_NETWORKS.contains(n)).any(|n| Z5_TRUNK_NETWORKS.contains(&n));
        let base = class.strip_suffix("_construction").unwrap_or(class);
        let mut min = if self.man_made == Some("pier") {
            Some(13)
        } else if matches!(hw, Some("residential" | "unclassified")) {
            Some(12)
        } else {
            match base {
                "service" => Some(if matches!(service(self.service), Some("parking_aisle" | "driveway")) { 14 } else { 13 }),
                "track" | "path" => Some(if route_rank == 1 {
                    12
                } else if self.name.is_some() || route_rank <= 2 || self.sac_scale.is_some() {
                    13
                } else {
                    14
                }),
                "trunk" => {
                    let z5 = hw == Some("trunk") && networks().any(|n| Z5_TRUNK_NETWORKS.contains(&n));
                    if z5 && with_network_for_z4() {
                        min_zoom_for_class("motorway")
                    } else if z5 {
                        Some(5)
                    } else {
                        min_zoom_for_class("trunk")
                    }
                }
                "motorway" => {
                    if networks().next().is_none() || with_network_for_z4() {
                        min_zoom_for_class("motorway")
                    } else {
                        Some(5)
                    }
                }
                other => min_zoom_for_class(other),
            }
        };
        if link(hw) || link(self.construction) {
            min = min.map(|m| m.max(9));
        }
        min
    }
}

fn highway_line(s: &LineTags<'_>, routes: &[Route<'_>], shape: Shape, out: &mut Made) {
    if is_truthy_opt(s.area) {
        return;
    }
    let Some(class) = s.highway_class() else { return };
    let hw = s.highway;
    let Some(min) = s.min_zoom(class, routes) else { return };
    // Planetiler's size of a feature: a closed way's is that of its area.
    let size = if shape.polygon { shape.area_world.sqrt() } else { shape.length_world };
    let ramp_tag = is_truthy_opt(s.ramp);
    let expressway = is_truthy_opt(s.expressway) && hw != Some("motorway") && !(ramp_tag || link(hw));
    let mut p = Props::new().with("class", class);
    if class == "path"
        && let Some(sub) = s.public_transport.or(s.highway)
    {
        p.set("subclass", sub, 0);
    }
    if let Some(n) = routes.first().and_then(|r| r.network_type) {
        p.set("network", NETWORKS[n as usize], 0);
    }
    if let Some(b) = brunnel(is_truthy_opt(s.bridge), is_truthy_opt(s.tunnel), is_truthy_opt(s.ford)) {
        p.set("brunnel", b, zoom_for_size(size, 4.0, 4, 12));
    }
    if expressway {
        p.set("expressway", 1i64, 8);
    }
    let l = s.layer.and_then(|x| x.trim().parse::<i64>().ok()).unwrap_or(0);
    if l != 0 {
        p.set("layer", l, zoom_for_size(size, 4.0, 9, 12));
    }
    for (k, val) in [("bicycle", s.bicycle), ("foot", s.foot), ("horse", s.horse), ("mtb_scale", s.mtb_scale)] {
        if let Some(x) = val {
            p.set(k, x, 9);
        }
    }
    if matches!(hw, Some("path" | "footway" | "cycleway" | "bridleway")) {
        let official = match s.informal {
            Some("yes") => Some(0i64),
            Some("no") => Some(1),
            _ if s.operator.is_some() => Some(1),
            _ => None,
        };
        if let Some(o) = official {
            p.set("official", o, 9);
        }
    }
    if matches!(s.access, Some("private" | "no")) {
        p.set("access", "no", 9);
    }
    if is_truthy_opt(s.toll) {
        p.set("toll", 1i64, 9);
    }
    // ramp: from zoom 9 for links, from 12 also for ramp=yes (always, for roads from zoom 12).
    if min >= 12 {
        if link(hw) || ramp_tag {
            p.set("ramp", 1i64, 0);
        }
    } else if link(hw) {
        p.set("ramp", 1i64, 9);
    } else if ramp_tag {
        p.set("ramp", 1i64, 12);
    }
    if let Some(sv) = service(s.service) {
        p.set("service", sv, 12);
    }
    let oneway = direction(s.oneway);
    if oneway != 0 {
        p.set("oneway", oneway, 12);
    }
    if let Some(sf) = surface(s.surface.or(s.tracktype)) {
        p.set("surface", sf, 12);
    }
    if matches!(hw, Some("footway" | "steps")) {
        if let Some(lv) = s.level.and_then(|x| x.trim().parse::<i64>().ok()) {
            p.set("level", lv, 0);
        }
        if is_truthy_opt(s.indoor) {
            p.set("indoor", 1i64, 0);
        }
    }
    let trunk = class.strip_suffix("_construction").unwrap_or(class) == "trunk";
    if trunk && (5..=6).contains(&min) && shape.length_world < TRUNK_AS_MOTORWAY_WORLD {
        let as_motorway = p.clone().with("class", if class == "trunk" { "motorway" } else { "motorway_construction" });
        let (class, draw) = line(as_motorway, 5);
        out.push((Class { max: 5, ..class }, draw));
        out.push(line(p, 6));
    } else {
        out.push(line(p, min));
    }
}

fn railway_line(s: &LineTags<'_>, out: &mut Made) {
    let rw = s.railway;
    let class = match rw {
        Some("rail" | "narrow_gauge" | "preserved" | "funicular") => "rail",
        Some("subway" | "light_rail" | "monorail" | "tram") => "transit",
        _ => return,
    };
    let svc = s.service;
    let min = if svc.is_some() {
        14
    } else if rw == Some("rail") {
        if s.usage == Some("main") { 8 } else { 10 }
    } else if rw == Some("narrow_gauge") {
        10
    } else if rw == Some("light_rail") {
        11
    } else {
        14
    };
    let mut p = Props::new().with("class", class).with("subclass", rw.unwrap());
    if let Some(sv) = service(svc) {
        p.set("service", sv, 0);
    }
    if is_truthy_opt(s.ramp) {
        p.set("ramp", 1i64, 0);
    }
    if let Some(b) = brunnel(is_truthy_opt(s.bridge), is_truthy_opt(s.tunnel), is_truthy_opt(s.ford)) {
        p.set("brunnel", b, 10);
    }
    let l = s.layer.and_then(|x| x.trim().parse::<i64>().ok()).unwrap_or(0);
    if l != 0 {
        p.set("layer", l, 9);
    }
    out.push(line(p, min));
}

/// Whether how long a road is decides from which zoom it, or some of its attributes, are written.
pub(super) fn depends_on_size(c: &Class) -> bool {
    c.min < 12 && (c.props.get("brunnel").is_some() || c.props.get("layer").is_some() || c.props.str("class").is_some_and(|c| c.starts_with("trunk")))
}

/// Attributes common to aerial ways and ferries.
fn other_line(s: &LineTags<'_>, mut p: Props, min: u8, oneway: bool) -> (Class, Draw) {
    if let Some(sv) = service(s.service) {
        p.set("service", sv, 0);
    }
    if oneway {
        let o = direction(s.oneway);
        if o != 0 {
            p.set("oneway", o, 0);
        }
    }
    if is_truthy_opt(s.ramp) {
        p.set("ramp", 1i64, 0);
    }
    if let Some(b) = brunnel(is_truthy_opt(s.bridge), is_truthy_opt(s.tunnel), is_truthy_opt(s.ford)) {
        p.set("brunnel", b, 0);
    }
    let l = s.layer.and_then(|x| x.trim().parse::<i64>().ok()).unwrap_or(0);
    if l != 0 {
        p.set("layer", l, 0);
    }
    line(p, min)
}

pub(super) fn make(t: &[(&str, &str)], g: Geom, shape: Shape, rels: &[Member<'_>], ne: &Index, out: &mut Made) {
    match g {
        Geom::Line => {
            let s = LineTags::scan(t);
            let highway = matches!(
                s.highway,
                Some(
                    "motorway"
                        | "motorway_link"
                        | "trunk"
                        | "trunk_link"
                        | "primary"
                        | "primary_link"
                        | "secondary"
                        | "secondary_link"
                        | "tertiary"
                        | "tertiary_link"
                        | "unclassified"
                        | "residential"
                        | "living_street"
                        | "road"
                        | "pedestrian"
                        | "path"
                        | "footway"
                        | "cycleway"
                        | "steps"
                        | "bridleway"
                        | "corridor"
                        | "service"
                        | "track"
                        | "raceway"
                        | "busway"
                        | "bus_guideway"
                        | "construction"
                )
            ) || s.public_transport == Some("platform")
                || s.man_made == Some("pier")
                || matches!(s.service, Some("driveway" | "parking_aisle"));
            // A closed pier is drawn as a polygon.
            let pier_polygon = s.man_made == Some("pier") && shape.polygon;
            if highway && !pier_polygon {
                if rels.is_empty() && s.r#ref.is_none() {
                    highway_line(&s, &[], shape, out);
                } else {
                    highway_line(&s, &routes(t, rels, shape.at, ne), shape, out);
                }
            }
            if s.railway.is_some() {
                railway_line(&s, out);
            }
            if let Some(aw) = s.aerialway
                && matches!(aw, "chair_lift" | "drag_lift" | "platter" | "t-bar" | "gondola" | "cable_car" | "j-bar" | "mixed_lift")
            {
                let p = Props::new().with("class", "aerialway").with("subclass", aw);
                out.push(other_line(&s, p, 12, true));
            }
            if s.route == Some("ferry") {
                out.push(other_line(&s, Props::new().with("class", "ferry"), 4, false));
            }
        }
        Geom::Polygon => {
            let hw = v(t, "highway");
            let man_made = v(t, "man_made");
            let mapped = matches!(hw, Some("path" | "cycleway" | "bridleway" | "footway" | "corridor" | "pedestrian" | "steps"))
                || v(t, "public_transport") == Some("platform")
                || matches!(man_made, Some("bridge" | "pier"));
            if !mapped {
                return;
            }
            let l = long(t, "layer");
            if !(matches!(man_made, Some("bridge" | "pier")) || (!shape.line && l >= 0)) {
                return;
            }
            // Planetiler's class here ignores `construction`.
            let t2: Vec<(&str, &str)> = t.iter().copied().filter(|(k, _)| *k != "construction").collect();
            let Some(class) = highway_class(&t2) else { return };
            let mut p = Props::new().with("class", class);
            if let Some(s) = highway_subclass(class, t) {
                p.set("subclass", s, 0);
            }
            if man_made == Some("bridge") {
                p.set("brunnel", "bridge", 0);
            }
            if l != 0 {
                p.set("layer", l, 0);
            }
            out.push((Class { layer: L_TRANSPORTATION, props: p, min: 13, max: u8::MAX, min_px: None }, Draw::Polygon));
        }
        Geom::Point => {}
    }
}
