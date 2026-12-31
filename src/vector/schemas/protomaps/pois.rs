//! `pois` (`layers/Pois.java`): points, and named polygons as a point on their surface. The kind
//! comes from ordered rules (the last that matches); the zoom from QRank for a few kinds, else
//! from rules by kind and, for polygons, by the size of their box and their height. Thinned to
//! one per 8-pixel cell up to zoom 14.

use super::landuse::{NPS_OPERATORS, PROTECTION_TITLES};
use super::names::set_names;
use super::{Ctx, ONE_PX, class, is, layer, parse_double, v};
use crate::vector::props::{Props, TileProps, Val};
use crate::vector::schema::{Draw, Made, Shape};
use crate::vector::sources::overture::{Part, Record, as_f64, as_str, child};
use crate::vector::tiler::TileFeature;

const USFS: [&str; 8] = [
    "United States Forest Service",
    "US Forest Service",
    "U.S. Forest Service",
    "USDA Forest Service",
    "United States Department of Agriculture",
    "US National Forest Service",
    "United State Forest Service",
    "U.S. National Forest Service",
];

/// (kind, kind_detail) by the ordered rules; none for what is not a POI.
pub fn kind<'a>(t: &[(&'a str, &'a str)]) -> (Option<&'a str>, Option<&'a str>) {
    let has = |k: &str| v(t, k).is_some();
    let mut kind: Option<&'a str> = None;
    let mut detail: Option<&'a str> = None;
    if is(t, "aeroway", &["aerodrome"])
        || has("amenity")
        || has("attraction")
        || is(t, "boundary", &["national_park", "protected_area"])
        || has("craft")
        || is(t, "highway", &["bus_stop"])
        || has("historic")
        || is(t, "landuse", &["cemetery", "recreation_ground", "winter_sports", "quarry", "park", "forest", "military", "village_green", "allotments"])
        || has("leisure")
        || is(t, "natural", &["beach", "peak"])
        || is(t, "railway", &["station"])
        || has("shop")
        || (has("tourism") && !is(t, "historic", &["district"]))
    {
        kind = Some("other");
    }
    if has("boundary") {
        kind = v(t, "boundary");
    }
    if has("historic") && !is(t, "historic", &["yes"]) {
        kind = v(t, "historic");
    }
    for k in ["tourism", "shop", "highway", "railway", "natural", "leisure", "landuse", "aeroway", "craft", "attraction", "amenity"] {
        if has(k) {
            kind = v(t, k);
        }
    }
    let usfs = is(t, "operator", &USFS);
    let np = is(t, "boundary", &["national_park"]);
    if is(t, "landuse", &["forest"])
        || (np && usfs)
        || (np && is(t, "protect_class", &["6"]) && is(t, "protection_title", &["National Forest"]))
        || (is(t, "boundary", &["protected_area"]) && is(t, "protect_class", &["6"]) && usfs)
    {
        kind = Some("forest");
    }
    if np {
        kind = Some("park");
        if !usfs
            && !is(t, "protection_title", &PROTECTION_TITLES)
            && (is(t, "protect_class", &["2", "3"])
                || is(t, "operator", &NPS_OPERATORS)
                || is(t, "operator:en", &["Parks Canada"])
                || is(t, "designation", &["national_park"])
                || is(t, "protection_title", &["National Park"]))
        {
            kind = Some("national_park");
        }
    }
    if is(t, "natural", &["peak"]) {
        kind = v(t, "natural");
    }
    if is(t, "highway", &["bus_stop"]) {
        kind = v(t, "highway");
    }
    if is(t, "tourism", &["attraction", "camp_site", "hotel"]) {
        kind = v(t, "tourism");
    }
    if is(t, "shop", &["grocery", "supermarket"]) {
        kind = v(t, "shop");
    }
    if is(t, "leisure", &["golf_course", "marina", "stadium", "park"]) {
        kind = v(t, "leisure");
    }
    if is(t, "landuse", &["military"]) {
        kind = Some("military");
        if is(t, "military", &["naval_base", "airfield"]) {
            kind = v(t, "military");
        }
    }
    if is(t, "landuse", &["cemetery"]) {
        kind = v(t, "landuse");
    }
    if is(t, "aeroway", &["aerodrome"]) {
        kind = Some("aerodrome");
        detail = v(t, "aerodrome");
    }
    for k in ["sport", "religion", "cuisine"] {
        if has(k) {
            detail = v(t, k);
        }
    }
    (kind, detail)
}

