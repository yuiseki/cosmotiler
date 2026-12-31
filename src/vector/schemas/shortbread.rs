//! The Shortbread schema (<https://shortbread-tiles.org/>, CC0): which OpenStreetMap objects go
//! into which of its 26 layers, from which zoom, with which attributes.
//!
//! Written after the Shortbread profile that Planetiler ships (planetiler-custommap
//! `samples/shortbread.yml`, Apache-2.0), rule for rule, and tested against its examples
//! (`tests/fixtures/shortbread.spec.yml`).

use crate::vector::props::Props;
use crate::vector::schema::{Class, Draw, Drawn, Made, Schema, Shape, Tags, planetiler_tolerance_px};
use crate::vector::tiler::TileGeom;

/// Shortbread's layers, in the order they are written into a tile.
pub const LAYERS: [&str; 26] = [
    "ocean",
    "water_polygons",
    "water_polygons_labels",
    "water_lines",
    "water_lines_labels",
    "dam_lines",
    "dam_polygons",
    "pier_lines",
    "pier_polygons",
    "boundaries",
    "boundary_labels",
    "place_labels",
    "land",
    "sites",
    "buildings",
    "addresses",
    "streets",
    "street_polygons",
    "street_labels",
    "streets_polygons_labels",
    "street_labels_points",
    "bridges",
    "aerialways",
    "ferries",
    "public_transport",
    "pois",
];

/// The number of a layer in [`LAYERS`].
pub fn layer(name: &str) -> u8 {
    LAYERS.iter().position(|l| *l == name).unwrap_or_else(|| panic!("no Shortbread layer {name:?}")) as u8
}

/// Planetiler's buffer around a tile where a layer names none, in pixels of a 256-pixel tile:
/// `shortbread.yml` names none.
pub const BUFFER_PX: f64 = 4.0;

/// Planetiler's minimum size below the highest zoom where a feature names none
/// (`min_feature_size`): a polygon smaller than a pixel square and a line shorter than a pixel
/// are left out.
static ONE_PX: [(u8, f64); 1] = [(u8::MAX, 1.0)];
/// `min_size: 0`, which `shortbread.yml` gives to `streets` and `boundaries`: lines of any length.
static ANY_SIZE: [(u8, f64); 1] = [(u8::MAX, 0.0)];

/// The minimum size of the features of a layer.
fn min_px(name: &str) -> Option<&'static [(u8, f64)]> {
    Some(if matches!(name, "streets" | "boundaries") { &ANY_SIZE } else { &ONE_PX })
}

/// The value of a tag, an empty one counting as none.
fn v<'a>(t: &'a (impl Tags + ?Sized), k: &str) -> Option<&'a str> {
    t.get(k).filter(|s| !s.is_empty())
}

/// The tag's value if it is one of `vals`.
fn is<'a>(t: &'a (impl Tags + ?Sized), k: &str, vals: &[&str]) -> Option<&'a str> {
    v(t, k).filter(|x| vals.contains(x))
}

/// The first of `filter`'s keys whose value is in its list: the matched value.
fn first<'a>(t: &'a (impl Tags + ?Sized), filter: &[(&str, &[&str])]) -> Option<&'a str> {
    filter.iter().find_map(|(k, vals)| is(t, k, vals))
}

fn names(p: &mut Props, t: &(impl Tags + ?Sized)) {
    for (key, tag) in [("name", "name"), ("name_en", "name:en"), ("name_de", "name:de")] {
        if let Some(n) = v(t, tag) {
            p.set(key, n, 0);
        }
    }
}

fn tag_attr(p: &mut Props, t: &(impl Tags + ?Sized), key: &'static str, tag: &str, min: u8) {
    if let Some(x) = v(t, tag) {
        p.set(key, x, min);
    }
}

fn tunnel(t: &(impl Tags + ?Sized)) -> bool {
    is(t, "tunnel", &["yes", "building_passage"]).is_some() || is(t, "covered", &["yes"]).is_some()
}

fn bridge(t: &(impl Tags + ?Sized)) -> bool {
    is(t, "bridge", &["yes", "viaduct", "boardwalk", "cantilever", "covered", "low_water_crossing", "movable", "trestle"]).is_some()
}

