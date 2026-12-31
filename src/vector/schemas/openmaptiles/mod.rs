//! The OpenMapTiles schema (<https://openmaptiles.org/schema/>, 3.16; code BSD-3-Clause, design
//! CC-BY 4.0): 16 layers.
//!
//! Written in Rust from the layer definitions of OpenMapTiles (`layers/*/mapping.yaml` and their
//! SQL) as Planetiler's OpenMapTiles profile reads them, and measured against the tiles Planetiler
//! makes of the same extract (vt-optimizer's `layer-stats`). One module per layer; each gives what a
//! node, way or relation makes in it.
//!
//! Not yet here: Natural Earth below zoom 6, `name:latin` transliterated from other scripts, and
//! the ocean from the water polygons file unless `--water-polygons` gives it (the sea is otherwise
//! made from coastlines, as in Shortbread).

mod aerodrome_label;
mod aeroway;
mod boundary;
mod building;
pub mod housenumber;
mod landcover;
mod landuse;
mod mountain_peak;
pub mod natural_earth;
mod park;
mod place;
mod poi;
mod transportation;
mod transportation_name;
pub mod util;
mod water;
pub mod water_name;
mod waterway;

use std::sync::{Mutex, OnceLock};

use crate::vector::props::{Props, TileProps};
use crate::vector::schema::{Drawn, Made, Member, Schema, Shape, planetiler_tolerance_px};
use crate::vector::sources::lake_centerlines::Centerlines;
use crate::vector::tiler::{TileFeature, TileGeom};

/// The merging of lines and polygons in Planetiler's OpenMapTiles profile (planetiler-openmaptiles,
/// BSD-3-Clause: each layer's `postProcess`), for the layers other than `transportation_name` and
/// `housenumber`, and land cover ([`landcover::tile`]). Not here: waterways' river relations by
/// length (zooms 6 to 8), and keeping one-way roads apart.
fn post_process(zoom: u8, mask: u16, fs: Vec<TileFeature>, props: &TileProps<'_>, tolerance: f64, min_size: f64) -> Vec<TileFeature> {
    use crate::vector::linemerge::{LineMerge, merge_layer as lines};
    use crate::vector::polymerge::merge_layer as polygons;
    let px_per_m = 256.0 * (1u64 << zoom) as f64 / 40_075_016.685_578_49;
    let mut fs = fs;
    if (mask & (1 << L_BOUNDARY)) != 0 {
        // Boundary: only segments under a pixel at the maximum zoom go.
        fs = lines(fs, L_BOUNDARY, |_| Some(LineMerge::line_strings(0.0625, tolerance)));
    }
    if (mask & (1 << L_TRANSPORTATION)) != 0 {
        let road_min = match zoom {
            4 => 1_000.0,
            5 => 500.0,
            6 => 100.0,
            7 => 50.0,
            _ => 0.0,
        } * px_per_m;
        fs = lines(fs, L_TRANSPORTATION, |_| Some(LineMerge::line_strings(road_min, tolerance)));
    }
    if (mask & (1 << L_WATERWAY)) != 0 {
        let waterway = match zoom {
            6..=8 => Some(min_size),
            9 => Some(8_000.0 * px_per_m),
            10 => Some(4_000.0 * px_per_m),
            11 => Some(1_000.0 * px_per_m),
            _ => None,
        };
        if let Some(m) = waterway {
            fs = lines(fs, L_WATERWAY, |_| Some(LineMerge::line_strings(m, tolerance)));
        }
    }
    if (mask & (1 << L_WATER)) != 0 {
        // Water: overlapping polygons merged, smaller ones than the minimum size dropped.
        fs = polygons(fs, L_WATER, |_| true, min_size, 0.0, 0.0, 0.0);
    }
    if zoom <= 12 && (mask & (1 << L_LANDUSE)) != 0 {
        let d = match zoom {
            ..=5 => 0.1,
            6 => 0.5,
            7 => 0.25,
            8 => 0.125,
            _ => 0.1,
        };
        let residential = |f: &TileFeature| props.get(f.props).str("class") == Some("residential");
        fs = polygons(fs, L_LANDUSE, residential, 1.0, 1.0, d, d);
    }
    if zoom == 13 && (mask & (1 << L_BUILDING)) != 0 {
        fs = polygons(fs, L_BUILDING, |_| true, 4.0, 4.0, 0.5, 0.5);
    }
    if zoom <= 4 && (mask & (1 << L_PARK)) != 0 {
        fs = polygons(fs, L_PARK, |_| true, 0.0, 0.0, 0.0, 0.0);
    }
    fs
}

