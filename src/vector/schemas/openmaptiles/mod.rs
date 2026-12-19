//! The OpenMapTiles schema (<https://openmaptiles.org/schema/>, 3.16; code BSD-3-Clause, design
//! CC-BY 4.0): 16 layers.
//!
//! Written in Rust from the layer definitions of OpenMapTiles (`layers/*/mapping.yaml` and their
//! SQL) as Planetiler's OpenMapTiles profile reads them, and measured against the tiles Planetiler
//! makes of the same extract (`examples/layer_stats.rs`). One module per layer; each gives what a
//! node, way or relation makes in it.
//!
//! Not yet here: Natural Earth below zoom 6, `name:latin` transliterated from other scripts, and
//! the ocean from the water polygons file (the sea is made from coastlines, as in Shortbread).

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

use crate::vector::props::TileProps;
use crate::vector::schema::{Made, Member, Schema, Shape};
use crate::vector::tiler::TileFeature;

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
fn each(t: &[(&str, &str)], g: Geom, shape: Shape, rels: &[Member<'_>], ne: &natural_earth::Index, out: &mut Made) {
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
    water_name::make(t, g, shape, ne, out);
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
}

impl OpenMapTiles {
    pub const fn new() -> OpenMapTiles {
        OpenMapTiles { reading: Mutex::new(None), ne: OnceLock::new() }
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
    fn node(&self, t: &[(&str, &str)]) -> Made {
        let mut out = vec![];
        each(t, Geom::Point, Shape::point(), &[], self.natural_earth_index(), &mut out);
        out
    }
    fn node_at(&self, t: &[(&str, &str)], at: [f64; 2]) -> Made {
        let mut out = vec![];
        each(t, Geom::Point, Shape { at: Some(at), ..Shape::point() }, &[], self.natural_earth_index(), &mut out);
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
            each(t, Geom::Polygon, shape, rels, ne, &mut out);
        }
        if shape.line {
            each(t, Geom::Line, shape, rels, ne, &mut out);
        }
        out
    }
    fn relation(&self, t: &[(&str, &str)], shape: Shape) -> Made {
        let mut out = vec![];
        if matches!(util::v(t, "type"), Some("multipolygon" | "boundary")) {
            each(t, Geom::Polygon, shape, &[], self.natural_earth_index(), &mut out);
        }
        out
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
        let mut fs = housenumber::tile(features, props);
        fs = transportation_name::tile(zoom, fs, props);
        if zoom <= 13 {
            fs = util::label_grid(fs, props, layer("mountain_peak"), 100.0, Some(5), true);
        }
        let _ = max_zoom;
        fs = util::label_grid(fs, props, layer("park"), 100.0, None, true);
        fs = util::label_grid(fs, props, layer("poi"), 64.0, None, true);
        // Places: a 128-pixel grid up to zoom 12; above, the whole tile is one group, ranked too.
        let px = if zoom <= 12 { 128.0 } else { f64::MAX / 32.0 };
        fs = util::label_grid_of(fs, props, layer("place"), px, place::grid_limit(zoom), Some(10), true);
        fs
    }
}