const WATER: &[(&str, &[&str])] = &[("natural", &["glacier", "water"]), ("waterway", &["riverbank", "dock", "canal"]), ("landuse", &["reservoir", "basin"])];

const WATERWAYS: &[&str] = &["canal", "river", "stream", "ditch"];

const PIERS: &[&str] = &["pier", "breakwater", "groyne"];

const PLACES: &[&str] = &["city", "town", "village", "hamlet", "suburb", "quarter", "neighbourhood", "isolated_dwelling", "farm", "island", "locality"];

const LAND: &[(&str, &[&str])] = &[
    ("amenity", &["grave_yard"]),
    (
        "landuse",
        &[
            "allotments",
            "brownfield",
            "cemetery",
            "commercial",
            "farmland",
            "farmyard",
            "forest",
            "garages",
            "grass",
            "greenfield",
            "greenhouse_horticulture",
            "industrial",
            "landfill",
            "meadow",
            "orchard",
            "plant_nursery",
            "quarry",
            "railway",
            "recreation_ground",
            "residential",
            "retail",
            "village_green",
            "vineyard",
        ],
    ),
    ("leisure", &["garden", "golf_course", "miniature_golf", "park", "playground"]),
    ("natural", &["bare_rock", "beach", "grassland", "heath", "sand", "scree", "scrub", "shingle", "wood"]),
    ("wetland", &["bog", "marsh", "string_bog", "swamp", "wet_meadow"]),
];

const SITES: &[(&str, &[&str])] = &[
    ("military", &["danger_area"]),
    ("leisure", &["sports_center"]),
    ("landuse", &["construction"]),
    ("amenity", &["bicycle_parking", "college", "hospital", "parking", "prison", "university"]),
];

const POI_AMENITY: &[&str] = &[
    "arts_centre",
    "atm",
    "bank",
    "bar",
    "bench",
    "bicycle_rental",
    "biergarten",
    "cafe",
    "car_rental",
    "car_sharing",
    "car_wash",
    "cinema",
    "clinic",
    "college",
    "community_centre",
    "courthouse",
    "dentist",
    "doctors",
    "dog_park",
    "drinking_water",
    "embassy",
    "fast_food",
    "fire_station",
    "food_court",
    "fountain",
    "grave_yard",
    "hospital",
    "hunting_stand",
    "library",
    "marketplace",
    "nightclub",
    "nursing_home",
    "pharmacy",
    "place_of_worship",
    "playground",
    "police",
    "post_box",
    "post_office",
    "prison",
    "pub",
    "public_building",
    "recycling",
    "restaurant",
    "school",
    "shelter",
    "telephone",
    "theatre",
    "toilets",
    "townhall",
    "university",
    "vending_machine",
    "veterinary",
    "waste_basket",
];
const POI_EMERGENCY: &[&str] = &["defibrillator", "fire_hydrant", "phone"];
const POI_HIGHWAY: &[&str] = &["emergency_access_point"];
const POI_HISTORIC: &[&str] = &["archaeological_site", "battlefield", "castle", "fort", "memorial", "monument", "ruins", "wayside_cross", "wayside_shrine"];
const POI_LEISURE: &[&str] = &["golf_course", "ice_rink", "pitch", "sports_centre", "stadium", "swimming_pool", "water_park"];
const POI_MAN_MADE: &[&str] = &["lighthouse", "surveillance", "tower", "wastewater_plant", "water_well", "water_works", "watermill", "windmill"];
const POI_OFFICE: &[&str] = &["diplomatic"];
const POI_SHOP: &[&str] = &[
    "alcohol",
    "bakery",
    "beauty",
    "beverages",
    "bicycle",
    "books",
    "butcher",
    "car",
    "chemist",
    "clothes",
    "computer",
    "convenience",
    "department_store",
    "doityourself",
    "dry_cleaning",
    "florist",
    "furniture",
    "garden_centre",
    "general",
    "gift",
    "greengrocer",
    "hairdresser",
    "hardware",
    "jewelry",
    "kiosk",
    "laundry",
    "mall",
    "mobile_phone",
    "newsagent",
    "optician",
    "outdoor",
    "shoes",
    "sports",
    "stationery",
    "supermarket",
    "toys",
    "travel_agency",
    "video",
];
const POI_TOURISM: &[&str] = &[
    "artwork",
    "alpine_hut",
    "bed_and_breakfast",
    "camp_site",
    "caravan_site",
    "chalet",
    "guest_house",
    "hostel",
    "hotel",
    "information",
    "motel",
    "picnic_site",
    "theme_park",
    "viewpoint",
    "zoo",
];

