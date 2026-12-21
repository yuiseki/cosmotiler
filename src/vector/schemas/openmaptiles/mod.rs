//! The OpenMapTiles schema (<https://openmaptiles.org/schema/>, 3.16; code BSD-3-Clause, design
//! CC-BY 4.0): 16 layers.
//!
//! Written in Rust from the layer definitions of OpenMapTiles (`layers/*/mapping.yaml` and their
//! SQL) as Planetiler's OpenMapTiles profile reads them, and measured against the tiles Planetiler
//! makes of the same extract (`examples/layer_stats.rs`). One module per layer; each gives what a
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
mod water;
pub mod water_name;
mod waterway;
pub mod util;

use std::sync::{Mutex, OnceLock};

use crate::vector::props::{Props, TileProps};
use crate::vector::schema::{Made, Member, Schema, Shape};
use crate::vector::sources::lake_centerlines::Centerlines;
use crate::vector::tiler::TileFeature;

/// The merging of lines and polygons in Planetiler's OpenMapTiles profile (planetiler-openmaptiles,
/// BSD-3-Clause: each layer's `postProcess`), for the layers other than `transportation_name` and
/// `housenumber`, and land cover ([`landcover::tile`]). Not here: waterways' river relations by
/// length (zooms 6 to 8), and keeping one-way roads apart.
fn post_process(zoom: u8, fs: Vec<TileFeature>, props: &TileProps<'_>, tolerance: f64, min_size: f64) -> Vec<TileFeature> {
    use crate::vector::linemerge::{LineMerge, merge_layer as lines};
    use crate::vector::polymerge::merge_layer as polygons;
    let px_per_m = 256.0 * (1u64 << zoom) as f64 / 40_075_016.685_578_49;
    // Boundary: only segments under a pixel at the maximum zoom go.
    let mut fs = lines(fs, layer("boundary"), |_| Some(LineMerge::line_strings(0.0625, tolerance)));
    let road_min = match zoom {
        4 => 1_000.0,
        5 => 500.0,
        6 => 100.0,
        7 => 50.0,
        _ => 0.0,
    } * px_per_m;
    fs = lines(fs, layer("transportation"), |_| Some(LineMerge::line_strings(road_min, tolerance)));
    let waterway = match zoom {
        6..=8 => Some(min_size),
        9 => Some(8_000.0 * px_per_m),
        10 => Some(4_000.0 * px_per_m),
        11 => Some(1_000.0 * px_per_m),
        _ => None,
    };
    fs = lines(fs, layer("waterway"), |_| waterway.map(|m| LineMerge::line_strings(m, tolerance)));
    // Water: overlapping polygons merged, smaller ones than the minimum size dropped.
    fs = polygons(fs, layer("water"), |_| true, min_size, 0.0, 0.0, 0.0);
    if zoom <= 12 {
        let d = match zoom {
            ..=5 => 0.1,
            6 => 0.5,
            7 => 0.25,
            8 => 0.125,
            _ => 0.1,
        };
        let residential = |f: &TileFeature| props.get(f.props).str("class") == Some("residential");
        fs = polygons(fs, layer("landuse"), residential, 1.0, 1.0, d, d);
    }
    if zoom == 13 {
        fs = polygons(fs, layer("building"), |_| true, 4.0, 4.0, 0.5, 0.5);
    }
    if zoom <= 4 {
        fs = polygons(fs, layer("park"), |_| true, 0.0, 0.0, 0.0, 0.0);
    }
    fs
}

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

/// Every layer, given an object's tags and what it is drawn as, adds what it makes of it.
fn each(t: &[(&str, &str)], g: Geom, shape: Shape, rels: &[Member<'_>], ne: &natural_earth::Index, centerlines: Option<&Centerlines>, out: &mut Made) {
    aeroway::make(t, g, out);
    building::make(t, g, out);
    aerodrome_label::make(t, g, out);
    housenumber::make(t, g, out);
    landcover::make(t, g, out);
    landuse::make(t, g, out);
    mountain_peak::make(t, g, shape, ne, out);
    park::make(t, g, shape, out);
    water::make(t, g, out);
    waterway::make(t, g, out);
    water_name::make(t, g, shape, ne, centerlines, out);
    poi::make(t, g, shape, out);
    place::make(t, g, shape, ne, out);
    boundary::make(t, g, out);
    transportation::make(t, g, shape, rels, ne, out);
    transportation_name::make(t, g, shape, rels, ne, out);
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
        let ne = self.natural_earth_index();
        if shape.polygon {
            each(t, Geom::Polygon, shape, rels, ne, self.centerlines.get(), &mut out);
        }
        if shape.line {
            each(t, Geom::Line, shape, rels, ne, self.centerlines.get(), &mut out);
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
    fn geojson_layer(&self) -> &'static str {
        "landuse"
    }
    fn tile(&self, zoom: u8, max_zoom: u8, features: Vec<TileFeature>, props: &mut TileProps<'_>) -> Vec<TileFeature> {
        // Planetiler's `config.tolerance(zoom)` and `config.minFeatureSize(zoom)`, by default.
        let tolerance = if zoom >= max_zoom { 0.0625 } else { 0.1 };
        let min_size = if zoom >= max_zoom { 0.0625 } else { 1.0 };
        let mut fs = housenumber::tile(features, props);
        fs = transportation_name::tile(zoom, fs, props, tolerance);
        fs = post_process(zoom, fs, props, tolerance, min_size);
        fs = landcover::tile(zoom, fs, props);
        if zoom <= 13 {
            fs = util::label_grid(fs, props, layer("mountain_peak"), 100.0, Some(5), true);
        }
        fs = util::label_grid(fs, props, layer("park"), 100.0, None, true);
        fs = util::label_grid(fs, props, layer("poi"), 64.0, None, true);
        // Places: a 128-pixel grid up to zoom 12; above, the whole tile is one group, ranked too.
        let px = if zoom <= 12 { 128.0 } else { f64::MAX / 32.0 };
        fs = util::label_grid_of(fs, props, layer("place"), px, place::grid_limit(zoom), Some(10), true);
        fs
    }
}