const L_WATER: u8 = 0;
const L_WATERWAY: u8 = 1;
const L_LANDCOVER: u8 = 2;
const L_LANDUSE: u8 = 3;
const L_MOUNTAIN_PEAK: u8 = 4;
const L_PARK: u8 = 5;
const L_BOUNDARY: u8 = 6;
const L_TRANSPORTATION: u8 = 8;
const L_BUILDING: u8 = 9;
const L_WATER_NAME: u8 = 10;
const L_TRANSPORTATION_NAME: u8 = 11;
const L_PLACE: u8 = 12;
const L_HOUSENUMBER: u8 = 13;
const L_POI: u8 = 14;

/// OpenMapTiles' layers, in the order of `openmaptiles.yaml`.
pub const LAYERS: [&str; 16] = [
    "water",
    "waterway",
    "landcover",
    "landuse",
    "mountain_peak",
    "park",
    "boundary",
    "aeroway",
    "transportation",
    "building",
    "water_name",
    "transportation_name",
    "place",
    "housenumber",
    "poi",
    "aerodrome_label",
];

/// Each layer's buffer around a tile in pixels of a 256-pixel tile, as `buffer_size` in the
/// layers' YAML (planetiler-openmaptiles' generated `OpenMapTilesSchema`, BSD-3-Clause): labels
/// that may stand out of their tile have wide ones.
const BUFFER_PX: [f64; 16] = [4.0, 4.0, 4.0, 4.0, 64.0, 4.0, 4.0, 4.0, 4.0, 4.0, 256.0, 8.0, 256.0, 8.0, 64.0, 64.0];

fn landcover_layer() -> u8 {
    static ID: std::sync::OnceLock<u8> = std::sync::OnceLock::new();
    *ID.get_or_init(|| layer("landcover"))
}

/// The number of a layer in [`LAYERS`].
pub fn layer(name: &str) -> u8 {
    LAYERS.iter().position(|l| *l == name).unwrap_or_else(|| panic!("no OpenMapTiles layer {name:?}")) as u8
}

/// What an object is to OpenMapTiles' tables: a point, a line or a polygon.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum Geom {
    Point,
    Line,
    Polygon,
}

/// 1-pass tag bitmask for fast per-layer skipping in [`each`].
const K_AEROWAY: u32 = 1 << 0;
const K_AREA_AEROWAY: u32 = 1 << 1;
const K_BUILDING: u32 = 1 << 2;
const K_POI_BUILDING: u32 = 1 << 3;
const K_ADDR_HN: u32 = 1 << 4;
const K_LANDUSE: u32 = 1 << 5;
const K_NATURAL: u32 = 1 << 6;
const K_LEISURE: u32 = 1 << 7;
const K_WETLAND: u32 = 1 << 8;
const K_AMENITY: u32 = 1 << 9;
const K_TOURISM: u32 = 1 << 10;
const K_PLACE: u32 = 1 << 11;
const K_WATERWAY: u32 = 1 << 12;
const K_WATER: u32 = 1 << 13;
const K_BOUNDARY: u32 = 1 << 14;
const K_HISTORIC: u32 = 1 << 15;
const K_HIGHWAY: u32 = 1 << 16;
const K_RAILWAY: u32 = 1 << 17;
const K_AERIALWAY: u32 = 1 << 18;
const K_ROUTE: u32 = 1 << 19;
const K_MAN_MADE: u32 = 1 << 20;
const K_PUBLIC_TRANSPORT: u32 = 1 << 21;
const K_SERVICE: u32 = 1 << 22;
const K_BARRIER: u32 = 1 << 23;
const K_OFFICE: u32 = 1 << 24;
const K_SHOP: u32 = 1 << 25;
const K_SPORT: u32 = 1 << 26;
const K_ZOO: u32 = 1 << 27;

