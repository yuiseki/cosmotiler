//! What the Protomaps basemap draws from Overture Maps, from the `processOverture` of its
//! layers: 9 of the 10, `transit` not being there.
//!
//! The profile calls this experimental and leaves out things a map needs. What it has for
//! OpenStreetMap is done here for Overture Maps too, by the same rules:
//! - `places`: countries and dependencies, regions (of the same six countries), villages, hamlets
//!   and localities of no class; names split by script and in other languages;
//! - `roads`: names from the zoom their class has them, and levels from 12 with bridges and tunnels,
//!   so that a road is whole at low zooms and not in pieces too short to be kept;
//! - `boundaries` from zoom 6: of countries, regions and counties, on land (Overture Maps has
//!   those of municipalities as areas only);
//! - `buildings`: heights, from the floors where there is none, and parts as `building_part`.
//!
//! And the detail of a ferry, for which the profile writes the word it has for "undefined"
//! (`pm:undefined`), is left out.

use parquet::record::Field;

use super::{ANY_SIZE, ONE_PX, TWO_PX, buildings, class, places, pois};
use crate::vector::props::Props;
use crate::vector::schema::Draw;
use crate::vector::sources::overture::{FlatCol, Part, Record, as_f64, as_str, child, items};

/// The types the layers read.
pub const TYPES: [&str; 11] = ["building", "building_part", "land", "land_use", "land_cover", "water", "infrastructure", "segment", "place", "division", "division_boundary"];

/// The attribute columns read for each Overture type (enables Parquet column projection).
pub fn columns(kind: &str) -> Option<&'static [&'static str]> {
    Some(match kind {
        "building" => &["level", "height", "num_floors"],
        "building_part" => &["level", "height", "num_floors", "min_height"],
        "land" => &["subtype", "class"],
        "land_use" | "land_cover" => &["subtype"],
        "water" => &["subtype", "names"],
        "infrastructure" => &["subtype", "class", "names"],
        "segment" => &["subtype", "class", "subclass", "names", "road_flags", "rail_flags", "access_restrictions", "level_rules"],
        "place" => &["basic_category", "categories", "confidence", "wikidata", "names"],
        "division" => &["country", "subtype", "class", "population", "wikidata", "names"],
        "division_boundary" => &["class", "subtype", "is_disputed"],
        _ => &[],
    })
}

/// Flat Parquet leaf column specs for types that can bypass `RowIter` completely.
pub fn flat_specs(kind: &str) -> Option<&'static [&'static [&'static str]]> {
    Some(match kind {
        "building" => &[&["level"], &["height"], &["num_floors"]],
        "building_part" => &[&["level"], &["height"], &["num_floors"], &["min_height"]],
        "land" => &[&["subtype"], &["class"]],
        "land_use" | "land_cover" => &[&["subtype"]],
        "water" => &[&["subtype"], &["names", "primary"]],
        "infrastructure" => &[&["subtype"], &["class"], &["names", "primary"]],
        "place" => &[&["basic_category"], &["categories", "primary"], &["confidence"], &["wikidata"], &["names", "primary"]],
        "division_boundary" => &[&["class"], &["subtype"], &["is_disputed"]],
        _ => return None,
    })
}

