//! `places` (`layers/Places.java`): named place nodes, their zooms by kind and population and,
//! for those in `places.csv` (Protomaps; from Tilezen for countries, from Natural Earth for
//! regions and localities), by their Wikidata item; thinned in a grid of each tile.

use std::collections::HashMap;
use std::sync::OnceLock;

use super::country::Countries;
use super::names::{set_names, set_refs};
use super::{ONE_PX, class, layer, v};
use crate::vector::props::{Props, TileProps};
use crate::vector::schema::{Draw, Made, Shape};
use crate::vector::sources::overture::{Part, Record, as_f64, as_str, child, entries};
use crate::vector::tiler::TileFeature;

const POP_BREAKS: [i64; 18] =
    [0, 200, 1000, 2000, 5000, 10000, 20000, 50000, 100000, 200000, 500000, 1000000, 5000000, 10000000, 20000000, 50000000, 100000000, 1000000000];

/// The countries whose states and provinces are places.
const REGION_COUNTRIES: [&str; 6] = ["US", "CA", "BR", "IN", "CN", "AU"];

/// (min zoom, max zoom, population rank) of a Wikidata item, from `places.csv`.
fn wikidata(q: &str) -> Option<(i64, i64, i64)> {
    static T: OnceLock<HashMap<&'static str, (i64, i64, i64)>> = OnceLock::new();
    T.get_or_init(|| {
        include_str!("places.csv")
            .lines()
            .skip(1)
            .filter_map(|l| {
                let c: Vec<&str> = l.split(',').collect();
                Some((*c.first()?, (c.get(1)?.trim().parse().ok()?, c.get(2)?.trim().parse().ok()?, c.get(3)?.trim().parse().ok()?)))
            })
            .collect()
    })
    .get(q)
    .copied()
}

/// Matcher's integer from a tag: its digits, none if it has none.
pub fn digits(s: Option<&str>) -> Option<i64> {
    let d: String = s?.chars().filter(char::is_ascii_digit).collect();
    if d.is_empty() { None } else { d.parse().ok() }
}

/// Planetiler's `SortKey`: the key's value from the bottom of its range.
fn sort_key(min_zoom: i64, kind_rank: i64, population: i64, name: &str) -> i64 {
    let a = (min_zoom * 10).clamp(0, 150);
    let b = kind_rank.clamp(0, 12);
    let v = if population <= 0 { 4e7 } else { (4e7 / population as f64).clamp(1.0, 4e7) };
    let c = (((v.ln() / 4e7f64.ln()) * 65.0).floor() as i64).min(64);
    let d = (name.encode_utf16().count() as i64).clamp(0, 31);
    (((a * 13 + b) * 65 + c) * 32 + d) - (1 << 21)
}

/// (min zoom, max zoom, kind rank) of a place.
fn zooms(kind: &str, detail: &str, country: Option<&str>, population: i64, has_fallback: bool) -> (i64, i64, i64) {
    // The zoom rules, the last that matches giving each value.
    let (mut min, mut max, mut kind_rank) = (12, 15, 99);
    match kind {
        "country" => (kind_rank, min, max) = (0, 5, 8),
        "region" => {
            (min, max) = (8, 11);
            if country.is_some_and(|c| REGION_COUNTRIES.contains(&c)) {
                kind_rank = 1;
            }
        }
        "locality" => {
            (kind_rank, min, max) = (4, 11, 15);
            if has_fallback {
                min = 12;
            }
            match detail {
                "city" => (kind_rank, min) = (2, if has_fallback { 8 } else { 7 }),
                "town" => (kind_rank, min) = (2, if has_fallback { 9 } else { 7 }),
                "village" => (kind_rank, min) = (3, if population >= 2000 { 11 } else { 10 }),
                _ => {}
            }
        }
        "macrohood" => (kind_rank, min) = (10, 10),
        "neighbourhood" => (kind_rank, min) = (if detail == "suburb" { 9 } else { 11 }, 12),
        _ => {}
    }
    (min, max, kind_rank)
}

/// (min zoom, max zoom, population rank), those of its Wikidata item first.
fn ranked(kind: &str, wd: Option<&str>, population: i64, mut min: i64, mut max: i64) -> (i64, i64, i64) {
    let mut rank = POP_BREAKS.iter().rposition(|b| population >= *b).map_or(0, |i| i as i64 + 1);
    if let Some((wmin, wmax, wrank)) = wd.and_then(wikidata) {
        if kind == "country" || kind == "region" {
            (min, max) = (wmin, wmax);
        }
        if kind == "locality" {
            min = wmin;
            rank = wrank;
        }
    }
    (min, max, rank)
}