/// The point-of-interest filter: each key, with the values that make a point of interest; the
/// matched value is written under the same key.
const POI: &[(&str, &[&str])] = &[
    ("amenity", POI_AMENITY),
    ("leisure", POI_LEISURE),
    ("tourism", POI_TOURISM),
    ("shop", POI_SHOP),
    ("man_made", POI_MAN_MADE),
    ("historic", POI_HISTORIC),
    ("emergency", POI_EMERGENCY),
    ("highway", POI_HIGHWAY),
    ("office", POI_OFFICE),
];

fn poi(t: &(impl Tags + ?Sized)) -> bool {
    first(t, POI).is_some()
}

const STREET_HIGHWAYS: &[&str] = &[
    "motorway",
    "motorway_link",
    "trunk",
    "trunk_link",
    "primary",
    "primary_link",
    "secondary",
    "secondary_link",
    "tertiary",
    "tertiary_link",
    "unclassified",
    "residential",
    "busway",
    "bus_guideway",
    "living_street",
    "service",
    "pedestrian",
    "track",
    "footway",
    "steps",
    "path",
    "cycleway",
];
const RAILWAYS: &[&str] = &["rail", "narrow_gauge", "tram", "light_rail", "funicular", "subway", "monorail"];
const STREETS: &[(&str, &[&str])] = &[("highway", STREET_HIGHWAYS), ("aeroway", &["runway", "taxiway"]), ("railway", RAILWAYS)];

const AERIALWAYS: &[&str] = &["cable_car", "gondola", "goods", "chair_lift", "drag_lift", "t-bar", "j-bar", "platter", "rope_tow"];

const PUBLIC_TRANSPORT: &[(&str, &[&str])] = &[
    ("aerialway", &["station"]),
    ("aeroway", &["aerodrome", "helipad"]),
    ("amenity", &["bus_station", "ferry_terminal"]),
    ("highway", &["bus_stop"]),
    ("railway", &["station", "halt", "tram_stop"]),
];

fn starts(t: &(impl Tags + ?Sized), k: &str, prefix: &str) -> bool {
    v(t, k).is_some_and(|x| x.starts_with(prefix))
}

/// A tag as an integer the way Planetiler reads one: a plain integer, else the number at its
/// start with thousands separators ("123,123" is 123123, "1.5k" is 1), else 0.
pub fn parse_long(s: &str) -> i64 {
    let s = s.trim();
    if let Ok(n) = s.parse::<i64>() {
        return n;
    }
    let mut digits = String::new();
    let mut chars = s.chars().peekable();
    if let Some(&c) = chars.peek() {
        if c == '-' || c == '+' {
            digits.push(c);
            chars.next();
        }
    }
    for c in chars {
        match c {
            '0'..='9' => digits.push(c),
            ',' => {}
            _ => break,
        }
    }
    digits.parse().unwrap_or(0)
}

const K_NATURAL: u32 = 1 << 0;
const K_WATERWAY: u32 = 1 << 1;
const K_LANDUSE: u32 = 1 << 2;
const K_MAN_MADE: u32 = 1 << 3;
const K_BOUNDARY: u32 = 1 << 4;
const K_PLACE: u32 = 1 << 5;
const K_AMENITY: u32 = 1 << 6;
const K_LEISURE: u32 = 1 << 7;
const K_WETLAND: u32 = 1 << 8;
const K_MILITARY: u32 = 1 << 9;
const K_BUILDING: u32 = 1 << 10;
const K_ADDR: u32 = 1 << 11;
const K_HIGHWAY: u32 = 1 << 12;
const K_RAILWAY: u32 = 1 << 13;
const K_AEROWAY: u32 = 1 << 14;
const K_AREA_AEROWAY: u32 = 1 << 15;
const K_AERIALWAY: u32 = 1 << 16;
const K_ROUTE: u32 = 1 << 17;
const K_POI_EXTRA: u32 = 1 << 18;

