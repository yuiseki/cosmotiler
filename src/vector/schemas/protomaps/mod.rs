//! The Protomaps basemap schema (<https://docs.protomaps.com/basemaps/layers>, version 4.15.2 of
//! `protomaps/basemaps`): 10 layers.
//!
//! Written in Rust from the Protomaps basemap's Planetiler profile (`tiles/src/main/java`,
//! BSD-3-Clause, Copyright 2019-2023 Protomaps LLC, Kelso Cartography; its tile schema adapted
//! from Tilezen, MIT, Copyright (c) 2015-2018 Mapzen, (c) 2019 Linux Foundation), and measured
//! against the tiles that profile makes of the same extract (vt-optimizer's `layer-stats`). One
//! module per layer.
//!
//! Sources besides OpenStreetMap: Natural Earth below zoom 6, Daylight land cover below zoom 8,
//! and Wikidata's QRank to bring some POIs forward. Land and sea at zoom 6 and above are the
//! planet's water polygons and what they leave of the extract's box (`--water-polygons`; the
//! Protomaps basemap reads water and land polygons from osmdata.openstreetmap.de), or without
//! them are made from the extract's coastlines.
//!
//! Each kind of feature has the profile's buffer around the tile ([`buffer_px`]), and the layers
//! are post-processed as the profile's `postProcess` does ([`Schema::tile`]).
//!
//! Overture Maps is read too, in place of OpenStreetMap, land cover and water polygons, by the
//! rules the profile has for it ([`overture`]).
//!
//! Not here: the `pgf:` encodings of Devanagari names, and the
//! `ref:*` attributes of places (any key that starts with `ref:`, where attribute keys here are
//! a fixed table; `ref` itself is written).

mod boundaries;
mod buildings;
pub mod country;
mod earth;
mod landcover;
mod landuse;
pub mod names;
pub mod natural_earth;
mod overture;
mod places;
mod pois;
mod roads;
mod scripts;
mod water;

use std::sync::OnceLock;

use crate::vector::props::{Props, TileProps};
use crate::vector::schema::{Class, Drawn, Made, Member, Schema, Shape, planetiler_tolerance_px};
use crate::vector::sources::qrank::QRank;
use crate::vector::linemerge::LineMerge;
use crate::vector::tiler::{TileFeature, TileGeom};

/// The Protomaps basemap's layers, in the order of its profile.
pub const LAYERS: [&str; 10] = ["boundaries", "buildings", "landuse", "landcover", "places", "pois", "roads", "transit", "water", "earth"];

/// The number of a layer in [`LAYERS`].
pub fn layer(name: &str) -> u8 {
    LAYERS.iter().position(|l| *l == name).unwrap_or_else(|| panic!("no Protomaps layer {name:?}")) as u8
}

/// The value of a tag, an empty one counting as none (Planetiler's `hasTag`).
pub fn v<'a>(t: &[(&'a str, &'a str)], k: &str) -> Option<&'a str> {
    t.iter().find(|(key, _)| *key == k).map(|(_, x)| *x).filter(|s| !s.is_empty())
}

/// Whether the tag is one of `vals`.
pub fn is(t: &[(&str, &str)], k: &str, vals: &[&str]) -> bool {
    v(t, k).is_some_and(|x| vals.contains(&x))
}

/// Planetiler's `Parse.parseIntOrNull`: an integer, or a number with a fraction truncated.
pub fn parse_int(s: Option<&str>) -> Option<i64> {
    let s = s?.trim();
    s.parse::<i64>().ok().or_else(|| s.parse::<f64>().ok().filter(|f| f.is_finite()).map(|f| f as i64))
}

/// Planetiler's `Parse.parseDoubleOrNull`.
pub fn parse_double(s: Option<&str>) -> Option<f64> {
    s?.trim().parse::<f64>().ok().filter(|f| !f.is_nan())
}

