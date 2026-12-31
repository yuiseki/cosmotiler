//! `place`: continents, countries, states, cities down to neighbourhoods, islands, and the labels
//! of aboriginal lands.
//!
//! Planetiler ranks countries, states and major cities by Natural Earth, which is not read here
//! yet: countries get rank 6, states are left out (it keeps only those in Natural Earth), cities
//! have no rank and are thinned by the label grid.

use super::natural_earth::Index;
use super::util::{is, names, v};
use super::{Geom, layer};
use crate::vector::props::Props;
use crate::vector::schema::{Class, Draw, Made, Shape};

/// A rank from an area in Web Mercator (the world 1 by 1): 1 for the largest.
fn area_rank(area_world: f64) -> i64 {
    let world = |m2: f64| (m2.sqrt() / 40_075_016.685_578_49).powi(2);
    [(1e6, 6), (15e6, 5), (40e6, 4), (160e6, 3), (640e6, 2)].iter().find(|(m2, _)| area_world <= world(*m2)).map_or(1, |(_, r)| *r)
}

/// The order of place types (city first).
fn type_order(place: &str) -> i64 {
    match place {
        "city" => 0,
        "town" => 1,
        "village" => 2,
        "hamlet" => 3,
        "suburb" => 4,
        "quarter" => 5,
        "neighbourhood" => 6,
        "isolated_dwelling" => 7,
        _ => 8,
    }
}

fn point(t: &[(&str, &str)], p: Props, min: u8, max: u8) -> (Class, Draw) {
    let _ = t;
    (Class { layer: layer("place"), props: p, min, max, min_px: None }, Draw::Point)
}

pub(super) fn make(t: &[(&str, &str)], g: Geom, shape: Shape, ne: &Index, out: &mut Made) {
    let named = v(t, "name").is_some();
    match g {
        Geom::Point if named => {
            let place = v(t, "place");
            let mut p = Props::new();
            names(&mut p, t);
            match place {
                Some("continent") => {
                    p.set("class", "continent", 0);
                    p.set("rank", 1i64, 0);
                    out.push(point(t, p, 0, 3));
                }
                Some("country") => {
                    let Some(iso) = v(t, "country_code_iso3166_1_alpha_2").or_else(|| v(t, "ISO3166-1:alpha2")).or_else(|| v(t, "ISO3166-1")) else { return };
                    // Rank 6 unless Natural Earth's country there says lower.
                    let rank = shape.at.and_then(|at| ne.country(at)).map_or(7, |c| c.rank).clamp(1, 6);
                    p.set("iso_a2", iso, 0);
                    p.set("class", "country", 0);
                    p.set("rank", rank, 0);
                    out.push(point(t, p, (rank - 1) as u8, u8::MAX));
                }
                // Only states Natural Earth has (with its rank), to keep spurious ones out.
                Some(pl @ ("state" | "province")) => {
                    let Some(state) = shape.at.and_then(|at| ne.state(at)) else { return };
                    let rank = state.rank.clamp(1, 6);
                    p.set("class", pl, 0);
                    p.set("rank", rank, 0);
                    p.set("_sort", -rank, 0);
                    out.push(point(t, p, 2, u8::MAX));
                }
                Some("island") => {
                    p.set("class", "island", 0);
                    p.set("rank", 7i64, 0);
                    out.push(point(t, p, 12, u8::MAX));
                }
                Some(pl @ ("city" | "town" | "village" | "hamlet" | "borough" | "suburb" | "quarter" | "neighbourhood" | "isolated_dwelling")) => {
                    let ty = type_order(pl);
                    // Cities, towns and villages Natural Earth has nearby by the same name are
                    // ranked by it, and shown from lower zooms.
                    let rank = if matches!(pl, "city" | "town" | "village") { shape.at.and_then(|at| ne.city_rank(at, t)) } else { None };
                    let min = if rank == Some(1) {
                        2
                    } else if let Some(r) = rank.filter(|r| *r <= 8) {
                        (r - 1).max(3) as u8
                    } else if ty <= 1 {
                        7
                    } else if ty <= 2 {
                        8
                    } else if ty <= 4 {
                        11
                    } else {
                        14
                    };
                    p.set("class", pl, 0);
                    if let Some(c) = match v(t, "capital") {
                        Some("2" | "yes") => Some(2i64),
                        Some("3") => Some(3),
                        Some("4") => Some(4),
                        Some("5") => Some(5),
                        Some("6") => Some(6),
                        _ => None,
                    } {
                        p.set("capital", c, 0);
                    }
                    let population = v(t, "population").and_then(|x| x.trim().parse::<i64>().ok()).unwrap_or(0);
                    let name_len = v(t, "name").map_or(0, |n| n.encode_utf16().count() as i64).min(31);
                    // Rank (none, last), place type, population (more first), shorter names first.
                    if let Some(r) = rank {
                        p.set("rank", r, 0);
                    }
                    let sort = -((rank.unwrap_or(15).clamp(0, 15) << 50) + (ty << 45)) + ((population.max(1) as f64).log2() * 1000.0) as i64 * 64 - name_len;
                    p.set("_sort", sort, 0);
                    p.set("_grid", true, 0);
                    out.push(point(t, p, min, u8::MAX));
                }
                _ => {}
            }
        }
        Geom::Polygon if named => {
            if is(t, "place", &["island"]).is_some() {
                let rank = area_rank(shape.area_world);
                let min = if rank <= 3 {
                    8
                } else if rank <= 4 {
                    9
                } else {
                    10
                };
                let mut p = Props::new();
                names(&mut p, t);
                p.set("class", "island", 0);
                p.set("rank", rank, 0);
                out.push((Class { layer: layer("place"), props: p, min, max: u8::MAX, min_px: None }, Draw::PointOnSurface));
            }
            if is(t, "boundary", &["aboriginal_lands"]).is_some() && v(t, "type") == Some("boundary") {
                let rank = area_rank(shape.area_world);
                let mut p = Props::new();
                names(&mut p, t);
                p.set("class", "aboriginal_lands", 0);
                p.set("rank", rank, 0);
                let min = if rank <= 4 { (rank + 5) as u8 } else { 10 };
                out.push((Class { layer: layer("place"), props: p, min, max: u8::MAX, min_px: None }, Draw::PointOnSurface));
            }
        }
        _ => {}
    }
}

/// Cities are thinned on a 128-pixel grid up to zoom 12 (4 a cell to 8, 8 at 9, 12 at 10, 14 at
/// 11 and 12), and ranked 11, 12, ... in their cell.
pub(super) fn grid_limit(zoom: u8) -> Option<usize> {
    match zoom {
        0..=8 => Some(4),
        9 => Some(8),
        10 => Some(12),
        11..=12 => Some(14),
        _ => None,
    }
}