const K_LANDCOVER_ANY: u32 = K_LANDUSE | K_NATURAL | K_LEISURE | K_WETLAND;
const K_LANDUSE_ANY: u32 = K_LANDUSE | K_AMENITY | K_LEISURE | K_TOURISM | K_PLACE | K_WATERWAY;
const K_PARK_ANY: u32 = K_LEISURE | K_BOUNDARY | K_HISTORIC;
const K_WATER_ANY: u32 = K_LANDUSE | K_LEISURE | K_NATURAL | K_WATERWAY | K_WATER;
const K_WATER_NAME_ANY: u32 = K_PLACE | K_WATER_ANY;
const K_POI_ANY: u32 = K_AERIALWAY
    | K_AMENITY
    | K_BARRIER
    | K_POI_BUILDING
    | K_HIGHWAY
    | K_HISTORIC
    | K_LANDUSE
    | K_LEISURE
    | K_OFFICE
    | K_RAILWAY
    | K_SHOP
    | K_SPORT
    | K_ZOO
    | K_TOURISM
    | K_WATERWAY;
const K_TRANS_LINE_ANY: u32 = K_HIGHWAY | K_PUBLIC_TRANSPORT | K_MAN_MADE | K_SERVICE | K_RAILWAY | K_AERIALWAY | K_ROUTE;
const K_TRANS_POLY_ANY: u32 = K_HIGHWAY | K_PUBLIC_TRANSPORT | K_MAN_MADE;
const K_TRANS_NAME_ANY: u32 = K_HIGHWAY | K_PUBLIC_TRANSPORT | K_MAN_MADE | K_SERVICE | K_AERIALWAY | K_ROUTE;

#[inline]
fn tag_mask(t: &[(&str, &str)]) -> u32 {
    let mut m = 0u32;
    for &(k, val) in t {
        if val.is_empty() {
            continue;
        }
        m |= match k {
            "aeroway" => K_AEROWAY,
            "area:aeroway" => K_AREA_AEROWAY,
            "building" => {
                if val == "dormitory" {
                    K_BUILDING | K_POI_BUILDING
                } else {
                    K_BUILDING
                }
            }
            "building:part" => K_BUILDING,
            "addr:housenumber" => K_ADDR_HN,
            "landuse" => K_LANDUSE,
            "natural" => K_NATURAL,
            "leisure" => K_LEISURE,
            "wetland" => K_WETLAND,
            "amenity" => K_AMENITY,
            "tourism" => K_TOURISM,
            "place" => K_PLACE,
            "waterway" => K_WATERWAY,
            "water" => K_WATER,
            "boundary" => K_BOUNDARY,
            "historic" => K_HISTORIC,
            "highway" => K_HIGHWAY,
            "railway" => K_RAILWAY,
            "aerialway" => K_AERIALWAY,
            "route" => K_ROUTE,
            "man_made" => K_MAN_MADE,
            "public_transport" => K_PUBLIC_TRANSPORT,
            "service" => K_SERVICE,
            "barrier" => K_BARRIER,
            "office" => K_OFFICE,
            "shop" => K_SHOP,
            "sport" => K_SPORT,
            "zoo" => K_ZOO,
            _ => 0,
        };
    }
    m
}