/// Polygons at every size (Planetiler's `setMinPixelSize(0)`).
pub static ANY_SIZE: [(u8, f64); 1] = [(u8::MAX, 0.0)];
/// Planetiler's default: one pixel.
pub static ONE_PX: [(u8, f64); 1] = [(u8::MAX, 1.0)];
/// Two pixels.
pub static TWO_PX: [(u8, f64); 1] = [(u8::MAX, 2.0)];

/// A class of the layer, `max` 15 standing for the run's highest zoom (Protomaps' tiles end at 15).
pub fn class(layer_name: &str, props: Props, min: u8, max: u8, min_px: &'static [(u8, f64)]) -> Class {
    Class { layer: layer(layer_name), props, min, max: if max >= 15 { u8::MAX } else { max }, min_px: Some(min_px) }
}

/// What the layers read besides the object.
pub(crate) struct Ctx<'a> {
    pub qrank: Option<&'a QRank>,
}

/// 1-pass tag bitmask for fast per-layer skipping in [`each`].
const K_BUILDING: u32 = 1 << 0;
const K_ADDR_HN: u32 = 1 << 1;
const K_HIGHWAY: u32 = 1 << 2;
const K_RAILWAY: u32 = 1 << 3;
const K_AERIALWAY: u32 = 1 << 4;
const K_MAN_MADE: u32 = 1 << 5;
const K_ROUTE: u32 = 1 << 6;
const K_AEROWAY: u32 = 1 << 7;
const K_NATURAL: u32 = 1 << 8;
const K_WATERWAY: u32 = 1 << 9;
const K_AMENITY: u32 = 1 << 10;
const K_LEISURE: u32 = 1 << 11;
const K_LANDUSE: u32 = 1 << 12;
const K_PLACE: u32 = 1 << 13;
const K_TOURISM: u32 = 1 << 14;
const K_SHOP: u32 = 1 << 15;
const K_HISTORIC: u32 = 1 << 16;
const K_CRAFT: u32 = 1 << 17;
const K_ATTRACTION: u32 = 1 << 18;
const K_BOUNDARY: u32 = 1 << 19;
const K_AREA_AEROWAY: u32 = 1 << 20;
const K_NAME: u32 = 1 << 21;

const K_LANDUSE_ANY: u32 = K_AMENITY
    | K_LANDUSE
    | K_AEROWAY
    | K_LEISURE
    | K_MAN_MADE
    | K_NATURAL
    | K_HIGHWAY
    | K_WATERWAY
    | K_RAILWAY
    | K_TOURISM
    | K_AREA_AEROWAY
    | K_PLACE
    | K_BOUNDARY;
const K_POIS_ANY: u32 = K_AEROWAY
    | K_AMENITY
    | K_ATTRACTION
    | K_BOUNDARY
    | K_CRAFT
    | K_HIGHWAY
    | K_HISTORIC
    | K_LANDUSE
    | K_LEISURE
    | K_NATURAL
    | K_RAILWAY
    | K_SHOP
    | K_TOURISM;
const K_ROADS_ANY: u32 = K_HIGHWAY | K_RAILWAY | K_AERIALWAY | K_MAN_MADE | K_ROUTE | K_AEROWAY;
const K_WATER_ANY: u32 = K_NATURAL | K_WATERWAY | K_AMENITY | K_LEISURE | K_LANDUSE | K_PLACE;

#[inline]
fn tag_mask(t: &[(&str, &str)]) -> u32 {
    let mut m = 0u32;
    for &(k, val) in t {
        if val.is_empty() {
            continue;
        }
        m |= match k {
            "building" | "building:part" => K_BUILDING,
            "addr:housenumber" => K_ADDR_HN,
            "highway" => K_HIGHWAY,
            "railway" => K_RAILWAY,
            "aerialway" => K_AERIALWAY,
            "man_made" => K_MAN_MADE,
            "route" => K_ROUTE,
            "aeroway" => K_AEROWAY,
            "natural" => K_NATURAL,
            "waterway" => K_WATERWAY,
            "amenity" => K_AMENITY,
            "leisure" => K_LEISURE,
            "landuse" => K_LANDUSE,
            "place" => K_PLACE,
            "tourism" => K_TOURISM,
            "shop" => K_SHOP,
            "historic" => K_HISTORIC,
            "craft" => K_CRAFT,
            "attraction" => K_ATTRACTION,
            "boundary" => K_BOUNDARY,
            "area:aeroway" => K_AREA_AEROWAY,
            "name" => K_NAME,
            _ => 0,
        };
    }
    m
}