/// QRank thresholds: (zoom, at least) in order, for the kinds QRank places.
fn qrank_grading(kind: &str) -> &'static [(i64, u64)] {
    match kind {
        "station" => &[(10, 50000), (12, 20000), (13, 10000)],
        "aerodrome" => &[(10, 50000), (12, 20000), (13, 5000), (14, 2500)],
        "park" | "peak" => &[(11, 20000), (12, 10000), (13, 5000), (14, 2500)],
        "attraction" | "university" => &[(12, 40000), (13, 20000), (14, 10000)],
        _ => &[],
    }
}

/// Matcher's `withinRange` of a computed number: its integer part, which may not be 0, in
/// `lo..hi` (no upper bound when none).
fn within(x: f64, lo: f64, hi: Option<f64>) -> bool {
    let n = x.trunc();
    n != 0.0 && n >= lo.trunc() && hi.is_none_or(|h| n < h.trunc())
}

fn point_zoom(kind: &str, t: &[(&str, &str)]) -> i64 {
    let mut z = 15;
    let k = |ks: &[&str]| ks.contains(&kind);
    if k(&["university", "college", "cemetery", "park", "grocery", "supermarket"]) {
        z = 14;
    }
    if k(&["aerodrome", "library", "post_office", "townhall", "golf_course", "marina", "stadium", "peak"]) {
        z = 13;
    }
    if kind == "hospital" {
        z = 12;
    }
    if kind == "national_park" {
        z = 11;
    }
    if kind == "aerodrome" && v(t, "iata").is_some() {
        z = 11;
    }
    if kind == "bus_stop" {
        z = 17;
    }
    if k(&[
        "clinic",
        "dentist",
        "doctors",
        "social_facility",
        "baby_hatch",
        "childcare",
        "car_sharing",
        "bureau_de_change",
        "emergency_phone",
        "karaoke",
        "karaoke_box",
        "money_transfer",
        "car_wash",
        "hunting_stand",
        "studio",
        "boat_storage",
        "gambling",
        "adult_gaming_centre",
        "sanitary_dump_station",
        "animal",
        "roller_coaster",
        "summer_toboggan",
        "carousel",
        "amusement_ride",
        "maze",
        "memorial",
        "district",
        "pitch",
        "playground",
        "slipway",
        "scuba_diving",
        "atv",
        "motorcycle",
        "snowmobile",
        "art",
        "bakery",
        "beauty",
        "bookmaker",
        "books",
        "butcher",
        "car",
        "car_parts",
        "car_repair",
        "clothes",
        "computer",
        "convenience",
        "fashion",
        "florist",
        "garden_centre",
        "gift",
        "golf",
        "greengrocer",
        "grocery",
        "hairdresser",
        "hifi",
        "jewelry",
        "lottery",
        "mobile_phone",
        "newsagent",
        "optician",
        "perfumery",
        "ship_chandler",
        "stationery",
        "tobacco",
        "travel_agency",
        "artwork",
        "hanami",
        "trail_riding_station",
        "bed_and_breakfast",
        "chalet",
        "guest_house",
        "hostel",
    ]) {
        z = 16;
    }
    if v(t, "name").is_none()
        && k(&[
            "atm",
            "bbq",
            "bench",
            "bicycle_parking",
            "bicycle_rental",
            "bicycle_repair_station",
            "boat_storage",
            "bureau_de_change",
            "car_rental",
            "car_sharing",
            "car_wash",
            "charging_station",
            "customs",
            "drinking_water",
            "fuel",
            "harbourmaster",
            "hunting_stand",
            "karaoke_box",
            "life_ring",
            "money_transfer",
            "motorcycle_parking",
            "parking",
            "picnic_table",
            "post_box",
            "ranger_station",
            "recycling",
            "sanitary_dump_station",
            "shelter",
            "shower",
            "taxi",
            "telephone",
            "toilets",
            "waste_basket",
            "waste_disposal",
            "water_point",
            "watering_place",
            "landmark",
            "wayside_cross",
            "dog_park",
            "firepit",
            "fishing",
            "pitch",
            "playground",
            "slipway",
            "swimming_area",
            "alpine_hut",
            "information",
            "picnic_site",
            "viewpoint",
            "wilderness_hut",
        ])
    {
        z = 16;
    }
    z
}