/// Columnar fast path for [`make`], matching its output byte-for-byte.
pub fn make_flat(kind: &str, draw: Draw, cols: &[FlatCol], row: usize, cx: &super::Ctx<'_>) -> Vec<Part> {
    match kind {
        "building" | "building_part" if draw == Draw::Polygon => {
            let tenth = |h: f64| (h * 10.0).round() / 10.0;
            let part = kind == "building_part";
            let mut p = Props::new().with("kind", kind).with("sort_rank", 400i64);
            if let Some(l) = cols[0].f64(row) {
                p.set("layer", l as i64, 13);
            }
            if let Some(h) = cols[1].f64(row).or_else(|| cols[2].f64(row).map(buildings::height_of_levels)) {
                p.set("height", tenth(h), 0);
            }
            if part && let Some(h) = cols[3].f64(row) {
                p.set("min_height", tenth(h), 0);
            }
            vec![(class("buildings", p, if part { 14 } else { 11 }, 15, &ONE_PX), None)]
        }
        "land" if draw == Draw::Polygon => {
            let mut out = vec![];
            if cols[0].str(row) == Some("land") {
                out.push((class("earth", Props::new().with("kind", "earth"), 6, 15, &ONE_PX), None));
            }
            let k = match cols[1].str(row) {
                Some("wood" | "forest") => "wood",
                Some("grassland" | "grass" | "meadow" | "fell") => "grassland",
                Some("scrub" | "heath" | "shrub" | "shrubbery") => "scrub",
                Some("wetland") => "wetland",
                Some("bare_rock" | "scree" | "stone" | "rock" | "shingle") => "bare_rock",
                Some("beach") => "beach",
                Some("sand") => "sand",
                _ => return out,
            };
            out.push((class("landuse", Props::new().with("kind", k).with("sort_rank", 189i64), 7, 15, &TWO_PX), None));
            out
        }
        "land_use" if draw == Draw::Polygon => {
            let Some(k) = cols[0].str(row) else { return vec![] };
            let p = Props::new().with("kind", k).with("sort_rank", 189i64);
            vec![(class("landuse", p, 8, 15, &TWO_PX), None)]
        }
        "land_cover" if draw == Draw::Polygon => {
            let k = match cols[0].str(row) {
                None => return vec![],
                Some("grass") => "grassland",
                Some("urban") => "urban_area",
                Some("crop") => "farmland",
                Some("snow") => "glacier",
                Some("shrub") => "scrub",
                Some("forest" | "mangrove" | "moss" | "wetland") => "forest",
                Some(other) => other,
            };
            vec![(class("landcover", Props::new().with("kind", k), 0, 7, &ONE_PX), None)]
        }
        "water" if draw == Draw::Polygon => {
            let mut p = Props::new().with("kind", cols[0].str(row).unwrap_or("water")).with("sort_rank", 200i64);
            if let Some(n) = cols[1].str(row) {
                p.set("name", n, 0);
            }
            vec![(class("water", p, 6, 15, &ONE_PX), None)]
        }
        "infrastructure" if draw == Draw::Line && cols[0].str(row) == Some("airport") => {
            let (detail, min) = match cols[1].str(row) {
                Some("runway") => ("runway", 9),
                Some("taxiway" | "taxilane") => ("taxiway", 10),
                _ => return vec![],
            };
            vec![(class("roads", road("aeroway", Some(detail), cols[2].str(row), 12, min), min as u8, 15, &ANY_SIZE), None)]
        }
        "place" if draw == Draw::Point => {
            let Some(category) = cols[0].str(row) else { return vec![] };
            let primary_cat = cols[1].str(row);
            let confidence = cols[2].f64(row).unwrap_or(0.0);
            let wikidata = cols[3].str(row);
            let name = cols[4].str(row);
            pois::overture_fields(category, primary_cat, confidence, wikidata, name, cx).into_iter().collect()
        }
        "division_boundary" if draw == Draw::Line => {
            if cols[0].str(row) == Some("maritime") {
                return vec![];
            }
            let Some(sub) = cols[1].str(row) else { return vec![] };
            let (level, min) = match sub {
                "country" => (2, 6),
                "region" => (4, 6),
                "county" => (6, 8),
                _ => return vec![],
            };
            let disputed = cols[2].bool(row) == Some(true);
            let mut p = Props::new().with("kind", sub).with("kind_detail", level as i64).with("sort_rank", 289 - i64::from(disputed));
            if disputed {
                p.set("disputed", true, 0);
            }
            vec![(class("boundaries", p, min, 15, &ANY_SIZE), None)]
        }
        _ => vec![],
    }
}

/// The name an object has, whatever its language.
fn name<'a>(r: &'a Record<'_>) -> Option<&'a str> {
    r.get("names").and_then(|n| child(n, "primary")).and_then(as_str)
}