/// Every layer adds what it makes of an object: once for it, with what it can be (`s.point`,
/// `s.line`, `s.polygon`: Planetiler's `isPoint`, `canBeLine`, `canBePolygon`; a closed way may be
/// both of the last two).
fn each(t: &[(&str, &str)], s: Shape, rels: &[Member<'_>], cx: &Ctx<'_>, out: &mut Made) {
    if s.line && !rels.is_empty() {
        boundaries::make(t, s, rels, out);
    }
    let m = tag_mask(t);
    if m == 0 {
        return;
    }
    if (s.polygon && (m & K_BUILDING) != 0) || ((s.point || s.polygon) && (m & K_ADDR_HN) != 0) {
        buildings::make(t, s, out);
    }
    if s.polygon && (m & K_LANDUSE_ANY) != 0 {
        landuse::make(t, s, out);
    }
    if s.point && (m & (K_PLACE | K_NAME)) == (K_PLACE | K_NAME) {
        places::make(t, s, out);
    }
    if (s.point || (s.polygon && (m & K_NAME) != 0)) && (m & K_POIS_ANY) != 0 {
        pois::make(t, s, cx, out);
    }
    if s.line && (m & K_ROADS_ANY) != 0 {
        roads::make(t, s, rels, out);
    }
    if (m & K_WATER_ANY) != 0 {
        water::make(t, s, out);
    }
    if (s.line && !s.polygon && (m & K_NATURAL) != 0) || (s.polygon && (m & K_PLACE) != 0) {
        earth::make(t, s, out);
    }
}

/// The Protomaps basemap schema. It keeps QRank, read before the OpenStreetMap data.
/// The lines of a layer merged as Planetiler's `FeatureMerge.mergeLineStrings` merges them, one
/// feature for each set of properties (the tiler has already brought them together).
pub(crate) fn merge_lines(features: Vec<TileFeature>, layer_name: &str, opts: LineMerge) -> Vec<TileFeature> {
    crate::vector::linemerge::merge_layer(features, layer(layer_name), |_| Some(opts))
}

/// A ring's area in square pixels of a 256-pixel tile.
fn ring_px2(r: &[[i32; 2]]) -> f64 {
    let n = r.len();
    let twice: i64 = (0..n).map(|i| r[i][0] as i64 * r[(i + 1) % n][1] as i64 - r[(i + 1) % n][0] as i64 * r[i][1] as i64).sum();
    (twice as f64 / 2.0).abs() / 256.0
}

/// The box of rings, in square pixels.
fn box_px2<'a>(rings: impl Iterator<Item = &'a [[i32; 2]]>) -> f64 {
    let (mut x0, mut y0, mut x1, mut y1) = (i32::MAX, i32::MAX, i32::MIN, i32::MIN);
    for p in rings.flatten() {
        (x0, y0, x1, y1) = (x0.min(p[0]), y0.min(p[1]), x1.max(p[0]), y1.max(p[1]));
    }
    if x0 > x1 { 0.0 } else { (x1 - x0) as f64 * (y1 - y0) as f64 / 256.0 }
}

/// The polygons of a layer as Planetiler's `FeatureMerge.extractPolygons` keeps them after a
/// merge: those whose outer ring is larger than `min_area` square pixels, with the holes larger
/// than it (it compares holes with the same value).
pub fn filter_polygons(features: Vec<TileFeature>, layer_name: &str, min_area: f64) -> Vec<TileFeature> {
    keep_polygons(features, layer_name, |poly| {
        if ring_px2(&poly[0]) <= min_area {
            return None;
        }
        let mut p = vec![poly[0].clone()];
        p.extend(poly[1..].iter().filter(|h| ring_px2(h) > min_area).cloned());
        Some(p)
    })
}

