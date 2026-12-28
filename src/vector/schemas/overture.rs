//! Overture Maps as it is: a layer for each of its types, with every column as an attribute.
//!
//! Written in Rust from the Planetiler profiles Overture makes its own tiles with
//! (<https://github.com/OvertureMaps/overture-tiles>, MIT, `profiles/*.java` at a7fd2e8), which
//! write an archive for each theme; here one archive has them all. Nested columns are JSON text.
//! A large feature carries its attributes from the zoom it is 16 pixels at, every one from the
//! zoom its theme says.

use parquet::record::Field;

use crate::vector::schema::{Class, Draw, Drawn, Made, Props, Schema, Shape, TileProps, layer_index, planetiler_tolerance_px};
use crate::vector::sources::overture::{Part, Record, as_f64, as_str, child, items, key, set, set_new, zoom_for_size};
use crate::vector::tiler::{TileFeature, TileGeom};

/// The types, by theme.
const LAYERS: [&str; 15] = [
    "bathymetry",
    "land_cover",
    "land",
    "land_use",
    "water",
    "infrastructure",
    "building",
    "building_part",
    "segment",
    "connector",
    "division_area",
    "division_boundary",
    "division",
    "place",
    "address",
];

/// Planetiler's smallest size of a feature below the highest zoom, unless a profile sets it.
const DEFAULT_PX: Option<&[(u8, f64)]> = Some(&[(u8::MAX, 1.0)]);
const ANY_PX: Option<&[(u8, f64)]> = Some(&[(u8::MAX, 0.0)]);

pub struct Overture;

/// Every column, from the zoom the feature is 16 pixels large at, `always` at the latest.
fn full_tags(r: &Record<'_>, p: &mut Props, always: u8) {
    let min = zoom_for_size(r.size, 16.0, always);
    p.attrs.reserve(r.columns.len() + 1);
    for (name, f) in r.columns {
        if matches!(f, Field::Null) {
            continue;
        }
        if name == "names" {
            // Names that hold for a part of the feature only are left to who reads `names`.
            let by_part = child(f, "rules").is_some_and(|rules| items(rules).iter().any(|r| child(r, "between").is_some()));
            if !by_part && let Some(primary) = child(f, "primary") {
                set_new(p, "@name", primary, min);
            }
        }
        // A column a later release adds is left out until it is in KEYS.
        if let Some(k) = key(name) {
            set_new(p, k, f, min);
        }
    }
}

/// The dataset a building's property is from: that of the property, or of the whole.
fn dataset<'a>(sources: &'a [Field], property: &str) -> Option<&'a str> {
    sources.iter().find(|s| child(s, "property").and_then(as_str) == Some(property)).and_then(|s| child(s, "dataset")).and_then(as_str)
}

