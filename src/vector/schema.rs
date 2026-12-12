//! Which OpenStreetMap objects go into which layer, with which properties, from which Norder.
//!
//! Modelled on what the published osm-world-base-mlt bundle holds (layers earth, landuse, water,
//! roads, places; properties kind, kind_detail, name, ref, layer, is_bridge, is_tunnel), surveyed
//! from its tiles. The Norder at which a kind appears is a first guess to be compared.

/// Layers, in the order they are written into a tile.
pub const LAYERS: [&str; 5] = ["earth", "landuse", "water", "roads", "places"];
pub const EARTH: u8 = 0;
pub const LANDUSE: u8 = 1;
pub const WATER: u8 = 2;
pub const ROADS: u8 = 3;
pub const PLACES: u8 = 4;

/// Properties of a feature.
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash)]
pub struct Props {
    pub kind: String,
    pub kind_detail: Option<String>,
    pub name: Option<String>,
    /// Norder from which the name is written.
    pub name_min: u8,
    pub r#ref: Option<String>,
    pub layer: Option<i32>,
    pub is_bridge: bool,
    pub is_tunnel: bool,
}

impl Props {
    /// The properties written at Norder k: name and ref only from `name_min`.
    pub fn at(&self, k: u8) -> Props {
        let mut p = self.clone();
        if k < self.name_min {
            p.name = None;
            p.r#ref = None;
        }
        p.name_min = 0;
        p
    }
}

/// What a feature is: its layer, properties and Norder range.
#[derive(Debug, Clone, PartialEq)]
pub struct Class {
    pub layer: u8,
    pub props: Props,
    pub min: u8,
    pub max: u8,
}

/// Tag lookup over a way's or node's tags.
pub trait Tags {
    fn get(&self, key: &str) -> Option<&str>;
}

impl Tags for [(&str, &str)] {
    fn get(&self, key: &str) -> Option<&str> {
        self.iter().find(|(k, _)| *k == key).map(|(_, v)| *v)
    }
}

fn base(t: &(impl Tags + ?Sized), kind: &str, detail: Option<&str>, name_min: u8) -> Props {
    Props {
        kind: kind.to_string(),
        kind_detail: detail.map(str::to_string),
        name: t.get("name").map(str::to_string),
        name_min,
        ..Default::default()
    }
}

/// A way that is a line (open, or closed but not an area).
pub fn line(t: &(impl Tags + ?Sized)) -> Option<Class> {
    if let Some(h) = t.get("highway") {
        let (kind, min) = match h {
            "motorway" | "trunk" => ("highway", 4),
            "motorway_link" | "trunk_link" => ("highway", 7),
            "primary" => ("major_road", 6),
            "secondary" => ("major_road", 7),
            "tertiary" => ("major_road", 8),
            "primary_link" | "secondary_link" | "tertiary_link" => ("major_road", 8),
            "residential" | "unclassified" | "road" | "living_street" => ("minor_road", 10),
            "service" => ("minor_road", 11),
            "pedestrian" | "footway" | "path" | "cycleway" | "steps" | "track" | "bridleway" => ("path", 11),
            _ => return None,
        };
        return Some(road(t, kind, h, min));
    }
    if let Some(r) = t.get("railway") {
        let min = match r {
            "rail" => 6,
            "light_rail" | "subway" | "narrow_gauge" | "monorail" | "tram" => 9,
            _ => return None,
        };
        return Some(road(t, "rail", r, min));
    }
    if let Some(w) = t.get("waterway") {
        let (kind, min) = match w {
            "river" => ("river", 7),
            "canal" => ("canal", 9),
            "stream" | "drain" | "ditch" => ("stream", 11),
            _ => return None,
        };
        return Some(Class { layer: WATER, props: base(t, kind, Some(w), 9), min, max: 12 });
    }
    None
}

fn road(t: &(impl Tags + ?Sized), kind: &str, detail: &str, min: u8) -> Class {
    let mut p = base(t, kind, Some(detail), 9);
    p.r#ref = t.get("ref").map(str::to_string);
    p.layer = t.get("layer").and_then(|v| v.trim().parse().ok()).filter(|v| *v != 0);
    p.is_bridge = t.get("bridge").is_some_and(|v| v != "no");
    p.is_tunnel = t.get("tunnel").is_some_and(|v| v != "no");
    Class { layer: ROADS, props: p, min, max: 12 }
}

/// A closed way or a multipolygon relation that is an area.
pub fn area(t: &(impl Tags + ?Sized)) -> Option<Class> {
    if t.get("natural") == Some("water") || t.get("waterway") == Some("riverbank") || t.get("landuse") == Some("reservoir") || t.get("landuse") == Some("basin") {
        let detail = t.get("water").or(t.get("landuse")).unwrap_or("lake");
        return Some(Class { layer: WATER, props: base(t, "water", Some(detail), 9), min: 4, max: 12 });
    }
    if t.get("natural") == Some("bay") {
        return Some(Class { layer: WATER, props: base(t, "water", Some("bay"), 9), min: 4, max: 12 });
    }
    let landuse = t.get("landuse").or_else(|| match t.get("natural") {
        Some(v @ ("wood" | "scrub" | "grassland" | "wetland" | "heath" | "sand" | "beach" | "glacier" | "bare_rock")) => Some(v),
        _ => None,
    });
    if let Some(l) = landuse {
        return Some(Class { layer: LANDUSE, props: base(t, l, None, 12), min: 6, max: 10 });
    }
    None
}

/// A node that is a place.
pub fn place(t: &(impl Tags + ?Sized)) -> Option<Class> {
    let p = t.get("place")?;
    let min = match p {
        "country" => 4,
        "state" => 5,
        "city" => 5,
        "town" => 7,
        "village" | "suburb" => 9,
        "hamlet" | "neighbourhood" | "quarter" | "locality" | "island" | "islet" => 10,
        _ => return None,
    };
    t.get("name")?;
    Some(Class { layer: PLACES, props: base(t, "locality", Some(p), 0), min, max: 12 })
}

/// Land, made from the coastlines (Norder 4 to 9, as in the published bundle).
pub fn earth() -> Class {
    Class { layer: EARTH, props: Props { kind: "earth".into(), name_min: 99, ..Default::default() }, min: 4, max: 9 }
}
