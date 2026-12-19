//! `poi`: points of interest (amenities, shops, offices, tourism, sport, stations, ...), with a
//! class, a subclass and a rank within a 64-pixel label grid.

use super::util::{names, truthy, v};
use super::{Geom, layer};
use crate::vector::props::Props;
use crate::vector::schema::{Class, Draw, Made, Shape};

/// The keys that put an object in the layer, in OpenMapTiles' order, with their values.
const MAPPING: &[(&str, &[&str])] = &[
    ("aerialway", &["station"]),
    ("amenity", &["arts_centre", "atm", "bank", "bar", "bbq", "bicycle_parking", "bicycle_rental", "biergarten", "bus_station", "cafe", "charging_station", "cinema", "clinic", "college", "community_centre", "courthouse", "dentist", "doctors", "drinking_water", "fast_food", "ferry_terminal", "fire_station", "food_court", "fuel", "grave_yard", "hospital", "ice_cream", "kindergarten", "library", "marketplace", "motorcycle_parking", "nightclub", "nursing_home", "parking", "pharmacy", "place_of_worship", "police", "parcel_locker", "post_box", "post_office", "prison", "pub", "public_building", "recycling", "restaurant", "school", "shelter", "swimming_pool", "taxi", "telephone", "theatre", "toilets", "townhall", "university", "veterinary", "waste_basket"]),
    ("barrier", &["bollard", "border_control", "cycle_barrier", "gate", "lift_gate", "sally_port", "stile", "toll_booth"]),
    ("building", &["dormitory"]),
    ("highway", &["bus_stop"]),
    ("historic", &["monument", "castle", "ruins"]),
    ("landuse", &["basin", "brownfield", "cemetery", "reservoir", "winter_sports"]),
    ("leisure", &["dog_park", "escape_game", "garden", "golf_course", "ice_rink", "hackerspace", "marina", "miniature_golf", "park", "pitch", "playground", "sports_centre", "stadium", "swimming_area", "swimming_pool", "water_park"]),
    ("office", &["accountant", "advertising_agency", "architect", "association", "bail_bond_agent", "charity", "company", "construction_company", "consulting", "cooperative", "courier", "coworking", "diplomatic", "educational_institution", "employment_agency", "energy_supplier", "engineer", "estate_agent", "financial", "financial_advisor", "forestry", "foundation", "geodesist", "government", "graphic_design", "guide", "harbour_master", "health_insurance", "insurance", "interior_design", "it", "lawyer", "logistics", "marketing", "moving_company", "newspaper", "ngo", "notary", "physician", "political_party", "private_investigator", "property_management", "publisher", "quango", "religion", "research", "security", "surveyor", "tax_advisor", "taxi", "telecommunication", "therapist", "translator", "travel_agent", "tutoring", "union", "university", "water_utility", "web_design", "wedding_planner"]),
    ("railway", &["halt", "station", "subway_entrance", "train_station_entrance", "tram_stop"]),
    ("shop", &["accessories", "alcohol", "antiques", "art", "bag", "bakery", "beauty", "bed", "beverages", "bicycle", "books", "boutique", "butcher", "camera", "car", "car_repair", "car_parts", "carpet", "charity", "chemist", "chocolate", "clothes", "coffee", "computer", "confectionery", "convenience", "copyshop", "cosmetics", "deli", "delicatessen", "department_store", "doityourself", "dry_cleaning", "electronics", "erotic", "fabric", "florist", "frozen_food", "furniture", "garden_centre", "general", "gift", "greengrocer", "hairdresser", "hardware", "hearing_aids", "hifi", "ice_cream", "interior_decoration", "jewelry", "kiosk", "lamps", "laundry", "locksmith", "mall", "massage", "mobile_phone", "motorcycle", "music", "musical_instrument", "newsagent", "optician", "outdoor", "paint", "perfume", "perfumery", "pet", "photo", "second_hand", "shoes", "sports", "stationery", "supermarket", "tailor", "tattoo", "ticket", "tobacco", "toys", "travel_agency", "video", "video_games", "watches", "weapons", "wholesale", "wine"]),
    ("sport", &["american_football", "archery", "athletics", "australian_football", "badminton", "baseball", "basketball", "beachvolleyball", "billiards", "bmx", "boules", "bowls", "boxing", "canadian_football", "canoe", "chess", "climbing", "climbing_adventure", "cricket", "cricket_nets", "croquet", "curling", "cycling", "disc_golf", "diving", "dog_racing", "equestrian", "fatsal", "field_hockey", "free_flying", "gaelic_games", "golf", "gymnastics", "handball", "hockey", "horse_racing", "horseshoes", "ice_hockey", "ice_stock", "judo", "karting", "korfball", "long_jump", "model_aerodrome", "motocross", "motor", "multi", "netball", "orienteering", "paddle_tennis", "paintball", "paragliding", "pelota", "racquet", "rc_car", "rowing", "rugby", "rugby_league", "rugby_union", "running", "sailing", "scuba_diving", "shooting", "shooting_range", "skateboard", "skating", "skiing", "soccer", "surfing", "swimming", "table_soccer", "table_tennis", "team_handball", "tennis", "toboggan", "volleyball", "water_ski", "yoga"]),
    ("zoo", &["enclosure", "petting_zoo", "aviary", "wildlife_park", "birds", "safari_park", "butterfly", "falconry", "reptile", "terrarium"]),
    ("tourism", &["alpine_hut", "aquarium", "artwork", "attraction", "bed_and_breakfast", "camp_site", "caravan_site", "chalet", "gallery", "guest_house", "hostel", "hotel", "information", "motel", "museum", "picnic_site", "theme_park", "viewpoint", "zoo"]),
    ("waterway", &["dock"]),
];