#[inline]
fn tag_mask(t: &[(&str, &str)]) -> u32 {
    let mut m = 0u32;
    for &(k, val) in t {
        if val.is_empty() {
            continue;
        }
        m |= match k {
            "natural" => K_NATURAL,
            "waterway" => K_WATERWAY,
            "landuse" => K_LANDUSE,
            "man_made" => K_MAN_MADE,
            "boundary" => K_BOUNDARY,
            "place" => K_PLACE,
            "amenity" => K_AMENITY,
            "leisure" => K_LEISURE,
            "wetland" => K_WETLAND,
            "military" => K_MILITARY,
            "building" => K_BUILDING,
            "addr:housenumber" | "addr:housename" => K_ADDR,
            "highway" => K_HIGHWAY,
            "railway" => K_RAILWAY,
            "aeroway" => K_AEROWAY,
            "area:aeroway" => K_AREA_AEROWAY,
            "aerialway" => K_AERIALWAY,
            "route" => K_ROUTE,
            "tourism" | "shop" | "historic" | "emergency" | "office" => K_POI_EXTRA,
            _ => 0,
        };
    }
    m
}

/// Fast slice entry point using a 1-pass key presence bitmask to skip irrelevant layer checks.
fn classify_slice(t: &[(&str, &str)], shape: Shape) -> Made {
    let mask = tag_mask(t);
    if mask == 0 {
        return vec![];
    }
    if mask == K_BUILDING {
        if shape.polygon && v(t, "building").is_some_and(|b| b != "no") {
            return vec![(Class { layer: 14, props: Props::new(), min: 14, max: u8::MAX, min_px: Some(&ONE_PX) }, Draw::Polygon)];
        }
        return vec![];
    }
    classify_masked(t, shape, mask)
}

/// The features an object of the `osm` source gives.
pub fn classify(t: &(impl Tags + ?Sized), shape: Shape) -> Made {
    classify_masked(t, shape, u32::MAX)
}