pub fn make(r: &Record<'_>, cx: &super::Ctx<'_>) -> Vec<Part> {
    match r.kind {
        "building" | "building_part" if r.draw == Draw::Polygon => vec![building(r)],
        "land" if r.draw == Draw::Polygon => land(r),
        "land_use" if r.draw == Draw::Polygon => {
            let Some(kind) = r.str("subtype") else { return vec![] };
            // Below, land cover.
            let p = Props::new().with("kind", kind).with("sort_rank", 189i64);
            vec![(class("landuse", p, 8, 15, &TWO_PX), None)]
        }
        "land_cover" if r.draw == Draw::Polygon => {
            let kind = match r.str("subtype") {
                None => return vec![],
                Some("grass") => "grassland",
                Some("urban") => "urban_area",
                Some("crop") => "farmland",
                Some("snow") => "glacier",
                Some("shrub") => "scrub",
                Some("forest" | "mangrove" | "moss" | "wetland") => "forest",
                Some(other) => other,
            };
            vec![(class("landcover", Props::new().with("kind", kind), 0, 7, &ONE_PX), None)]
        }
        "water" if r.draw == Draw::Polygon => {
            let mut p = Props::new().with("kind", r.str("subtype").unwrap_or("water")).with("sort_rank", 200i64);
            if let Some(n) = name(r) {
                p.set("name", n, 0);
            }
            vec![(class("water", p, 6, 15, &ONE_PX), None)]
        }
        "infrastructure" if r.draw == Draw::Line && r.str("subtype") == Some("airport") => {
            let (detail, min) = match r.str("class") {
                Some("runway") => ("runway", 9),
                Some("taxiway" | "taxilane") => ("taxiway", 10),
                _ => return vec![],
            };
            vec![(class("roads", road("aeroway", Some(detail), name(r), 12, min), min as u8, 15, &ANY_SIZE), None)]
        }
        "segment" if r.draw == Draw::Line => segment(r),
        "place" if r.draw == Draw::Point => pois::overture(r, name(r), cx).into_iter().collect(),
        "division_boundary" if r.draw == Draw::Line => boundary(r).into_iter().collect(),
        "division" if r.draw == Draw::Point => name(r).and_then(|n| places::overture(r, n)).into_iter().collect(),
        _ => vec![],
    }
}

/// `kind_detail` is the level OpenStreetMap has for such a boundary, which styles go by; Overture
/// Maps numbers its levels within each country.
fn boundary(r: &Record<'_>) -> Option<Part> {
    let is = |name: &str| matches!(r.get(name), Some(Field::Bool(true)));
    if r.str("class") == Some("maritime") {
        return None;
    }
    let (level, min) = match r.str("subtype")? {
        "country" => (2, 6),
        "region" => (4, 6),
        "county" => (6, 8),
        _ => return None,
    };
    let disputed = is("is_disputed");
    let mut p = Props::new().with("kind", r.str("subtype")?).with("kind_detail", level as i64).with("sort_rank", 289 - i64::from(disputed));
    if disputed {
        p.set("disputed", true, 0);
    }
    Some((class("boundaries", p, min, 15, &ANY_SIZE), None))
}

/// Heights are measured, to many digits: a tenth of a metre is enough, and lets features share
/// their properties.
fn building(r: &Record<'_>) -> Part {
    let num = |name: &str| r.get(name).and_then(as_f64);
    let tenth = |h: f64| (h * 10.0).round() / 10.0;
    let part = r.kind == "building_part";
    let mut p = Props::new().with("kind", r.kind).with("sort_rank", 400i64);
    if let Some(l) = num("level") {
        p.set("layer", l as i64, 13);
    }
    if let Some(h) = num("height").or_else(|| num("num_floors").map(buildings::height_of_levels)) {
        p.set("height", tenth(h), 0);
    }
    if part && let Some(h) = num("min_height") {
        p.set("min_height", tenth(h), 0);
    }
    (class("buildings", p, if part { 14 } else { 11 }, 15, &ONE_PX), None)
}

/// Land is `earth`, but for what covers it, which is `landuse`: by the class, whatever the subtype.
fn land(r: &Record<'_>) -> Vec<Part> {
    let mut out = vec![];
    if r.str("subtype") == Some("land") {
        out.push((class("earth", Props::new().with("kind", "earth"), 6, 15, &ONE_PX), None));
    }
    let kind = match r.str("class") {
        Some("wood" | "forest") => "wood",
        Some("grassland" | "grass" | "meadow" | "fell") => "grassland",
        Some("scrub" | "heath" | "shrub" | "shrubbery") => "scrub",
        Some("wetland") => "wetland",
        Some("bare_rock" | "scree" | "stone" | "rock" | "shingle") => "bare_rock",
        Some("beach") => "beach",
        Some("sand") => "sand",
        _ => return out,
    };
    out.push((class("landuse", Props::new().with("kind", kind).with("sort_rank", 189i64), 7, 15, &TWO_PX), None));
    out
}

fn road(kind: &str, detail: Option<&str>, name: Option<&str>, name_min: u8, min: i64) -> Props {
    let mut p = Props::new().with("kind", kind).with("min_zoom", min + 1).with("sort_rank", 400i64);
    if let Some(d) = detail {
        p.set("kind_detail", d, 0);
    }
    if let Some(n) = name {
        p.set("name", n, name_min);
    }
    p
}