fn polygon_zoom(kind: &str, t: &[(&str, &str)], area: f64, height: f64) -> i64 {
    let mut z = 15;
    let r = |lo: f64, hi: f64| within(area, lo, Some(hi));
    let from = |lo: f64| within(area, lo, None);
    let h = |lo: f64, hi: f64| within(height, lo, Some(hi));
    let k = |ks: &[&str]| ks.contains(&kind);
    let grade = |z: &mut i64, steps: &[(f64, Option<f64>, i64)]| {
        for &(lo, hi, zoom) in steps {
            if within(area, lo, hi) {
                *z = zoom;
            }
        }
    };
    grade(&mut z, &[(10.0, Some(500.0), 14), (500.0, Some(2000.0), 13), (2000.0, Some(1e4), 12), (1e4, None, 11)]);
    if kind == "playground" {
        z = 17;
    }
    if kind == "allotments" {
        if r(0.0, 10.0) {
            z = 16;
        }
        if from(10.0) {
            z = 15;
        }
    }
    if r(10.0, 2000.0) {
        if h(10.0, 20.0) {
            z = 13;
        }
        if h(20.0, 100.0) {
            z = 12;
        }
        if within(height, 100.0, None) {
            z = 11;
        }
        if k(&["hotel", "hostel", "parking", "bank", "place_of_worship", "jewelry", "yes", "restaurant", "coworking_space", "clothes", "art", "school"]) && h(20.0, 100.0) {
            z = 13;
        }
        if kind == "storage_rental" {
            z = 14;
        }
        if kind == "university" {
            z = 13;
        }
    }
    if k(&["cemetery", "school"]) {
        grade(&mut z, &[(0.0, Some(10.0), 16), (10.0, Some(100.0), 15), (100.0, Some(1000.0), 14), (1000.0, Some(5000.0), 13), (5000.0, None, 12)]);
    }
    if kind == "national_park" {
        grade(
            &mut z,
            &[
                (0.0, Some(250.0), 17),
                (250.0, Some(1000.0), 14),
                (1000.0, Some(5000.0), 13),
                (5000.0, Some(2e4), 12),
                (2e4, Some(1e5), 11),
                (1e5, Some(2.5e5), 10),
                (2.5e5, Some(2e6), 9),
                (2e6, Some(1e7), 8),
                (1e7, Some(2.5e7), 7),
                (2.5e7, Some(3e8), 6),
                (3e8, None, 5),
            ],
        );
    }
    if k(&["college", "university"]) {
        grade(
            &mut z,
            &[
                (0.0, Some(5000.0), 15),
                (5000.0, Some(2e4), 14),
                (2e4, Some(5e4), 13),
                (5e4, Some(1e5), 12),
                (1e5, Some(1.5e5), 11),
                (1.5e5, Some(2.5e5), 10),
                (2.5e5, Some(5e6), 9),
                (5e6, Some(2e7), 8),
                (2e7, None, 7),
            ],
        );
        if v(t, "name") == Some("Academy of Art University") {
            z = 14;
        }
    }
    if k(&["forest", "park", "protected_area", "nature_reserve", "village_green"]) {
        grade(
            &mut z,
            &[
                (0.0, Some(1.0), 17),
                (1.0, Some(10.0), 16),
                (10.0, Some(250.0), 15),
                (250.0, Some(1000.0), 14),
                (1000.0, Some(5000.0), 13),
                (5000.0, Some(1.5e4), 12),
                (1.5e4, Some(2.5e5), 11),
                (2.5e5, Some(1e6), 10),
                (1e6, Some(4e6), 9),
                (4e6, Some(1e7), 8),
                (1e7, None, 7),
            ],
        );
    }
    if k(&["aerodrome", "golf_course", "military", "naval_base", "stadium", "zoo"]) {
        grade(
            &mut z,
            &[
                (250.0, Some(1000.0), 14),
                (1000.0, Some(5000.0), 13),
                (5000.0, Some(2e4), 12),
                (2e4, Some(1e5), 11),
                (1e5, Some(2.5e5), 10),
                (2.5e5, Some(5e6), 9),
                (5e6, Some(2e7), 8),
                (2e7, None, 7),
            ],
        );
    }
    z
}

/// Web Mercator area (world 1 by 1) of 70 m² at the equator.
const WORLD_AREA_70_M2: f64 = 70.0 / (40_075_016.685_578_49 * 40_075_016.685_578_49);

/// An elevation in metres, with or without " m", rounded.
fn elevation(s: Option<&str>) -> Option<i64> {
    let s = s?.trim();
    let s = s.strip_suffix('m').map(str::trim_end).unwrap_or(s);
    let num = s.strip_prefix(['+', '-']).unwrap_or(s);
    let ok = match num.split_once('.') {
        Some((a, b)) => a.chars().all(|c| c.is_ascii_digit()) && !b.is_empty() && b.chars().all(|c| c.is_ascii_digit()),
        None => !num.is_empty() && num.chars().all(|c| c.is_ascii_digit()),
    };
    if !ok {
        return None;
    }
    let f: f64 = s.parse().ok()?;
    Some(f.round() as i64)
}