fn classify_masked(t: &(impl Tags + ?Sized), shape: Shape, mask: u32) -> Made {
    let mut out = vec![];
    let mut push = |name: &str, draw: Draw, min: u8, props: Props| out.push((Class { layer: layer(name), props, min, max: u8::MAX, min_px: min_px(name) }, draw));
    let km2 = shape.area_m2 / 1e6;

    // Water
    if shape.polygon && (mask & (K_NATURAL | K_WATERWAY | K_LANDUSE)) != 0 {
        if let Some(kind) = first(t, WATER) {
            let min = if is(t, "waterway", &["dock", "canal"]).is_some() { 10 } else { 4 };
            push("water_polygons", Draw::Polygon, min, Props::new().with("kind", kind).with("way_area", shape.area_m2));
            if v(t, "name").is_some() {
                let min = if is(t, "waterway", &["dock", "canal"]).is_some() { 10 } else { 14 };
                let mut p = Props::new().with("kind", kind);
                names(&mut p, t);
                p.set("way_area", shape.area_m2, 0);
                push("water_polygons_labels", Draw::Centroid, min, p);
            }
        }
    }
    if shape.line && (mask & K_WATERWAY) != 0 {
        if let Some(kind) = is(t, "waterway", WATERWAYS) {
            let min = if matches!(kind, "stream" | "ditch") { 14 } else { 9 };
            let p = Props::new().with("kind", kind).with_from("tunnel", tunnel(t), 11).with_from("bridge", bridge(t), 11);
            push("water_lines", Draw::Line, min, p);
            if v(t, "name").is_some() {
                let min = if matches!(kind, "stream" | "ditch") { 14 } else { 12 };
                let mut p = Props::new().with("kind", kind);
                names(&mut p, t);
                p.set("tunnel", tunnel(t), 11);
                p.set("bridge", bridge(t), 11);
                push("water_lines_labels", Draw::Line, min, p);
            }
        }
    }
    if (mask & K_WATERWAY) != 0 && is(t, "waterway", &["dam"]).is_some() {
        if shape.line {
            push("dam_lines", Draw::Line, 12, Props::new().with("kind", "dam"));
        }
        if shape.polygon {
            push("dam_polygons", Draw::Polygon, 12, Props::new().with("kind", "dam"));
        }
    }
    if (mask & K_MAN_MADE) != 0 {
        if let Some(kind) = is(t, "man_made", PIERS) {
            if shape.line {
                push("pier_lines", Draw::Line, 12, Props::new().with("kind", kind));
            }
            if shape.polygon {
                push("pier_polygons", Draw::Polygon, 12, Props::new().with("kind", kind));
            }
        }
    }

    // Countries, states, cities
    if (mask & K_BOUNDARY) != 0 {
        let admin = is(t, "boundary", &["administrative"]).is_some() && is(t, "admin_level", &["2", "4"]).is_some();
        let admin_level = if admin { v(t, "admin_level").and_then(|a| a.trim().parse::<i64>().ok()) } else { None };
        if admin && shape.line {
            let min = if is(t, "admin_level", &["2"]).is_some() { 0 } else { 7 };
            let mut p = Props::new().with("maritime", v(t, "maritime").is_some() || is(t, "natural", &["coastline"]).is_some());
            if let Some(a) = admin_level {
                p.set("admin_level", a, 0);
            }
            p.set("disputed", is(t, "disputed", &["yes"]).is_some(), 0);
            push("boundaries", Draw::Line, min, p);
        }
        if admin && shape.polygon {
            let min = if is(t, "admin_level", &["2"]).is_some() && km2 >= 2e6 {
                2
            } else if km2 >= 7e5 {
                3
            } else if km2 >= 1e5 {
                4
            } else {
                5
            };
            let mut p = Props::new();
            if let Some(a) = admin_level {
                p.set("admin_level", a, 0);
            }
            names(&mut p, t);
            p.set("way_area", shape.area_m2 / 1e4, 0);
            push("boundary_labels", Draw::PointOnSurface, min, p);
        }
    }
    if shape.point && (mask & K_PLACE) != 0 && v(t, "name").is_some() {
        if let Some(place) = is(t, "place", PLACES) {
            let settlement = matches!(place, "city" | "town" | "village" | "hamlet");
            let capital = is(t, "capital", &["yes", "4"]);
            let min = if settlement && capital.is_some() {
                4
            } else if place == "city" {
                6
            } else if place == "town" {
                7
            } else {
                10
            };
            let kind = match (settlement, capital) {
                (true, Some("yes")) => "capital",
                (true, Some("4")) => "state_capital",
                _ => place,
            };
            let mut p = Props::new().with("kind", kind);
            names(&mut p, t);
            let population = match v(t, "population") {
                Some(x) => parse_long(x),
                None => match place {
                    "city" => 100000,
                    "town" => 5000,
                    "suburb" => 1000,
                    "quarter" => 500,
                    "village" | "neighborhood" => 100,
                    "hamlet" => 50,
                    "isolated_dwelling" | "farm" => 5,
                    _ => 0,
                },
            };
            p.set("population", population, 0);
            push("place_labels", Draw::Point, min, p);
        }
    }

    // Land use, land cover, buildings
    if shape.polygon {
        if (mask & (K_AMENITY | K_LANDUSE | K_LEISURE | K_NATURAL | K_WETLAND)) != 0 {
            if let Some(kind) = first(t, LAND) {
                let min = if is(t, "natural", &["wood"]).is_some() || is(t, "landuse", &["forest"]).is_some() {
                    7
                } else if is(
                    t,
                    "landuse",
                    &["brownfield", "commercial", "farmland", "farmyard", "garages", "greenfield", "industrial", "landfill", "railway", "residential", "retail"],
                )
                .is_some()
                    || is(t, "natural", &["beach", "sand"]).is_some()
                {
                    10
                } else if is(t, "amenity", &["grave_yard"]).is_some() || is(t, "landuse", &["cemetery"]).is_some() {
                    13
                } else {
                    11
                };
                push("land", Draw::Polygon, min, Props::new().with("kind", if kind == "wood" { "forest" } else { kind }));
            }
        }
        if (mask & (K_MILITARY | K_LEISURE | K_LANDUSE | K_AMENITY)) != 0 {
            if let Some(kind) = first(t, SITES) {
                push("sites", Draw::Polygon, 14, Props::new().with("kind", kind));
            }
        }
        if (mask & K_BUILDING) != 0 && v(t, "building").is_some_and(|b| b != "no") {
            push("buildings", Draw::Polygon, 14, Props::new());
        }
    }
    const K_POI_ALL: u32 = K_AMENITY | K_LEISURE | K_MAN_MADE | K_HIGHWAY | K_POI_EXTRA;
    if (mask & K_ADDR) != 0 && (v(t, "addr:housenumber").is_some() || v(t, "addr:housename").is_some()) && ((mask & K_POI_ALL) == 0 || !poi(t)) {
        let mut p = Props::new();
        tag_attr(&mut p, t, "housename", "addr:housename", 0);
        tag_attr(&mut p, t, "housenumber", "addr:housenumber", 0);
        if shape.polygon {
            push("addresses", Draw::CentroidIfConvex, 14, p.clone());
        }
        if shape.point {
            push("addresses", Draw::Point, 14, p);
        }
    }

    // Streets and transport
    if shape.line && (mask & (K_HIGHWAY | K_AEROWAY | K_RAILWAY)) != 0 {
        if let Some(m) = first(t, STREETS) {
            let rail_service = is(t, "railway", &["rail", "narrow_gauge"]).is_some();
            let min = if starts(t, "highway", "motorway") {
                5
            } else if starts(t, "highway", "trunk") {
                6
            } else if starts(t, "highway", "primary") || (rail_service && v(t, "service").is_some()) {
                8
            } else if starts(t, "highway", "secondary") {
                9
            } else if (rail_service && v(t, "service").is_none())
                || is(t, "railway", &["funicular", "light_rail", "monorail", "subway", "tram"]).is_some()
                || is(t, "highway", &["tertiary"]).is_some()
            {
                10
            } else if is(t, "aeroway", &["runway"]).is_some() {
                11
            } else if is(t, "highway", &["bus_guideway", "busway", "residential", "unclassified"]).is_some() {
                12
            } else {
                13
            };
            let no_rail = v(t, "railway").is_none();
            let mut p = Props::new()
                .with("kind", m.replace("_link", ""))
                .with_from("link", is(t, "highway", &["motorway_link", "trunk_link", "primary_link", "secondary_link", "tertiary_link"]).is_some(), 11)
                .with_from("rail", v(t, "railway").is_some(), 5)
                .with_from("tunnel", tunnel(t), 11)
                .with_from("bridge", bridge(t), 11)
                .with_from("oneway", no_rail && is(t, "oneway", &["yes", "1", "true", "-1"]).is_some(), 14)
                .with_from("oneway_reverse", no_rail && is(t, "oneway", &["-1"]).is_some(), 14);
            tag_attr(&mut p, t, "tracktype", "tracktype", 11);
            tag_attr(&mut p, t, "surface", "surface", 11);
            tag_attr(&mut p, t, "service", "service", 11);
            tag_attr(&mut p, t, "bicycle", "bicycle", 14);
            tag_attr(&mut p, t, "horse", "horse", 14);
            push("streets", Draw::Line, min, p);

            if v(t, "name").is_some() || v(t, "ref").is_some() {
                let min = if is(t, "highway", &["motorway"]).is_some() || is(t, "railway", RAILWAYS).is_some() {
                    10
                } else if is(t, "aeroway", &["runway"]).is_some() {
                    11
                } else if is(t, "highway", &["trunk", "primary"]).is_some() {
                    12
                } else if is(t, "highway", &["motorway_link", "trunk_link", "primary_link", "secondary", "secondary_link", "tertiary"]).is_some()
                    || is(t, "aeroway", &["taxiway"]).is_some()
                {
                    13
                } else {
                    14
                };
                let mut p = Props::new().with("kind", m);
                names(&mut p, t);
                if let Some(r) = v(t, "ref") {
                    let parts: Vec<&str> = r.split(';').collect();
                    p.set("ref", r.replace(';', "\n"), 0);
                    p.set("ref_cols", parts.iter().map(|x| x.chars().count() as i64).max().unwrap_or(0), 0);
                    p.set("ref_rows", parts.len() as i64, 0);
                }
                p.set("tunnel", tunnel(t), 0);
                push("street_labels", Draw::Line, min, p);
            }
        }
    }
    if shape.polygon && (mask & (K_AREA_AEROWAY | K_AEROWAY | K_HIGHWAY | K_MAN_MADE)) != 0 {
        let street_area = first(t, &[("area:aeroway", &["runway", "taxiway"]), ("highway", &["pedestrian", "service"])]);
        if let Some(kind) = street_area {
            let min = match v(t, "area:aeroway") {
                Some("runway") => 11,
                Some("taxiway") => 13,
                _ => 14,
            };
            let mut p = Props::new().with("kind", kind).with_from("bridge", bridge(t), 11).with("rail", false);
            tag_attr(&mut p, t, "service", "service", 0);
            tag_attr(&mut p, t, "surface", "surface", 0);
            p.set("tunnel", tunnel(t), 11);
            push("street_polygons", Draw::Polygon, min, p);
        }
        let labelled = first(t, &[("aeroway", &["runway", "taxiway"]), ("highway", &["pedestrian", "service"])]);
        if let (Some(kind), Some(_)) = (labelled, v(t, "name")) {
            let mut p = Props::new().with("kind", kind);
            names(&mut p, t);
            push("streets_polygons_labels", Draw::PointOnSurface, 14, p);
        }
        if (mask & K_MAN_MADE) != 0 && is(t, "man_made", &["bridge"]).is_some() {
            push("bridges", Draw::Polygon, 12, Props::new().with("kind", "bridge"));
        }
    }
    if shape.point && (mask & K_HIGHWAY) != 0 {
        if let Some(kind) = is(t, "highway", &["motorway_junction"]) {
            let mut p = Props::new().with("kind", kind);
            tag_attr(&mut p, t, "ref", "ref", 0);
            names(&mut p, t);
            push("street_labels_points", Draw::Point, 12, p);
        }
    }
    if shape.line && (mask & (K_AERIALWAY | K_ROUTE)) != 0 {
        if (mask & K_AERIALWAY) != 0 {
            if let Some(kind) = is(t, "aerialway", AERIALWAYS) {
                push("aerialways", Draw::Line, 12, Props::new().with("kind", kind));
            }
        }
        if (mask & K_ROUTE) != 0 {
            if let Some(kind) = is(t, "route", &["ferry"]) {
                let min = if is(t, "motor_vehicle", &["no"]).is_some() { 12 } else { 10 };
                let mut p = Props::new().with("kind", kind);
                names(&mut p, t);
                push("ferries", Draw::Line, min, p);
            }
        }
    }

    // Points of interest
    let point_or_label = |shape: Shape| -> Vec<Draw> {
        let mut d = vec![];
        if shape.point {
            d.push(Draw::Point);
        }
        if shape.polygon {
            d.push(Draw::PointOnSurface);
        }
        d
    };
    if (mask & (K_AERIALWAY | K_AEROWAY | K_AMENITY | K_HIGHWAY | K_RAILWAY)) != 0 && first(t, PUBLIC_TRANSPORT).is_some() {
        let min = if is(t, "aeroway", &["aerodrome"]).is_some() {
            11
        } else if is(t, "amenity", &["ferry_terminal"]).is_some() {
            12
        } else if is(t, "railway", &["station", "halt"]).is_some()
            || is(t, "aerialway", &["station"]).is_some()
            || is(t, "aeroway", &["helipad"]).is_some()
            || is(t, "amenity", &["bus_station"]).is_some()
        {
            13
        } else {
            14
        };
        let kind = ["aeroway", "amenity", "railway", "highway"].iter().find_map(|k| v(t, k)).unwrap_or("aerialway_station");
        let mut p = Props::new().with("kind", kind);
        names(&mut p, t);
        tag_attr(&mut p, t, "iata", "iata", 0);
        for d in point_or_label(shape) {
            push("public_transport", d, min, p.clone());
        }
    }
    if (mask & K_POI_ALL) != 0 && poi(t) {
        let mut p = Props::new();
        for &(key, vals) in POI {
            if let Some(x) = is(t, key, vals) {
                p.set(key, x, 0);
            }
        }
        names(&mut p, t);
        tag_attr(&mut p, t, "housename", "addr:housename", 0);
        tag_attr(&mut p, t, "housenumber", "addr:housenumber", 0);
        if is(t, "amenity", &["restaurant", "fast_food", "pub", "bar", "cafe"]).is_some() {
            tag_attr(&mut p, t, "cuisine", "cuisine", 0);
        }
        if is(t, "leisure", &["pitch", "sports_centre"]).is_some() {
            tag_attr(&mut p, t, "sport", "sport", 0);
        }
        if is(t, "amenity", &["vending_machine"]).is_some() {
            tag_attr(&mut p, t, "vending", "vending", 0);
        }
        if is(t, "tourism", &["information"]).is_some() {
            tag_attr(&mut p, t, "information", "information", 0);
        }
        if is(t, "man_made", &["tower"]).is_some() {
            tag_attr(&mut p, t, "tower:type", "tower:type", 0);
        }
        if is(t, "amenity", &["place_of_worship"]).is_some() {
            tag_attr(&mut p, t, "religion", "religion", 0);
            tag_attr(&mut p, t, "denomination", "denomination", 0);
        }
        if is(t, "amenity", &["recycling"]).is_some() {
            for key in ["recycling:glass_bottles", "recycling:paper", "recycling:clothes", "recycling:scrap_metal"] {
                p.set(key, is(t, key, &["yes"]).is_some(), 0);
            }
        }
        if is(t, "amenity", &["bank"]).is_some() {
            p.set("atm", is(t, "atm", &["yes"]).is_some(), 0);
        }
        for d in point_or_label(shape) {
            push("pois", d, 14, p.clone());
        }
    }
    out
}

