//! `landcover` (`layers/Landcover.java`): Daylight's land cover classes up to zoom 7, and
//! Antarctica's glaciers from Natural Earth (see [`super::natural_earth`]).

use super::{ONE_PX, class};
use crate::vector::props::Props;
use crate::vector::schema::{Draw, Made};

/// What a polygon of Daylight's land cover (its `class`) gives.
pub fn daylight(t: &[(&str, &str)]) -> Made {
    let Some(c) = super::v(t, "class") else { return vec![] };
    let kind = match c {
        "urban" => "urban_area",
        "crop" => "farmland",
        "grass" => "grassland",
        "trees" => "forest",
        "snow" => "glacier",
        "shrub" => "scrub",
        other => other,
    };
    // Planetiler's sort key: barren first, then snow, crop, shrub, grass, trees.
    let sort = match c {
        "barren" => 0,
        "snow" => 1,
        "crop" => 2,
        "shrub" => 3,
        "grass" => 4,
        "trees" => 5,
        _ => 6,
    };
    let p = Props::new().with("kind", kind).with("_sort", -(sort as i64));
    vec![(class("landcover", p, 0, 7, &ONE_PX), Draw::Polygon)]
}