impl Schema for Overture {
    fn name(&self) -> &'static str {
        "overture"
    }
    fn layers(&self) -> &'static [&'static str] {
        &LAYERS
    }
    /// Planetiler's default.
    fn buffer_px(&self, _layer: u8) -> f64 {
        4.0
    }
    fn node(&self, _tags: &[(&str, &str)]) -> Made {
        vec![]
    }
    fn way(&self, _tags: &[(&str, &str)], _shape: Shape) -> Made {
        vec![]
    }
    fn relation(&self, _tags: &[(&str, &str)], _shape: Shape) -> Made {
        vec![]
    }
    fn tolerance_px(&self, _layer: u8, zoom: u8, max_zoom: u8, _props: &Props, _drawn: Drawn) -> f64 {
        planetiler_tolerance_px(zoom, max_zoom, None)
    }
    /// Overture's profiles merge nothing.
    fn keeps_apart(&self, _layer: u8, _zoom: u8, _props: &Props, _geom: &TileGeom) -> bool {
        true
    }
    fn geojson_layer(&self) -> &'static str {
        "place"
    }
    /// The most prominent divisions first, as the profile sorts them: labels are placed in the
    /// order of the tile.
    fn tile(&self, _zoom: u8, _max_zoom: u8, mut features: Vec<TileFeature>, props: &mut TileProps<'_>) -> Vec<TileFeature> {
        let division = layer_index(self, "division");
        if features.iter().any(|f| Some(f.layer) == division) {
            features.sort_by_cached_key(|f| (f.layer, if Some(f.layer) == division { -props.get(f.props).int("@prominence").unwrap_or(0) } else { 0 }));
        }
        features
    }
    fn reads_osm(&self) -> bool {
        false
    }
    fn reads_overture(&self) -> bool {
        true
    }
    fn overture(&self, r: &Record<'_>) -> Vec<Part> {
        let Some(layer) = layer_index(self, r.kind) else { return vec![] };
        let subtype = r.str("subtype").unwrap_or("");
        let point = r.draw == Draw::Point;
        let mut p = Props::new();
        let (mut max, mut min_px) = (u8::MAX, DEFAULT_PX);
        // The zoom the feature starts at, and the one all its attributes are written from.
        let (min, always) = match r.kind {
            "infrastructure" => (13, 13),
            "land" => match subtype {
                _ if point => (13, 13),
                "land" | "glacier" => {
                    min_px = ANY_PX;
                    (0, 13)
                }
                _ => (7, 13),
            },
            "bathymetry" => {
                min_px = ANY_PX;
                (0, 13)
            }
            "land_use" => match subtype {
                _ if point => (13, 13),
                "residential" => (6, 13),
                _ => (9, 13),
            },
            "land_cover" => {
                let zoom = |name| r.get("cartography").and_then(|c| child(c, name)).and_then(as_f64).map(|z| z as u8);
                let (Some(lo), Some(hi)) = (zoom("min_zoom"), zoom("max_zoom")) else { return vec![] };
                max = hi;
                (lo, lo)
            }
            "water" => {
                let min = match (r.draw, subtype) {
                    (Draw::Point, "ocean") => 0,
                    (Draw::Point, _) => 8,
                    (_, "ocean") => 0,
                    (Draw::Polygon, _) => 4,
                    (_, "river") => 9,
                    _ => 13,
                };
                if !point && (subtype == "ocean" || r.draw == Draw::Polygon) {
                    min_px = ANY_PX;
                }
                (min, min)
            }
            "building" | "building_part" => {
                let sources = r.get("sources").map(items).unwrap_or(&[]);
                let whole = dataset(sources, "");
                if let Some(d) = dataset(sources, "properties/height").or(if r.get("height").is_some() { whole } else { None }) {
                    p.set("@height_source", d, 0);
                }
                if let Some(d) = dataset(sources, "properties/geometry").or(whole) {
                    p.set("@geometry_source", d, 0);
                }
                (0, 14)
            }
            "connector" => (13, 14),
            "segment" => {
                min_px = ANY_PX;
                let min = match (subtype, r.str("class")) {
                    // The profile fails on a road without a class, and leaves it out.
                    ("road", None) => return vec![],
                    ("road", Some(class)) => match class {
                        "motorway" => 4,
                        "trunk" => 5,
                        "primary" => 7,
                        "secondary" => 9,
                        "tertiary" => 11,
                        "residential" => 12,
                        "living_street" => 13,
                        _ => 14,
                    },
                    ("rail", _) => 8,
                    _ => 10,
                };
                (min, 14)
            }
            "division" | "division_area" | "division_boundary" => {
                let mut min = match subtype {
                    "country" | "dependency" => 0,
                    "region" => 4,
                    "county" => 8,
                    _ => 10,
                };
                if r.kind != "division" {
                    min_px = ANY_PX;
                } else if let Some(prominence) = r.get("cartography").and_then(|c| child(c, "prominence")) {
                    min = (((100.0 - as_f64(prominence).unwrap_or(0.0)) / 5.0).floor() as i64 + 1).clamp(0, 10) as u8;
                    set(&mut p, "@prominence", prominence, 0);
                }
                (min, min)
            }
            _ => (14, 14),
        };
        full_tags(r, &mut p, always);
        vec![(Class { layer, props: p, min, max, min_px }, None)]
    }
}