/// The feature a polygon of the `ocean` source gives.
pub fn ocean() -> Class {
    Class { layer: layer("ocean"), props: Props::new(), min: 0, max: u8::MAX, min_px: Some(&ONE_PX) }
}

/// The Shortbread schema.
pub struct Shortbread;

impl Schema for Shortbread {
    fn name(&self) -> &'static str {
        "shortbread"
    }
    fn layers(&self) -> &'static [&'static str] {
        &LAYERS
    }
    fn buffer_px(&self, _layer: u8) -> f64 {
        BUFFER_PX
    }
    fn node(&self, t: &[(&str, &str)]) -> Made {
        classify_slice(t, Shape::point())
    }
    fn way(&self, t: &[(&str, &str)], shape: Shape) -> Made {
        classify_slice(t, shape)
    }
    /// Multipolygon, boundary and land_area relations are polygons, as in Planetiler.
    fn relation(&self, t: &[(&str, &str)], shape: Shape) -> Made {
        if !matches!(Tags::get(t, "type"), Some("multipolygon" | "boundary" | "land_area")) {
            return vec![];
        }
        classify_slice(t, shape)
    }
    fn ocean(&self) -> Option<Class> {
        Some(ocean())
    }
    fn tolerance_px(&self, _layer: u8, zoom: u8, max_zoom: u8, _props: &Props, _drawn: Drawn) -> f64 {
        planetiler_tolerance_px(zoom, max_zoom, None)
    }
    /// `shortbread.yml` merges nothing. The sea is cut into pieces only to be drawn in parallel.
    fn keeps_apart(&self, l: u8, _zoom: u8, _props: &Props, _geom: &TileGeom) -> bool {
        LAYERS[l as usize] != "ocean"
    }
    fn measures_area(&self) -> bool {
        true
    }
    fn needs_area_for(&self, made: &[(Class, Draw)]) -> bool {
        let wp = layer("water_polygons");
        let wpl = layer("water_polygons_labels");
        let bl = layer("boundary_labels");
        made.iter().any(|(c, _)| c.layer == wp || c.layer == wpl || c.layer == bl)
    }
    fn geojson_layer(&self) -> &'static str {
        "land"
    }
}

pub use crate::vector::geom::area_m2;
