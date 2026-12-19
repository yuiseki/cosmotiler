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

pub use crate::vector::props::{Attr, Props, PropsInterner, PropsLookup, PropsTable, Val};

/// The schema a run writes: which layers there are, and what goes into them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Schema {
    /// Shortbread (<https://shortbread-tiles.org/>): 26 layers, see [`crate::vector::shortbread`].
    #[default]
    Shortbread,
    /// The five layers of this module ([`LAYERS`]).
    EqualTiles,
}

impl Schema {
    pub fn from_name(name: &str) -> Option<Schema> {
        match name {
            "shortbread" => Some(Schema::Shortbread),
            "equaltiles" => Some(Schema::EqualTiles),
            _ => None,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Schema::Shortbread => "shortbread",
            Schema::EqualTiles => "equaltiles",
        }
    }

    /// The layers, in the order they are written into a tile; a feature's layer is its index here.
    pub fn layers(self) -> &'static [&'static str] {
        match self {
            Schema::Shortbread => &crate::vector::shortbread::LAYERS,
            Schema::EqualTiles => &LAYERS,
        }
    }
}

/// What a feature is: its layer, properties and Norder range (`max` [`u8::MAX`]: to the run's
/// highest).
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
    let mut p = Props::new().with("kind", kind);
    if let Some(d) = detail {
        p.set("kind_detail", d, 0);
    }
    if let Some(n) = t.get("name") {
        p.set("name", n, name_min);
    }
    p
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
        return Some(Class { layer: WATER, props: base(t, kind, Some(w), 9), min, max: u8::MAX });
    }
    None
}

fn road(t: &(impl Tags + ?Sized), kind: &str, detail: &str, min: u8) -> Class {
    let mut p = base(t, kind, Some(detail), 9);
    if let Some(r) = t.get("ref") {
        p.set("ref", r, 9);
    }
    if let Some(l) = t.get("layer").and_then(|v| v.trim().parse::<i64>().ok()).filter(|v| *v != 0) {
        p.set("layer", l, 0);
    }
    if t.get("bridge").is_some_and(|v| v != "no") {
        p.set("is_bridge", true, 0);
    }
    if t.get("tunnel").is_some_and(|v| v != "no") {
        p.set("is_tunnel", true, 0);
    }
    Class { layer: ROADS, props: p, min, max: u8::MAX }
}

/// A closed way or a multipolygon relation that is an area.
pub fn area(t: &(impl Tags + ?Sized)) -> Option<Class> {
    if t.get("natural") == Some("water") || t.get("waterway") == Some("riverbank") || t.get("landuse") == Some("reservoir") || t.get("landuse") == Some("basin") {
        let detail = t.get("water").or(t.get("landuse")).unwrap_or("lake");
        return Some(Class { layer: WATER, props: base(t, "water", Some(detail), 9), min: 4, max: u8::MAX });
    }
    if t.get("natural") == Some("bay") {
        return Some(Class { layer: WATER, props: base(t, "water", Some("bay"), 9), min: 4, max: u8::MAX });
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
    Some(Class { layer: PLACES, props: base(t, "locality", Some(p), 0), min, max: u8::MAX })
}

/// Land, made from the coastlines (Norder 4 to 9, as in the published bundle).
pub fn earth() -> Class {
    Class { layer: EARTH, props: Props::new().with("kind", "earth"), min: 4, max: 9 }
}