/// A division of Overture Maps: countries, regions, localities and what they are made of; not
/// the levels between, which OpenStreetMap has no places for either. Unlike a node, one whose
/// population is not known keeps 0.
pub fn overture(r: &Record<'_>, name: &str) -> Option<Part> {
    let country = r.str("country");
    let (kind, detail) = match (r.str("subtype")?, r.str("class")) {
        ("country", _) => ("country", "country"),
        ("dependency", _) => ("country", "dependency"),
        ("region", _) if country.is_some_and(|c| REGION_COUNTRIES.contains(&c)) => ("region", "region"),
        ("locality", class) => ("locality", class.unwrap_or("locality")),
        ("macrohood", _) => ("macrohood", ""),
        ("neighborhood" | "microhood", _) => ("neighbourhood", "neighbourhood"),
        _ => return None,
    };
    let population = r.get("population").and_then(as_f64).map_or(0, |p| p as i64);
    let (min, max, kind_rank) = zooms(kind, detail, country, population, population <= 0);
    let wd = r.str("wikidata");
    let (min, max, rank) = ranked(kind, wd, population, min, max);
    let key = sort_key(min, kind_rank, population, name);
    let mut p = Props::new()
        .with("kind", kind)
        .with("kind_detail", detail)
        .with("min_zoom", min + 1)
        .with("population", population)
        .with("population_rank", rank)
        .with("sort_key", key)
        .with("_sort", -key)
        .with("_grid", true);
    if let Some(w) = wd {
        p.set("wikidata", w, 0);
    }
    let common: Vec<(String, &str)> = r
        .get("names")
        .and_then(|n| child(n, "common"))
        .map(|c| entries(c).filter_map(|(l, n)| Some((format!("name:{}", as_str(l)?), as_str(n)?))).collect())
        .unwrap_or_default();
    let names: Vec<(&str, &str)> = std::iter::once(("name", name)).chain(common.iter().map(|(k, n)| (k.as_str(), *n))).collect();
    set_names(&mut p, &names, 0);
    Some((class("places", p, min.clamp(0, 15) as u8, max.clamp(0, 15) as u8, &ONE_PX), None))
}

pub fn make(t: &[(&str, &str)], s: Shape, out: &mut Made) {
    if !s.point {
        return;
    }
    let (Some(place), Some(name)) = (v(t, "place"), v(t, "name")) else { return };
    let country = s.at.and_then(|p| Countries::shipped().code(p));
    let mut kind = None;
    let mut detail = "";
    let mut fallback = 0;
    let population = digits(v(t, "population")).unwrap_or(0);
    match place {
        "country" => kind = Some("country"),
        "state" | "province" if country.is_some_and(|c| REGION_COUNTRIES.contains(&c)) => kind = Some("region"),
        "city" => (kind, detail, fallback) = (Some("locality"), "city", 5000),
        "town" => (kind, detail, fallback) = (Some("locality"), "town", 10000),
        "neighbourhood" => kind = Some("neighbourhood"),
        "suburb" => (kind, detail) = (Some("neighbourhood"), "suburb"),
        "quarter" => kind = Some("macrohood"),
        "village" => (kind, detail, fallback) = (Some("locality"), "village", 2000),
        "locality" | "allotments" => (kind, fallback) = (Some("locality"), 1000),
        "hamlet" => (kind, fallback) = (Some("locality"), 200),
        "isolated_dwelling" => (kind, fallback) = (Some("locality"), 100),
        "farm" => (kind, fallback) = (Some("locality"), 50),
        _ => {}
    }
    let Some(kind) = kind else { return };
    if v(t, "population").is_some() {
        fallback = 0;
    }
    let has_fallback = fallback > 0;
    let (min, max, kind_rank) = zooms(kind, detail, country, population, has_fallback);
    let population = if population == 0 && has_fallback { fallback } else { population };
    let wd = v(t, "wikidata");
    let (min, max, rank) = ranked(kind, wd, population, min, max);
    let mut p = Props::new()
        .with("kind", kind)
        .with("kind_detail", place)
        .with("min_zoom", min + 1)
        .with("population", population)
        .with("population_rank", rank);
    if let Some(c) = v(t, "capital") {
        p.set("capital", c, 0);
    }
    if let Some(w) = wd {
        p.set("wikidata", w, 0);
    }
    let key = sort_key(min, kind_rank, population, name);
    p.set("sort_key", key, 0);
    p.set("_sort", -key, 0);
    p.set("_grid", true, 0);
    set_names(&mut p, t, 0);
    set_refs(&mut p, t, 0);
    out.push((class("places", p, min.clamp(0, 15) as u8, max.clamp(0, 15) as u8, &ONE_PX), Draw::Point));
}

/// Places in a grid of 24 pixels up to zoom 14 and 16 at 15: one per cell up to 11, two up to 14,
/// three at 15, those with the lowest sort key first.
pub fn tile(zoom: u8, features: Vec<TileFeature>, props: &mut TileProps<'_>) -> Vec<TileFeature> {
    let (px, limit) = match zoom {
        ..=11 => (24.0, 1),
        12..=14 => (24.0, 2),
        15 => (16.0, 3),
        _ => return features,
    };
    crate::vector::schemas::openmaptiles::util::label_grid_of(features, props, layer("places"), px, Some(limit), None, false)
}
