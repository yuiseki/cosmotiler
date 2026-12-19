//! What the Protomaps basemap draws from Natural Earth below zoom 6: land (`earth`), oceans and
//! lakes (`water`), Antarctica's glaciers (`landcover`) and country and region boundaries
//! (`boundaries`), from the `processNe` of its layers.

use super::{ANY_SIZE, ONE_PX, class};
use crate::vector::geom::{Geom, centroid};
use crate::vector::props::Props;
use crate::vector::schema::{Draw, Made};

/// The tables read.
pub const TABLES: [&str; 11] = [
    "ne_50m_land",
    "ne_10m_land",
    "ne_10m_glaciated_areas",
    "ne_10m_admin_0_boundary_lines_land",
    "ne_10m_admin_0_boundary_lines_map_units",
    "ne_10m_admin_0_boundary_lines_disputed_areas",
    "ne_10m_admin_1_states_provinces_lines",
    "ne_50m_ocean",
    "ne_50m_lakes",
    "ne_10m_ocean",
    "ne_10m_lakes",
];

fn get<'a>(t: &[(&'a str, &'a str)], k: &str) -> Option<&'a str> {
    t.iter().find(|(key, _)| *key == k).map(|(_, v)| *v)
}

/// A boundary's (kind, admin level, disputed) by its `featurecla`.
fn boundary(featurecla: &str) -> Option<(&'static str, i64, bool)> {
    Some(match featurecla {
        "Disputed (please verify)" | "Indefinite (please verify)" | "Indeterminant frontier" | "Line of control (please verify)" => ("country", 2, true),
        "International boundary (verify)" => ("country", 2, false),
        "Lease limit" => ("lease_limit", 3, false),
        "Overlay limit" => ("overlay_limit", 3, false),
        "Unrecognized" => ("unrecognized_country", 2, false),
        "Map unit boundary" => ("map_unit", 3, false),
        "Breakaway" | "Claim boundary" | "Elusive frontier" | "Reference line" => ("unrecognized_country", 3, false),
        "Admin-1 region boundary" => ("macroregion", 3, false),
        "Admin-1 boundary" | "Admin-1 statistical boundary" | "Admin-1 statistical meta bounds" | "1st Order Admin Lines" => ("region", 4, false),
        "Unrecognized Admin-1 region boundary" => ("unrecognized_macroregion", 4, false),
        "Unrecognized Admin-1 boundary" | "Unrecognized Admin-1 statistical boundary" | "Unrecognized Admin-1 statistical meta bounds" => {
            ("unrecognized_region", 4, false)
        }
        _ => return None,
    })
}

/// What a record of a table gives.
pub fn draw(table: &str, t: &[(&str, &str)], geom: &[Geom]) -> Made {
    let area = geom.iter().any(|g| matches!(g, Geom::Area(_)));
    let line = geom.iter().any(|g| matches!(g, Geom::Line(_)));
    let min_zoom = get(t, "min_zoom").and_then(|z| z.trim().parse::<f64>().ok());
    match table {
        "ne_50m_land" | "ne_10m_land" => {
            let (min, max) = if table == "ne_50m_land" { (0, 4) } else { (5, 5) };
            vec![(class("earth", Props::new().with("kind", "earth"), min, max, &ONE_PX), Draw::Polygon)]
        }
        "ne_10m_glaciated_areas" => {
            let polys: Vec<_> = geom.iter().filter_map(|g| if let Geom::Area(ps) = g { Some(ps.clone()) } else { None }).flatten().collect();
            if polys.is_empty() {
                return vec![];
            }
            let lat = centroid(&polys)[1].clamp(-85.051_128_78, 85.051_128_78).to_radians();
            let y = 0.5 - (std::f64::consts::FRAC_PI_4 + lat / 2.0).tan().ln() / (2.0 * std::f64::consts::PI);
            if y <= 0.7 {
                return vec![];
            }
            vec![(class("landcover", Props::new().with("kind", "glacier"), 0, 7, &ONE_PX), Draw::Polygon)]
        }
        "ne_10m_admin_0_boundary_lines_land"
        | "ne_10m_admin_0_boundary_lines_map_units"
        | "ne_10m_admin_0_boundary_lines_disputed_areas"
        | "ne_10m_admin_1_states_provinces_lines" => {
            let (Some((kind, level, disputed)), Some(z), true) = (get(t, "featurecla").and_then(boundary), min_zoom, line) else { return vec![] };
            let sort_rank = 289 - disputed as i64;
            let mut p = Props::new().with("kind", kind).with("kind_detail", level).with("sort_rank", sort_rank);
            if disputed {
                p.set("disputed", true, 0);
            }
            if let Some(b) = get(t, "brk_a3") {
                p.set("brk_a3", b, 0);
            }
            let min = (z - 1.0) as i64;
            if min > 5 {
                return vec![];
            }
            vec![(class("boundaries", p, min.max(0) as u8, 5, &ANY_SIZE), Draw::Line)]
        }
        "ne_50m_ocean" | "ne_50m_lakes" | "ne_10m_ocean" | "ne_10m_lakes" => {
            let kind = match get(t, "featurecla") {
                Some("Ocean") => "ocean",
                Some("Playa") => "playa",
                Some("Reservoir" | "Lake" | "Alkaline Lake") => "lake",
                _ => return vec![],
            };
            let (Some(z), true) = (min_zoom, area) else { return vec![] };
            let (theme_min, theme_max) = if table.contains("_50m_") { (0, 4) } else { (5, 5) };
            let min = theme_min.max(z.round() as i64);
            if min > theme_max {
                return vec![];
            }
            let p = Props::new().with("kind", kind).with("sort_rank", 200i64);
            vec![(class("water", p, min as u8, theme_max as u8, &ONE_PX), Draw::Polygon)]
        }
        _ => vec![],
    }
}