/// The zoom a segment's name is written from.
fn name_zoom(subtype: &str, class: Option<&str>, link: bool) -> u8 {
    match (subtype, class.unwrap_or("")) {
        ("rail" | "water", _) => 12,
        (_, "motorway") => 11,
        (_, "trunk") => 12,
        (_, "primary") => {
            if link {
                13
            } else {
                12
            }
        }
        (_, "secondary") => {
            if link {
                14
            } else {
                12
            }
        }
        (_, "tertiary") => {
            if link {
                14
            } else {
                13
            }
        }
        _ => 14,
    }
}

/// (kind, detail, zoom) of a segment, from its subtype, class and subclass.
fn segment_kind<'a>(subtype: &str, class: Option<&'a str>, subclass: Option<&'a str>) -> Option<(&'a str, Option<&'a str>, i64)> {
    match subtype {
        "rail" => {
            let c = class?;
            let late = matches!(c, "funicular" | "light_rail" | "monorail" | "narrow_gauge" | "subway" | "tram" | "unknown");
            Some(("rail", Some(c), if late { 14 } else { 11 }))
        }
        "water" => Some(("ferry", None, 11)),
        "road" => {
            let c = class?;
            let detail = if c == "service" { c } else { subclass.unwrap_or(c) };
            let (kind, min) = match c {
                "motorway" | "motorway_link" => ("highway", 3),
                "trunk" | "trunk_link" => ("major_road", 6),
                "primary" | "primary_link" => ("major_road", 7),
                "secondary" | "secondary_link" | "tertiary" | "tertiary_link" => ("major_road", 9),
                "service" => ("minor_road", 13),
                "residential" | "unclassified" | "road" | "raceway" => ("minor_road", 12),
                "pedestrian" | "track" | "corridor" | "path" | "cycleway" | "bridleway" | "footway" | "steps" => (
                    "path",
                    match detail {
                        "path" | "cycleway" | "bridleway" | "footway" | "steps" => 13,
                        "sidewalk" | "crossing" | "corridor" => 14,
                        _ => 12,
                    },
                ),
                // Living streets and roads of unknown class are a kind of their own.
                c => (c, 14),
            };
            Some((kind, Some(detail), min))
        }
        _ => None,
    }
}

/// The part of its segment a rule holds for, as fractions of its length; the whole when none is
/// given.
fn between(rule: &Field) -> Option<[f64; 2]> {
    let b = items(child(rule, "between")?);
    Some([as_f64(b.first()?)?, as_f64(b.get(1)?)?])
}

/// A segment is cut where a rule begins or ends, each part with the properties that hold for it.
fn segment(r: &Record<'_>) -> Vec<Part> {
    let Some((kind, detail, min)) = segment_kind(r.str("subtype").unwrap_or(""), r.str("class"), r.str("subclass")) else { return vec![] };
    let rules = |column: &str| r.get(column).map_or(&[][..], items);
    let flags = || ["road_flags", "rail_flags"].into_iter().flat_map(rules);
    let mut ends: Vec<f64> = flags().chain(rules("access_restrictions")).chain(rules("level_rules")).filter_map(between).flatten().collect();
    let whole = ends.is_empty();
    ends.extend([0.0, 1.0]);
    ends.sort_by(f64::total_cmp);
    ends.dedup();
    let name_min = name_zoom(r.str("subtype").unwrap_or(""), r.str("class"), r.str("subclass") == Some("link"));
    let base = road(kind, detail, name(r), name_min, min);
    ends.windows(2)
        .map(|w| {
            let holds = |rule: &Field| between(rule).is_none_or(|[a, b]| w[1] > a && w[0] < b);
            let flag = |name: &str| flags().any(|f| holds(f) && child(f, "values").is_some_and(|v| items(v).iter().any(|v| as_str(v) == Some(name))));
            let mut p = base.clone();
            // Closed to those who go backward: one way.
            let one_way = |rule: &Field| {
                child(rule, "access_type").and_then(as_str) == Some("denied") && child(rule, "when").and_then(|w| child(w, "heading")).and_then(as_str) == Some("backward")
            };
            if rules("access_restrictions").iter().any(|x| one_way(x) && holds(x)) {
                p.set("oneway", "yes", 14);
            }
            if flag("is_link") {
                p.set("is_link", true, 0);
            }
            if flag("is_bridge") {
                p.set("is_bridge", true, 12);
            }
            if flag("is_tunnel") {
                p.set("is_tunnel", true, 12);
            }
            if let Some(level) = rules("level_rules").iter().rfind(|x| holds(x) && child(x, "value").is_some()).and_then(|x| child(x, "value")).and_then(as_f64) {
                p.set("level", level as i64, 12);
            }
            (class("roads", p, min as u8, 15, &ANY_SIZE), (!whole).then_some([w[0], w[1]]))
        })
        .collect()
}
