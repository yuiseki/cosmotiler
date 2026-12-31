//! `landuse` (`layers/Landuse.java`): polygons of land use, leisure, amenities and the like from
//! zoom 2; the last of its ordered rules that matches gives the kind.

use super::{TWO_PX, class, is, v};
use crate::vector::props::Props;
use crate::vector::schema::{Draw, Made, Shape};

const US_FOREST_OPERATORS: [&str; 8] = [
    "United States Forest Service",
    "US Forest Service",
    "U.S. Forest Service",
    "USDA Forest Service",
    "United States Department of Agriculture",
    "US National Forest Service",
    "United State Forest Service",
    "U.S. National Forest Service",
];

pub const PROTECTION_TITLES: [&str; 23] = [
    "Conservation Area",
    "Conservation Park",
    "Environmental use",
    "Forest Reserve",
    "National Forest",
    "National Wildlife Refuge",
    "Nature Refuge",
    "Nature Reserve",
    "Protected Site",
    "Provincial Park",
    "Public Access Land",
    "Regional Reserve",
    "Resources Reserve",
    "State Forest",
    "State Game Land",
    "State Park",
    "Watershed Recreation Unit",
    "Wild Forest",
    "Wilderness Area",
    "Wilderness Study Area",
    "Wildlife Management",
    "Wildlife Management Area",
    "Wildlife Sanctuary",
];

pub const NPS_OPERATORS: [&str; 5] =
    ["United States National Park Service", "National Park Service", "US National Park Service", "U.S. National Park Service", "US National Park service"];

/// The kind of a polygon, if any of the rules matches.
pub fn kind<'a>(t: &[(&'a str, &'a str)]) -> Option<&'a str> {
    let mut k: Option<&'a str> = None;
    if is(t, "amenity", &["hospital", "school", "kindergarten", "university", "college"]) {
        k = v(t, "amenity");
    }
    if is(
        t,
        "landuse",
        &[
            "recreation_ground",
            "industrial",
            "railway",
            "cemetery",
            "commercial",
            "grass",
            "farmland",
            "residential",
            "military",
            "village_green",
            "allotments",
            "forest",
            "meadow",
        ],
    ) {
        k = v(t, "landuse");
    }
    if is(t, "aeroway", &["aerodrome", "runway"]) {
        k = v(t, "aeroway");
    }
    if is(t, "leisure", &["park", "garden", "golf_course", "dog_park", "playground", "pitch", "nature_reserve"]) {
        k = v(t, "leisure");
    }
    if is(t, "man_made", &["pier"]) {
        k = Some("pier");
    }
    if is(t, "natural", &["beach", "wood", "glacier", "grassland", "scrub", "sand", "wetland", "bare_rock"]) {
        k = v(t, "natural");
    }
    if is(t, "highway", &["pedestrian", "footway"]) && is(t, "area", &["yes"]) {
        k = Some("pedestrian");
    }
    if is(t, "waterway", &["dam"]) {
        k = Some("dam");
    }
    if is(t, "railway", &["platform"]) {
        k = Some("platform");
    }
    if is(t, "tourism", &["zoo"]) {
        k = Some("zoo");
    }
    if is(t, "landuse", &["military"]) && is(t, "military", &["airfield", "naval_base"]) {
        k = v(t, "military");
    }
    if is(t, "landuse", &["brownfield"]) {
        k = Some("industrial");
    }
    if is(t, "landuse", &["farmyard", "orchard"]) {
        k = Some("farmland");
    }
    if is(t, "man_made", &["bridge"]) {
        k = Some("pedestrian");
    }
    if is(t, "area:aeroway", &["taxiway", "runway"]) {
        k = v(t, "area:aeroway");
    }
    if is(t, "place", &["neighbourhood"]) {
        k = Some("other");
    }
    let usfs = is(t, "operator", &US_FOREST_OPERATORS);
    if is(t, "boundary", &["protected_area"]) && is(t, "protect_class", &["6"]) && usfs {
        k = Some("forest");
    }
    if is(t, "boundary", &["national_park"]) {
        k = Some("park");
        let plain = !usfs && !is(t, "protection_title", &PROTECTION_TITLES);
        if plain
            && (is(t, "protect_class", &["2", "3"])
                || is(t, "operator", &NPS_OPERATORS)
                || is(t, "operator:en", &["Parks Canada"])
                || is(t, "designation", &["national_park"])
                || is(t, "protection_title", &["National Park"]))
        {
            k = Some("national_park");
        }
    }
    k
}

pub fn make(t: &[(&str, &str)], s: Shape, out: &mut Made) {
    if !s.polygon {
        return;
    }
    let Some(k) = kind(t) else { return };
    let p = Props::new().with("kind", k).with("sort_rank", 189i64);
    out.push((class("landuse", p, 2, 15, &TWO_PX), Draw::Polygon));
}