/// The polygons of a layer merged as Planetiler's `FeatureMerge.mergeNearbyPolygons(items,
/// min_area, min_hole_area, min_dist, buffer)` merges them, one feature for each set of properties.
pub fn merge_polygons(features: Vec<TileFeature>, layer_name: &str, min_area: f64, min_hole_area: f64, min_dist: f64, buffer: f64) -> Vec<TileFeature> {
    crate::vector::polymerge::merge_layer(features, layer(layer_name), |_| true, min_area, min_hole_area, min_dist, buffer)
}

/// The features of a layer whose box is at least `min_area` square pixels, as Protomaps'
/// `Area.filterArea`.
pub fn filter_boxes(mut features: Vec<TileFeature>, layer_name: &str, min_area: f64) -> Vec<TileFeature> {
    let l = layer(layer_name);
    features.retain(|f| match &f.geom {
        TileGeom::Polygons(ps) if f.layer == l => box_px2(ps.iter().map(|p| p[0].as_slice())) >= min_area,
        _ => true,
    });
    features
}

/// The features of a layer that have the same properties brought together, where the tiler has
/// kept them apart.
fn bring_together(features: Vec<TileFeature>, layer_name: &str) -> Vec<TileFeature> {
    let l = layer(layer_name);
    crate::vector::tiler::merge_unless(features, |f| f.layer != l)
}

fn keep_polygons(features: Vec<TileFeature>, layer_name: &str, keep: impl Fn(&Vec<Vec<[i32; 2]>>) -> Option<Vec<Vec<[i32; 2]>>>) -> Vec<TileFeature> {
    let l = layer(layer_name);
    let mut out = Vec::with_capacity(features.len());
    for mut f in features {
        if f.layer == l
            && let TileGeom::Polygons(ps) = &f.geom
        {
            let kept: Vec<_> = ps.iter().filter_map(&keep).collect();
            if kept.is_empty() {
                continue;
            }
            f.geom = TileGeom::Polygons(kept);
        }
        out.push(f);
    }
    out
}

/// The buffer around a tile, in pixels of a 256-pixel tile, as the profile's `setBufferPixels`
/// gives it to each kind of feature (Planetiler's 4 where it names none): 8 for the polygons of
/// `water` and `earth`, 128 for the labels of waters, 24 for `places`, 8 for `pois`, and 8 for
/// the boundaries of Natural Earth, which are those up to zoom 5.
pub fn buffer_px(layer_id: u8, zoom: u8, drawn: Drawn) -> f64 {
    match (LAYERS[layer_id as usize], drawn) {
        ("water", Drawn::Polygon) | ("earth", Drawn::Polygon) | ("pois", _) => 8.0,
        ("water", Drawn::Point) => 128.0,
        ("places", _) => 24.0,
        ("boundaries", _) if zoom <= 5 => 8.0,
        _ => 4.0,
    }
}

pub struct Protomaps {
    qrank: OnceLock<QRank>,
}

impl Protomaps {
    pub const fn new() -> Protomaps {
        Protomaps { qrank: OnceLock::new() }
    }
    fn cx(&self) -> Ctx<'_> {
        Ctx { qrank: self.qrank.get() }
    }
}

impl Default for Protomaps {
    fn default() -> Self {
        Self::new()
    }
}