/// Every layer, given an object's tags and what it is drawn as, adds what it makes of it.
fn each(t: &[(&str, &str)], g: Geom, shape: Shape, rels: &[Member<'_>], ne: &natural_earth::Index, centerlines: Option<&Centerlines>, out: &mut Made) {
    each_with_mask(t, tag_mask(t), g, shape, rels, ne, centerlines, out);
}

fn each_with_mask(t: &[(&str, &str)], m: u32, g: Geom, shape: Shape, rels: &[Member<'_>], ne: &natural_earth::Index, centerlines: Option<&Centerlines>, out: &mut Made) {
    if m != 0 {
        if (m & (K_AEROWAY | K_AREA_AEROWAY)) != 0 {
            aeroway::make(t, g, out);
        }
        if g == Geom::Polygon && (m & (K_BUILDING | K_AEROWAY)) != 0 {
            building::make(t, g, out);
        }
        if g != Geom::Line && (m & K_AEROWAY) != 0 {
            aerodrome_label::make(t, g, out);
        }
        if g != Geom::Line && (m & K_ADDR_HN) != 0 {
            housenumber::make(t, g, out);
        }
        if g == Geom::Polygon && (m & K_LANDCOVER_ANY) != 0 {
            landcover::make(t, g, out);
        }
        if g == Geom::Polygon && (m & K_LANDUSE_ANY) != 0 {
            landuse::make(t, g, out);
        }
        if g != Geom::Polygon && (m & K_NATURAL) != 0 {
            mountain_peak::make(t, g, shape, ne, out);
        }
        if g == Geom::Polygon && (m & K_PARK_ANY) != 0 {
            park::make(t, g, shape, out);
        }
        if g == Geom::Polygon && (m & K_WATER_ANY) != 0 {
            water::make(t, g, shape, out);
        }
        if g == Geom::Line && (m & K_WATERWAY) != 0 {
            waterway::make(t, g, out);
        }
        if g != Geom::Line && (m & K_WATER_NAME_ANY) != 0 {
            water_name::make(t, g, shape, ne, centerlines, out);
        }
        if g != Geom::Line && (m & K_POI_ANY) != 0 {
            poi::make(t, g, shape, out);
        }
        if (m & K_PLACE) != 0 {
            place::make(t, g, shape, ne, out);
        }
        if g == Geom::Polygon && (m & K_BOUNDARY) != 0 {
            boundary::make(t, g, out);
        }
        if (g == Geom::Line && (m & K_TRANS_LINE_ANY) != 0) || (g == Geom::Polygon && (m & K_TRANS_POLY_ANY) != 0) {
            transportation::make(t, g, shape, rels, ne, out);
        }
        if g == Geom::Line && (m & K_TRANS_NAME_ANY) != 0 {
            transportation_name::make(t, g, shape, rels, ne, out);
        }
    }
    if g == Geom::Line && !rels.is_empty() {
        boundary::way_in(t, g, rels, out);
    }
}

/// The OpenMapTiles schema. It keeps what it joins from Natural Earth, read before the
/// OpenStreetMap data: what is read after the first object was asked for is not used.
pub struct OpenMapTiles {
    reading: Mutex<Option<natural_earth::Index>>,
    ne: OnceLock<natural_earth::Index>,
    /// Lake centerlines by their water's id, kept before the OpenStreetMap data is read.
    centerlines: OnceLock<Centerlines>,
}

impl OpenMapTiles {
    pub const fn new() -> OpenMapTiles {
        OpenMapTiles { reading: Mutex::new(None), ne: OnceLock::new(), centerlines: OnceLock::new() }
    }
    /// What was read from Natural Earth, fixed from the first call on.
    pub fn natural_earth_index(&self) -> &natural_earth::Index {
        self.ne.get_or_init(|| self.reading.lock().unwrap().take().unwrap_or_default())
    }
}

impl Default for OpenMapTiles {
    fn default() -> Self {
        Self::new()
    }
}

impl Schema for OpenMapTiles {
    fn name(&self) -> &'static str {
        "openmaptiles"
    }
    fn layers(&self) -> &'static [&'static str] {
        &LAYERS
    }
    fn buffer_px(&self, layer: u8) -> f64 {
        BUFFER_PX[layer as usize]
    }
    fn few_points(&self, layer: u8, props: &Props) -> Option<crate::vector::schema::FewPoints> {
        if layer == landcover_layer() { landcover::few_points(props) } else { None }
    }
    fn buffer_px_at(&self, layer: u8, zoom: u8) -> f64 {
        if layer == transportation_name::layer_id() { transportation_name::buffer_px(zoom, BUFFER_PX[layer as usize]) } else { BUFFER_PX[layer as usize] }
    }
    fn node(&self, t: &[(&str, &str)]) -> Made {
        let mut out = vec![];
        each(t, Geom::Point, Shape::point(), &[], self.natural_earth_index(), self.centerlines.get(), &mut out);
        out
    }
    fn node_at(&self, t: &[(&str, &str)], at: [f64; 2]) -> Made {
        let mut out = vec![];
        each(t, Geom::Point, Shape { at: Some(at), ..Shape::point() }, &[], self.natural_earth_index(), self.centerlines.get(), &mut out);
        out
    }
    fn waits_for_ways(&self, t: &[(&str, &str)]) -> bool {
        transportation_name::is_junction(t)
    }
    fn way_rank(&self, t: &[(&str, &str)]) -> u8 {
        transportation_name::junction_rank(t)
    }
    fn node_of_ways(&self, t: &[(&str, &str)], _at: [f64; 2], rank: u8) -> Made {
        let mut out = vec![];
        transportation_name::junction(t, rank, &mut out);
        out
    }
    fn natural_earth_tables(&self) -> &'static [&'static str] {
        &natural_earth::TABLES
    }
    fn natural_earth(&self, table: &str, t: &[(&str, &str)], geom: &[crate::vector::geom::Geom]) -> Made {
        self.reading.lock().unwrap().get_or_insert_with(Default::default).keep(table, t, geom);
        natural_earth::draw(table, t)
    }
    fn way(&self, t: &[(&str, &str)], shape: Shape) -> Made {
        self.way_in(t, shape, &[])
    }
    fn reads_members(&self, t: &[(&str, &str)]) -> bool {
        boundary::reads(t) || transportation::reads(t)
    }
    fn way_in(&self, t: &[(&str, &str)], shape: Shape, rels: &[Member<'_>]) -> Made {
        let mut out = vec![];
        let m = tag_mask(t);
        if m == 0 && rels.is_empty() {
            return out;
        }
        let ne = self.natural_earth_index();
        let cl = self.centerlines.get();
        if shape.polygon {
            each_with_mask(t, m, Geom::Polygon, shape, rels, ne, cl, &mut out);
        }
        if shape.line {
            each_with_mask(t, m, Geom::Line, shape, rels, ne, cl, &mut out);
        }
        out
    }
    fn relation(&self, t: &[(&str, &str)], shape: Shape) -> Made {
        let mut out = vec![];
        if matches!(util::v(t, "type"), Some("multipolygon" | "boundary")) {
            each(t, Geom::Polygon, shape, &[], self.natural_earth_index(), self.centerlines.get(), &mut out);
        }
        out
    }
    fn reads_lake_centerlines(&self) -> bool {
        true
    }
    fn keep_lake_centerlines(&self, lines: Centerlines) {
        let _ = self.centerlines.set(lines);
    }
    fn kept_lines(&self, id: i64) -> Option<&[Vec<crate::vector::geom::Pt>]> {
        self.centerlines.get()?.get(&id.abs()).map(|l| l.as_slice())
    }
    fn ocean(&self) -> Option<crate::vector::schema::Class> {
        Some(water::ocean())
    }
    fn measures_area(&self) -> bool {
        true
    }
    fn needs_area_for(&self, made: &[(crate::vector::schema::Class, crate::vector::schema::Draw)]) -> bool {
        let ne = self.natural_earth_index();
        let has_gb_ie = ne.gb.is_some() || ne.ie.is_some();
        made.iter().any(|(c, _)| {
            matches!(c.layer, L_PARK | L_WATER_NAME | L_PLACE | L_POI)
                || (has_gb_ie && matches!(c.layer, L_TRANSPORTATION | L_TRANSPORTATION_NAME))
                || (c.layer == L_TRANSPORTATION && transportation::depends_on_size(c))
        })
    }
    fn tolerance_px(&self, layer: u8, zoom: u8, max_zoom: u8, props: &Props, _drawn: Drawn) -> f64 {
        let own = match layer {
            L_LANDCOVER if zoom <= 10 => Some(0.25),
            L_LANDUSE if props.str("class") == Some("residential") => Some(0.25),
            L_BUILDING => Some(0.25),
            _ => None,
        };
        planetiler_tolerance_px(zoom, max_zoom, own)
    }
    /// What the layers' `postProcess` do not merge.
    fn keeps_apart(&self, layer: u8, zoom: u8, props: &Props, geom: &TileGeom) -> bool {
        match layer {
            L_WATER | L_BUILDING | L_BOUNDARY | L_TRANSPORTATION_NAME => false,
            L_WATERWAY => !(6..=11).contains(&zoom),
            L_LANDCOVER => landcover::keeps_apart(zoom, props),
            L_LANDUSE => props.str("class") != Some("residential"),
            L_PARK => zoom > 4,
            L_TRANSPORTATION => matches!(geom, TileGeom::Polygons(_)) || matches!(props.int("oneway"), Some(1 | -1)),
            _ => true,
        }
    }
    fn geojson_layer(&self) -> &'static str {
        "landuse"
    }
    fn tile(&self, zoom: u8, max_zoom: u8, features: Vec<TileFeature>, props: &mut TileProps<'_>) -> Vec<TileFeature> {
        if features.is_empty() {
            return features;
        }
        let mut mask: u16 = 0;
        for f in &features {
            mask |= 1u16 << f.layer;
        }
        // Planetiler's `config.tolerance(zoom)` and `config.minFeatureSize(zoom)`, by default.
        let tolerance = if zoom >= max_zoom { 0.0625 } else { 0.1 };
        let min_size = if zoom >= max_zoom { 0.0625 } else { 1.0 };
        let mut fs = features;
        if (mask & (1 << L_HOUSENUMBER)) != 0 {
            fs = housenumber::tile(fs, props);
        }
        if (mask & (1 << L_TRANSPORTATION_NAME)) != 0 {
            fs = transportation_name::tile(zoom, fs, props, tolerance);
        }
        const POST_MASK: u16 = (1 << L_BOUNDARY) | (1 << L_TRANSPORTATION) | (1 << L_WATERWAY) | (1 << L_WATER) | (1 << L_LANDUSE) | (1 << L_BUILDING) | (1 << L_PARK);
        if (mask & POST_MASK) != 0 {
            fs = post_process(zoom, mask, fs, props, tolerance, min_size);
        }
        if (mask & (1 << L_LANDCOVER)) != 0 {
            fs = landcover::tile(zoom, fs, props);
        }
        if zoom <= 13 && (mask & (1 << L_MOUNTAIN_PEAK)) != 0 {
            fs = util::label_grid(fs, props, L_MOUNTAIN_PEAK, 100.0, Some(5), true);
        }
        if (mask & (1 << L_PARK)) != 0 {
            fs = util::label_grid(fs, props, L_PARK, 100.0, None, true);
        }
        if (mask & (1 << L_POI)) != 0 {
            fs = util::label_grid(fs, props, L_POI, 64.0, None, true);
        }
        if (mask & (1 << L_PLACE)) != 0 {
            // Places: a 128-pixel grid up to zoom 12; above, the whole tile is one group, ranked too.
            let px = if zoom <= 12 { 128.0 } else { f64::MAX / 32.0 };
            fs = util::label_grid_of(fs, props, L_PLACE, px, place::grid_limit(zoom), Some(10), true);
        }
        fs
    }
}