/// Classes by subclass, the first that fits (railway and aerialway stations aside).
const CLASSES: &[(&str, &[&str])] = &[
    ("shop", &["accessories", "antiques", "beauty", "bed", "boutique", "camera", "carpet", "charity", "chemist", "chocolate", "coffee", "computer", "convenience", "confectionery", "copyshop", "cosmetics", "garden_centre", "doityourself", "erotic", "electronics", "fabric", "florist", "frozen_food", "furniture", "video_games", "video", "general", "gift", "hardware", "hearing_aids", "hifi", "interior_decoration", "jewelry", "kiosk", "locksmith", "lamps", "mall", "massage", "motorcycle", "mobile_phone", "newsagent", "optician", "outdoor", "paint", "perfumery", "perfume", "pet", "photo", "second_hand", "shoes", "sports", "stationery", "tailor", "tattoo", "ticket", "tobacco", "toys", "travel_agency", "watches", "weapons", "wholesale"]),
    ("office", &["accountant", "advertising_agency", "architect", "association", "bail_bond_agent", "charity", "company", "construction_company", "consulting", "cooperative", "courier", "coworking", "diplomatic", "educational_institution", "employment_agency", "energy_supplier", "engineer", "estate_agent", "financial", "financial_advisor", "forestry", "foundation", "geodesist", "government", "graphic_design", "guide", "harbour_master", "health_insurance", "insurance", "interior_design", "it", "lawyer", "logistics", "marketing", "moving_company", "newspaper", "ngo", "notary", "physician", "political_party", "private_investigator", "property_management", "publisher", "quango", "religion", "research", "security", "surveyor", "tax_advisor", "taxi", "telecommunication", "therapist", "translator", "travel_agent", "tutoring", "union", "university", "water_utility", "web_design", "wedding_planner"]),
    ("town_hall", &["townhall", "public_building", "courthouse", "community_centre"]),
    ("golf", &["golf", "golf_course", "miniature_golf"]),
    ("fast_food", &["fast_food", "food_court"]),
    ("park", &["park", "bbq"]),
    ("bus", &["bus_stop", "bus_station"]),
    ("entrance", &["subway_entrance", "train_station_entrance"]),
    ("campsite", &["camp_site", "caravan_site"]),
    ("laundry", &["laundry", "dry_cleaning"]),
    ("grocery", &["supermarket", "deli", "delicatessen", "department_store", "greengrocer", "marketplace"]),
    ("library", &["books", "library"]),
    ("college", &["university", "college"]),
    ("lodging", &["hotel", "motel", "bed_and_breakfast", "guest_house", "hostel", "chalet", "alpine_hut", "dormitory"]),
    ("ice_cream", &["ice_cream"]),
    ("post", &["post_box", "post_office", "parcel_locker"]),
    ("cafe", &["cafe"]),
    ("school", &["school", "kindergarten"]),
    ("alcohol_shop", &["alcohol", "beverages", "wine"]),
    ("bar", &["bar", "nightclub"]),
    ("harbor", &["marina", "dock"]),
    ("car", &["car", "car_repair", "car_parts", "taxi"]),
    ("hospital", &["hospital", "nursing_home", "clinic"]),
    ("cemetery", &["grave_yard", "cemetery"]),
    ("attraction", &["attraction", "viewpoint"]),
    ("beer", &["biergarten", "pub"]),
    ("music", &["music", "musical_instrument"]),
    ("stadium", &["american_football", "stadium", "soccer"]),
    ("art_gallery", &["art", "artwork", "gallery", "arts_centre"]),
    ("clothing_store", &["bag", "clothes"]),
    ("swimming", &["swimming_area", "swimming"]),
    ("castle", &["castle", "ruins"]),
    ("atm", &["atm"]),
    ("fuel", &["fuel", "charging_station"]),
    ("zoo", &["zoo", "enclosure'", "petting_zoo", "aviary", "wildlife_park", "birds", "safari_park", "butterfly", "falconry", "reptile", "terrarium"]),
];