impl Schema for Protomaps {
    fn name(&self) -> &'static str {
        "protomaps"
    }
    fn layers(&self) -> &'static [&'static str] {
        &LAYERS
    }
    fn buffer_px(&self, layer: u8) -> f64 {
        buffer_px(layer, u8::MAX, Drawn::Polygon)
    }
    fn buffer_px_at(&self, layer: u8, zoom: u8) -> f64 {
        buffer_px(layer, zoom, Drawn::Polygon)
    }
    fn buffer_px_of(&self, layer: u8, zoom: u8, drawn: Drawn) -> f64 {
        buffer_px(layer, zoom, drawn)
    }
    fn node(&self, t: &[(&str, &str)]) -> Made {
        let mut out = vec![];
        each(t, Shape::point(), &[], &self.cx(), &mut out);
        out
    }
    fn node_at(&self, t: &[(&str, &str)], at: [f64; 2]) -> Made {
        let mut out = vec![];
        each(t, Shape { at: Some(at), ..Shape::point() }, &[], &self.cx(), &mut out);
        out
    }
    fn way(&self, t: &[(&str, &str)], shape: Shape) -> Made {
        self.way_in(t, shape, &[])
    }
    fn reads_members(&self, t: &[(&str, &str)]) -> bool {
        boundaries::reads(t) || roads::reads(t)
    }
    fn way_in(&self, t: &[(&str, &str)], shape: Shape, rels: &[Member<'_>]) -> Made {
        let mut out = vec![];
        if shape.line || shape.polygon {
            each(t, shape, rels, &self.cx(), &mut out);
        }
        out
    }
    fn relation(&self, t: &[(&str, &str)], shape: Shape) -> Made {
        let mut out = vec![];
        // Planetiler builds areas of these relations (OsmReader.isMultipolygon).
        if matches!(v(t, "type"), Some("multipolygon" | "boundary" | "land_area")) {
            each(t, Shape { line: false, point: false, ..shape }, &[], &self.cx(), &mut out);
        }
        out
    }
    fn reads_overture(&self) -> bool {
        true
    }
    fn overture_types(&self) -> Option<&'static [&'static str]> {
        Some(&overture::TYPES)
    }
    fn overture_columns(&self, kind: &str) -> Option<&'static [&'static str]> {
        overture::columns(kind)
    }
    fn overture_needs_size(&self) -> bool {
        false
    }
    fn overture_flat_specs(&self, kind: &str) -> Option<&'static [&'static [&'static str]]> {
        overture::flat_specs(kind)
    }
    fn overture_flat(
        &self,
        kind: &str,
        draw: crate::vector::schema::Draw,
        cols: &[crate::vector::sources::overture::FlatCol],
        row: usize,
    ) -> Vec<crate::vector::sources::overture::Part> {
        overture::make_flat(kind, draw, cols, row, &self.cx())
    }
    fn overture(&self, r: &crate::vector::sources::overture::Record<'_>) -> Vec<crate::vector::sources::overture::Part> {
        overture::make(r, &self.cx())
    }
    fn natural_earth_as_gpkg(&self) -> bool {
        true
    }
    fn natural_earth_tables(&self) -> &'static [&'static str] {
        &natural_earth::TABLES
    }
    fn natural_earth(&self, table: &str, t: &[(&str, &str)], geom: &[crate::vector::geom::Geom]) -> Made {
        natural_earth::draw(table, t, geom)
    }
    fn reads_landcover(&self) -> bool {
        true
    }
    fn landcover(&self, t: &[(&str, &str)]) -> Made {
        landcover::daylight(t)
    }
    fn reads_qrank(&self) -> bool {
        true
    }
    fn keep_qrank(&self, q: QRank) {
        let _ = self.qrank.set(q);
    }
    fn land(&self) -> Option<Class> {
        Some(earth::land())
    }
    fn ocean(&self) -> Option<Class> {
        Some(water::ocean())
    }
    fn measures_area(&self) -> bool {
        true
    }
    fn needs_area_for(&self, made: &[(Class, crate::vector::schema::Draw)]) -> bool {
        use crate::vector::schema::Draw;
        const L_ROADS: u8 = 6;
        made.iter().any(|(c, d)| {
            *d == Draw::PointOnSurface
                || (c.layer == L_ROADS
                    && (matches!(c.props.str("kind_detail"), Some("motorway" | "motorway_link" | "trunk" | "trunk_link"))
                        || c.props.str("network").is_some_and(|n| n.starts_with("US:") || n.starts_with("NL:"))))
        })
    }
    fn tolerance_px(&self, layer: u8, zoom: u8, max_zoom: u8, _props: &Props, drawn: Drawn) -> f64 {
        let own = match (LAYERS[layer as usize], drawn) {
            ("roads", _) | ("water", Drawn::Line) => Some(0.0),
            ("water" | "earth" | "landcover", _) => Some(earth::PIXEL_TOLERANCE),
            _ => None,
        };
        planetiler_tolerance_px(zoom, max_zoom, own)
    }
    /// What the layers' `postProcess` do not merge. Land use, and buildings below zoom 15, are
    /// merged by [`Schema::tile`], which first drops the small or rounds the heights.
    fn keeps_apart(&self, layer: u8, _zoom: u8, _props: &Props, geom: &TileGeom) -> bool {
        match LAYERS[layer as usize] {
            "roads" | "boundaries" | "water" | "landcover" => false,
            "earth" => matches!(geom, TileGeom::Lines(_)),
            _ => true,
        }
    }
    fn geojson_layer(&self) -> &'static str {
        "landuse"
    }
    fn tile(&self, zoom: u8, max_zoom: u8, features: Vec<TileFeature>, props: &mut TileProps<'_>) -> Vec<TileFeature> {
        let _ = max_zoom;
        if features.is_empty() {
            return features;
        }
        let mut mask: u16 = 0;
        for f in &features {
            mask |= 1u16 << f.layer;
        }
        const L_BOUNDARIES: u16 = 1 << 0;
        const L_BUILDINGS: u16 = 1 << 1;
        const L_LANDUSE: u16 = 1 << 2;
        const L_LANDCOVER: u16 = 1 << 3;
        const L_PLACES: u16 = 1 << 4;
        const L_POIS: u16 = 1 << 5;
        const L_ROADS: u16 = 1 << 6;
        const L_WATER: u16 = 1 << 8;
        const L_EARTH: u16 = 1 << 9;

        let mut fs = features;
        if (mask & L_ROADS) != 0 {
            fs = roads::tile(zoom, fs, props);
        }
        if (mask & L_WATER) != 0 {
            fs = merge_lines(fs, "water", LineMerge::line_strings(0.5, earth::PIXEL_TOLERANCE));
            fs = merge_polygons(fs, "water", earth::MIN_AREA, earth::MIN_AREA, 0.5, earth::BUFFER);
        }
        if (mask & L_EARTH) != 0 {
            fs = merge_polygons(fs, "earth", earth::MIN_AREA, earth::MIN_AREA, 0.5, earth::BUFFER);
        }
        if (mask & L_LANDCOVER) != 0 {
            fs = merge_polygons(fs, "landcover", 1.0, 1.0, 0.5, earth::BUFFER);
        }
        if zoom < 15 {
            if (mask & L_LANDUSE) != 0 {
                let min = match zoom {
                    ..=5 => 800.0,
                    6 => 600.0,
                    _ => 400.0,
                } / 256.0;
                fs = filter_boxes(fs, "landuse", min);
                if zoom <= 6 {
                    fs = bring_together(fs, "landuse");
                    fs = merge_polygons(fs, "landuse", 3.125, 3.125, 0.5, 0.5);
                }
            }
        }
        if (mask & L_BOUNDARIES) != 0 {
            fs = merge_lines(fs, "boundaries", LineMerge::line_strings(0.0, if zoom < 6 { 0.2 } else { 0.4 }));
        }
        if (mask & L_BUILDINGS) != 0 {
            // The heights are rounded first: buildings merge if they are then the same.
            fs = buildings::tile(zoom, fs, props);
            if zoom < 15 {
                fs = bring_together(fs, "buildings");
                fs = merge_polygons(fs, "buildings", 3.125, 3.125, 0.5, 0.5);
            }
        }
        if (mask & L_POIS) != 0 {
            fs = pois::tile(zoom, fs, props);
        }
        if (mask & L_PLACES) != 0 {
            fs = places::tile(zoom, fs, props);
        }
        fs
    }
}
