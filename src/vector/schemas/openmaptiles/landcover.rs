//! `landcover`: natural and semi-natural land (wood, grass, farmland, sand, rock, ice, wetland).

use super::util::is;
use super::{Geom, layer};
use crate::vector::props::Props;
use crate::vector::schema::{Class, Draw, Made};

/// Smallest polygons by zoom: 2 pixels up to 9, 4 at 10, 8 from 11 to 13.
static MIN_PX: [(u8, f64); 3] = [(9, 2.0), (10, 4.0), (13, 8.0)];

/// The class of a subclass.
pub fn class(subclass: &str) -> Option<&'static str> {
    Some(match subclass {
        "farmland" | "farm" | "orchard" | "vineyard" | "plant_nursery" => "farmland",
        "glacier" | "ice_shelf" => "ice",
        "wood" | "forest" => "wood",
        "bare_rock" | "scree" => "rock",
        "fell" | "flowerbed" | "grassland" | "heath" | "scrub" | "shrubbery" | "tundra" | "grass" | "meadow" | "allotments" | "park"
        | "village_green" | "recreation_ground" | "garden" | "golf_course" => "grass",
        "wetland" | "bog" | "swamp" | "wet_meadow" | "marsh" | "reedbed" | "saltern" | "tidalflat" | "saltmarsh" | "mangrove" => "wetland",
        "beach" | "sand" | "dune" => "sand",
        _ => return None,
    })
}

/// The tag that puts a polygon in the layer: its value is the subclass.
fn subclass<'a>(t: &[(&'a str, &'a str)]) -> Option<&'a str> {
    is(t, "landuse", &["allotments", "farm", "farmland", "orchard", "flowerbed", "plant_nursery", "vineyard", "grass", "grassland", "meadow", "forest", "village_green", "recreation_ground"])
        .or_else(|| {
            is(t, "natural", &["wood", "wetland", "fell", "grassland", "heath", "scrub", "shrubbery", "tundra", "glacier", "bare_rock", "scree", "beach", "sand", "dune"])
        })
        .or_else(|| is(t, "leisure", &["park", "garden", "golf_course"]))
        .or_else(|| is(t, "wetland", &["bog", "swamp", "wet_meadow", "marsh", "reedbed", "saltern", "tidalflat", "saltmarsh", "mangrove"]))
}

pub(super) fn make(t: &[(&str, &str)], g: Geom, out: &mut Made) {
    if g != Geom::Polygon {
        return;
    }
    let Some(sub) = subclass(t) else { return };
    let Some(c) = class(sub) else { return };
    let p = Props::new().with("class", c).with("subclass", sub);
    out.push((Class { layer: layer("landcover"), props: p, min: 7, max: u8::MAX, min_px: Some(&MIN_PX) }, Draw::Polygon));
}