/// How a class is ranked among others (lower first).
fn class_rank(c: &str) -> i64 {
    match c {
        "hospital" => 20,
        "railway" => 40,
        "bus" => 50,
        "attraction" => 70,
        "harbor" => 75,
        "college" => 80,
        "school" => 85,
        "stadium" => 90,
        "zoo" => 95,
        "town_hall" => 100,
        "campsite" => 110,
        "cemetery" => 115,
        "park" => 120,
        "library" => 130,
        "police" => 135,
        "post" => 140,
        "golf" => 150,
        "shop" => 400,
        "grocery" => 500,
        "fast_food" => 600,
        "clothing_store" => 700,
        "bar" => 800,
        _ => 1_000,
    }
}

fn class<'a>(subclass: &'a str, key: &str) -> &'a str {
    if key == "amenity" && subclass == "university" {
        return "college";
    }
    if (subclass == "station" && key == "railway") || matches!(subclass, "halt" | "tram_stop" | "subway") {
        return "railway";
    }
    if subclass == "station" && key == "aerialway" {
        return "aerialway";
    }
    CLASSES.iter().find(|(_, vals)| vals.contains(&subclass)).map_or(subclass, |(c, _)| c)
}

pub(super) fn make(t: &[(&str, &str)], g: Geom, shape: Shape, out: &mut Made) {
    if g == Geom::Line {
        return;
    }
    let Some((key, mapped)) = MAPPING.iter().find_map(|(k, vals)| v(t, k).filter(|x| vals.contains(x)).map(|x| (*k, x))) else { return };
    let mut raw = mapped;
    if raw == "station" && v(t, "station") == Some("subway") {
        raw = "subway";
    }
    if raw == "station" && v(t, "funicular") == Some("yes") {
        raw = "halt";
    }
    // ATMs without a name take their operator's or network's; charging stations and parcel lockers
    // their brand's or operator's, with their ref.
    let mut name: Option<String> = v(t, "name").map(str::to_string);
    if raw == "atm" && name.is_none() {
        name = v(t, "operator").or_else(|| v(t, "network")).map(str::to_string);
    }
    if matches!(raw, "charging_station" | "parcel_locker") && name.is_none() {
        let base = v(t, "brand").or_else(|| v(t, "operator"));
        name = match (base, v(t, "ref")) {
            (Some(b), Some(r)) => Some(format!("{b} {r}")),
            (Some(b), None) => Some(b.to_string()),
            (None, Some(r)) => Some(r.to_string()),
            (None, None) => None,
        };
    }
    let subclass = match raw {
        "information" => v(t, "information"),
        "place_of_worship" => v(t, "religion"),
        "pitch" => v(t, "sport"),
        other => Some(other),
    };
    let c = class(raw, key);
    let mut min = if (mapped == "station" && key == "railway") || mapped == "halt" || mapped == "ferry_terminal" { 12 } else { 14 };
    if matches!(raw, "university" | "college") {
        // From 10 where the campus is 80 pixels across, else from 13.
        min = if g == Geom::Polygon { super::water_name::zoom_for_size(shape.area_world, 80.0).clamp(10, 13) } else { 13 };
    }
    let mut p = Props::new().with("class", c);
    if let Some(s) = subclass {
        p.set("subclass", s, 0);
    }
    if let Some(l) = v(t, "layer").and_then(|l| l.trim().parse::<i64>().ok()).filter(|l| *l != 0) {
        p.set("layer", l, 0);
    }
    if let Some(l) = v(t, "level").and_then(|l| l.trim().parse::<i64>().ok()) {
        p.set("level", l, 0);
    }
    if truthy(t, "indoor") {
        p.set("indoor", 1i64, 0);
    }
    match &name {
        Some(n) if v(t, "name") != Some(n.as_str()) => {
            let mut t2: Vec<(&str, &str)> = t.iter().filter(|(k, _)| *k != "name").copied().collect();
            t2.push(("name", n.as_str()));
            names(&mut p, &t2);
        }
        _ => names(&mut p, t),
    }
    p.set("_sort", -(class_rank(c) + if name.is_none() { 2000 } else { 0 }), 0);
    let draw = if g == Geom::Point { Draw::Point } else { Draw::CentroidIfConvex };
    out.push((Class { layer: layer("poi"), props: p, min, max: u8::MAX, min_px: None }, draw));
}
