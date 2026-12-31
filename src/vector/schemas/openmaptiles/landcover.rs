//! `landcover`: natural and semi-natural land (wood, grass, farmland, sand, rock, ice, wetland).

use super::{Geom, L_LANDCOVER};
use crate::vector::polymerge;
use crate::vector::props::{Props, TileProps};
use crate::vector::schema::{Class, Draw, FewPoints, Made};
use crate::vector::tiler::TileFeature;

/// Smallest polygons by zoom: 2 pixels up to 9, 4 at 10, 8 from 11 to 13.
static MIN_PX: [(u8, f64); 3] = [(9, 2.0), (10, 4.0), (13, 8.0)];

/// The class of a subclass.
pub fn class(subclass: &str) -> Option<&'static str> {
    Some(match subclass {
        "farmland" | "farm" | "orchard" | "vineyard" | "plant_nursery" => "farmland",
        "glacier" | "ice_shelf" => "ice",
        "wood" | "forest" => "wood",
        "bare_rock" | "scree" => "rock",
        "fell" | "flowerbed" | "grassland" | "heath" | "scrub" | "shrubbery" | "tundra" | "grass" | "meadow" | "allotments" | "park" | "village_green" | "recreation_ground"
        | "garden" | "golf_course" => "grass",
        "wetland" | "bog" | "swamp" | "wet_meadow" | "marsh" | "reedbed" | "saltern" | "tidalflat" | "saltmarsh" | "mangrove" => "wetland",
        "beach" | "sand" | "dune" => "sand",
        _ => return None,
    })
}

/// The tag that puts a polygon in the layer: its value is the subclass (1-pass scan with exact
/// OpenMapTiles priority: landuse -> natural -> leisure -> wetland).
fn subclass<'a>(t: &[(&'a str, &'a str)]) -> Option<&'a str> {
    let mut nat: Option<&'a str> = None;
    let mut lei: Option<&'a str> = None;
    let mut wet: Option<&'a str> = None;
    for &(k, val) in t {
        match k {
            "landuse" => {
                if matches!(
                    val,
                    "allotments"
                        | "farm"
                        | "farmland"
                        | "orchard"
                        | "flowerbed"
                        | "plant_nursery"
                        | "vineyard"
                        | "grass"
                        | "grassland"
                        | "meadow"
                        | "forest"
                        | "village_green"
                        | "recreation_ground"
                ) {
                    return Some(val);
                }
            }
            "natural" => {
                if nat.is_none()
                    && matches!(
                        val,
                        "wood" | "wetland" | "fell" | "grassland" | "heath" | "scrub" | "shrubbery" | "tundra" | "glacier" | "bare_rock" | "scree" | "beach" | "sand" | "dune"
                    )
                {
                    nat = Some(val);
                }
            }
            "leisure" => {
                if lei.is_none() && matches!(val, "park" | "garden" | "golf_course") {
                    lei = Some(val);
                }
            }
            "wetland" => {
                if wet.is_none() && matches!(val, "bog" | "swamp" | "wet_meadow" | "marsh" | "reedbed" | "saltern" | "tidalflat" | "saltmarsh" | "mangrove") {
                    wet = Some(val);
                }
            }
            _ => {}
        }
    }
    nat.or(lei).or(wet)
}

pub(super) fn make(t: &[(&str, &str)], g: Geom, out: &mut Made) {
    if g != Geom::Polygon {
        return;
    }
    let Some(sub) = subclass(t) else { return };
    let Some(c) = class(sub) else { return };
    let p = Props::new().with("class", c).with("subclass", sub);
    out.push((Class { layer: L_LANDCOVER, props: p, min: 7, max: u8::MAX, min_px: Some(&MIN_PX) }, Draw::Polygon));
}

/// The attribute of wood whose outline has few points at a zoom; it is not written.
const FEW_POINTS: &str = "_few_points";

fn is_wood(p: &Props) -> bool {
    matches!(p.str("subclass"), Some("wood" | "forest"))
}

/// Wood and forest are told apart by whether their outline has fewer than 300 points, once
/// simplified as Planetiler does for land cover (0.25 pixels up to zoom 10, 0.1 above),
/// at the zooms where [`tile`] merges by it.
pub(super) fn few_points(p: &Props) -> Option<FewPoints> {
    is_wood(p).then(|| FewPoints { below: 300, min: 8, max: 13, tolerance_px: |z| if z <= 10 { 0.25 } else { 0.1 }, props: p.clone().with(FEW_POINTS, 1i64) })
}

/// Whether [`tile`] leaves a polygon of these properties alone at `zoom`.
pub(super) fn keeps_apart(zoom: u8, p: &Props) -> bool {
    match zoom {
        7 => false,
        8 | 9 => !is_wood(p),
        10..=13 => p.get(FEW_POINTS).is_none(),
        _ => true,
    }
}

/// Land cover of a tile from zoom 7 to 13, as Planetiler's `Landcover.postProcess`: polygons of
/// the same class and subclass that overlap merged, and what is left under 4 square pixels
/// dropped. At zoom 7 all of them; at zooms 8 and 9 wood and forest, those of few points and the
/// others each together; from zoom 10 wood and forest of few points only.
pub(super) fn tile(zoom: u8, features: Vec<TileFeature>, props: &mut TileProps<'_>) -> Vec<TileFeature> {
    if !(7..=13).contains(&zoom) {
        return features;
    }
    let me = L_LANDCOVER;
    let which = |f: &TileFeature| !keeps_apart(zoom, props.get(f.props));
    let mut fs = polymerge::merge_layer(features, me, which, 4.0, 0.0, 0.0, 0.0);
    if zoom >= 8 {
        // The class's own properties back in place of those that told wood of few points apart.
        let mut own: Vec<(u32, u32)> = vec![];
        for f in fs.iter_mut().filter(|f| f.layer == me) {
            if props.get(f.props).get(FEW_POINTS).is_none() {
                continue;
            }
            f.props = match own.iter().find(|(from, _)| *from == f.props) {
                Some(&(_, to)) => to,
                None => {
                    let mut p = props.get(f.props).clone();
                    p.attrs.retain(|a| a.key != FEW_POINTS);
                    let to = props.add(p);
                    own.push((f.props, to));
                    to
                }
            };
        }
    }
    fs
}