/// The zoom QRank places something at, if it does.
fn qranked(kind: &str, wikidata: Option<&str>, cx: &Ctx<'_>) -> Option<i64> {
    let rank = cx.qrank?.get_osm(wikidata?);
    qrank_grading(kind).iter().find(|(_, at)| rank >= *at).map(|(z, _)| *z)
}

/// A place of Overture Maps, but those it is not sure enough of. Its kind is its category, few of
/// which are named as OpenStreetMap has them. The profile looks for the name where OpenStreetMap
/// has it: all of these count as unnamed for their zoom.
pub fn overture(r: &Record<'_>, name: Option<&str>, cx: &Ctx<'_>) -> Option<Part> {
    let category = r.str("basic_category")?;
    let primary_cat = r.get("categories").and_then(|c| child(c, "primary")).and_then(as_str);
    let confidence = r.get("confidence").and_then(as_f64).unwrap_or(0.0);
    overture_fields(category, primary_cat, confidence, r.str("wikidata"), name, cx)
}

/// Columnar fast path for [`overture`].
pub fn overture_fields(category: &str, primary_cat: Option<&str>, confidence: f64, wikidata: Option<&str>, name: Option<&str>, cx: &Ctx<'_>) -> Option<Part> {
    let kind = match category {
        "accommodation" if primary_cat == Some("hostel") => "hostel",
        "airport" => "aerodrome",
        "college_university" => "college",
        "grocery_store" => "supermarket",
        "sport_stadium" => "stadium",
        "place_of_learning" | "middle_school" => "school",
        other => other,
    };
    if confidence < 0.65 {
        return None;
    }
    let min = qranked(kind, wikidata, cx).unwrap_or_else(|| point_zoom(kind, &[]));
    let mut p = Props::new().with("kind", kind).with("min_zoom", min + 1);
    if let Some(n) = name {
        p.set("name", n, 0);
    }
    p.set("_sort", (confidence * 100.0) as i64 - min * 1000, 0);
    p.set("_grid", false, 0);
    Some((class("pois", p, min.clamp(0, 15) as u8, 15, &ONE_PX), None))
}

pub fn make(t: &[(&str, &str)], s: Shape, cx: &Ctx<'_>, out: &mut Made) {
    let named_polygon = s.polygon && v(t, "name").is_some();
    if !s.point && !named_polygon {
        return;
    }
    let (Some(kind), detail) = kind(t) else { return };
    let min = match qranked(kind, v(t, "wikidata"), cx) {
        Some(z) => z,
        None if named_polygon => {
            let area = s.bbox_world / WORLD_AREA_70_M2;
            let height = parse_double(v(t, "height")).unwrap_or(0.0);
            let mut z = polygon_zoom(kind, t, area, height);
            if kind == "aerodrome" {
                z = if v(t, "iata").is_some() { (z - 2).max(10) } else { z.max(12) };
            }
            let name = v(t, "name").unwrap_or("");
            if kind == "nature_reserve" && name.contains("Wilderness") {
                z += 1;
            }
            if z < 14 {
                let n = name.encode_utf16().count();
                z += if n > 45 {
                    2
                } else if n > 30 {
                    1
                } else {
                    0
                };
            }
            z
        }
        None => point_zoom(kind, t),
    };
    let mut p = Props::new().with("kind", kind).with("min_zoom", min + 1);
    if let Some(i) = v(t, "iata") {
        p.set("iata", i, 0);
    }
    if let Some(e) = elevation(v(t, "ele")) {
        p.set("elevation", e, 0);
    }
    if let Some(d) = detail {
        p.set("kind_detail", d, 0);
    }
    set_names(&mut p, t, 0);
    p.set("_sort", -(min * 1000), 0);
    let draw = if named_polygon { Draw::PointOnSurface } else { Draw::Point };
    out.push((class("pois", p, min.clamp(0, 15) as u8, 15, &ONE_PX), draw));
}

/// One POI per 8-pixel cell up to zoom 14, the earliest first. Those of Overture Maps are all
/// kept, in that order.
pub fn tile(zoom: u8, mut features: Vec<TileFeature>, props: &mut TileProps<'_>) -> Vec<TileFeature> {
    let l = layer("pois");
    let ungridded = |f: &TileFeature, props: &TileProps<'_>| f.layer == l && matches!(props.get(f.props).get("_grid"), Some(Val::Bool(false)));
    if features.iter().any(|f| ungridded(f, props)) {
        features.sort_by_cached_key(|f| (f.layer, if f.layer == l { -props.get(f.props).int("_sort").unwrap_or(0) } else { 0 }));
        return features;
    }
    if zoom > 14 {
        return features;
    }
    crate::vector::schemas::openmaptiles::util::label_grid_of(features, props, layer("pois"), 8.0, Some(1), None, false)
}
