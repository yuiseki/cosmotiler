//! What a schema is, and the schemas there are.
//!
//! A schema decides which OpenStreetMap objects go into which layer, drawn how, from which zoom,
//! with which properties. The reader ([`crate::osm`]), the GeoJSON source, the encoder and the
//! command know a schema only through the [`Schema`] trait: none of them names one. Each schema is
//! a module of [`crate::vector::schemas`], written in Rust and tested against its own reference
//! (Shortbread: Planetiler's examples). Shortbread is the default and comes first in [`all`].
//!
//! What a schema gives:
//! - for each node, way and relation, any number of features ([`Made`]), each with its class
//!   (layer, properties, zooms) and how it is drawn from the object ([`Draw`]);
//! - optionally a class for the land and one for the sea made from `natural=coastline`;
//! - whether its rules need a polygon's area (then polygons are classified again once it is
//!   known);
//! - the layer GeoJSON features go into when they name none;
//! - work across the features of each tile before it is encoded (OpenMapTiles and Protomaps:
//!   merging lines and polygons as Planetiler's profiles do);
//! - sources beyond OpenStreetMap that it reads before it (Natural Earth, land cover, QRank, lake
//!   centerlines), and the relations whose tags it reads with their member ways.

pub use crate::vector::props::{Attr, Props, PropsInterner, PropsLookup, PropsTable, TileProps, Val};
pub use crate::vector::schemas::equaltiles::EqualTiles;
pub use crate::vector::schemas::openmaptiles::OpenMapTiles;
pub use crate::vector::schemas::overture::Overture;
pub use crate::vector::schemas::protomaps::Protomaps;
pub use crate::vector::schemas::shortbread::Shortbread;
use crate::vector::tiler::{TileFeature, TileGeom};

/// What a feature is: its layer, properties and zoom range (`max` [`u8::MAX`]: to the run's
/// highest).
#[derive(Debug, Clone, PartialEq)]
pub struct Class {
    pub layer: u8,
    pub props: Props,
    pub min: u8,
    pub max: u8,
    /// Below the run's highest zoom, polygons smaller than this many pixels (of a 256-pixel tile)
    /// square are left out: `(zoom, pixels)` thresholds, each applying up to its zoom, as
    /// Planetiler's minimum pixel size. None: the tiler's default.
    pub min_px: Option<&'static [(u8, f64)]>,
}

/// Tag lookup over a way's or node's tags.
pub trait Tags {
    fn get(&self, key: &str) -> Option<&str>;
}

impl Tags for [(&str, &str)] {
    fn get(&self, key: &str) -> Option<&str> {
        self.iter().find(|(k, _)| *k == key).map(|(_, v)| *v)
    }
}

/// What an object can be drawn as: a node is a point; a way is a line unless closed with
/// area=yes, and a polygon if closed and not area=no; a multipolygon is a polygon.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Shape {
    pub point: bool,
    pub line: bool,
    pub polygon: bool,
    /// For a polygon, its area on the sphere in m².
    pub area_m2: f64,
    /// For a polygon, its area in Web Mercator, the world being 1 by 1 (Planetiler's area).
    pub area_world: f64,
    /// For a polygon, the area of its box in Web Mercator, the world being 1 by 1 (Protomaps
    /// grades POIs by it).
    pub bbox_world: f64,
    /// The length of its line in Web Mercator, the world being 1 by 1; 0 until known, as the area.
    pub length_world: f64,
    /// Where it is (longitude, latitude): a node's location, a way's first node; when known.
    pub at: Option<[f64; 2]>,
    /// Its OpenStreetMap id (a way's or a relation's, each in its own numbering); 0 when unknown.
    pub id: i64,
}

impl Shape {
    pub fn point() -> Shape {
        Shape { point: true, ..Default::default() }
    }
    pub fn line() -> Shape {
        Shape { line: true, ..Default::default() }
    }
    pub fn polygon(area_m2: f64) -> Shape {
        Shape { polygon: true, area_m2, ..Default::default() }
    }
    /// A way: closed or not, with its `area` tag.
    pub fn way(closed: bool, area_tag: Option<&str>, points: usize, area_m2: f64) -> Shape {
        Shape {
            point: false,
            line: (!closed || area_tag != Some("yes")) && points >= 2,
            polygon: closed && area_tag != Some("no") && points >= 4,
            area_m2,
            area_world: 0.0,
            bbox_world: 0.0,
            length_world: 0.0,
            at: None,
            id: 0,
        }
    }
}

/// How a feature is drawn from its object.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Draw {
    Point,
    Line,
    Polygon,
    /// A point at the polygon's centroid.
    Centroid,
    /// A point at the centroid if the polygon is convex, else on its surface.
    CentroidIfConvex,
    /// A point inside the polygon.
    PointOnSurface,
    /// The lines the schema keeps for the object's id ([`Schema::kept_lines`]), each a feature:
    /// lake centerlines.
    KeptLines,
}

impl Draw {
    /// The geometry the feature has in a tile.
    pub fn output(self) -> &'static str {
        match self {
            Draw::Line | Draw::KeptLines => "line",
            Draw::Polygon => "polygon",
            _ => "point",
        }
    }
}

/// The geometry a feature has in a tile.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Drawn {
    Point,
    Line,
    Polygon,
}

/// A relation a way is a member of, as the schema reads it with the way: see
/// [`Schema::reads_members`].
#[derive(Debug, Clone, Copy)]
pub struct Member<'a> {
    pub id: i64,
    pub role: &'a str,
    pub tags: &'a [(&'a str, &'a str)],
}

/// The features an object gives: each one's class and how it is drawn from the object.
pub type Made = Vec<(Class, Draw)>;

/// How a schema tells apart the polygons of a class by the number of points of their outline
/// (see [`Schema::few_points`]).
pub struct FewPoints {
    /// A feature whose rings have fewer points than this, once simplified for a zoom, is one of
    /// few points there.
    pub below: usize,
    /// The zooms where the features are told apart.
    pub min: u8,
    pub max: u8,
    /// The simplification the points are counted after at a zoom, in pixels of a 256-pixel
    /// tile.
    pub tolerance_px: fn(u8) -> f64,
    /// The properties the pieces of a feature of few points carry to its tiles in place of the
    /// class's own: the schema's work on a tile ([`Schema::tile`]) knows them by these, and
    /// writes the class's own back.
    pub props: Props,
}

/// The tolerance Planetiler simplifies with, in pixels of a 256-pixel tile: a feature's own below
/// the highest zoom (0.1 if it sets none), and a unit of the tile's grid there.
pub fn planetiler_tolerance_px(zoom: u8, max_zoom: u8, own: Option<f64>) -> f64 {
    if zoom >= max_zoom { 0.0625 } else { own.unwrap_or(0.1) }
}

/// A schema: see the module's documentation.
pub trait Schema: Sync {
    /// Its name, as `--schema` takes it.
    fn name(&self) -> &'static str;
    /// The layers, in the order they are written into a tile; a class's layer is its index here.
    fn layers(&self) -> &'static [&'static str];
    /// How far outside a tile the features of a layer are written into it too, in pixels of a
    /// 256-pixel tile (Planetiler's `buffer_size`); none by default.
    fn buffer_px(&self, layer: u8) -> f64 {
        let _ = layer;
        0.0
    }
    /// Whether, and how, the polygons of these properties in `layer` are told apart by the
    /// number of points of their outline before they are cut into tiles, where the work on a
    /// tile depends on it (Planetiler's `setNumPointsAttr`); not by default.
    fn few_points(&self, layer: u8, props: &Props) -> Option<FewPoints> {
        let _ = (layer, props);
        None
    }
    /// The buffer of a layer at `zoom`, where it is not the same at all of them (Planetiler's
    /// `setBufferPixelOverrides`); [`Schema::buffer_px`] by default.
    fn buffer_px_at(&self, layer: u8, zoom: u8) -> f64 {
        let _ = zoom;
        self.buffer_px(layer)
    }
    /// The buffer of what a layer has of one kind of geometry at `zoom`, where a layer's points,
    /// lines and polygons do not have the same (Protomaps' water: 8 pixels for the polygons, 128
    /// for the labels); [`Schema::buffer_px_at`] by default. This is what the reader asks.
    fn buffer_px_of(&self, layer: u8, zoom: u8, drawn: Drawn) -> f64 {
        let _ = drawn;
        self.buffer_px_at(layer, zoom)
    }
    /// How far a simplified line or outline may be from the original at `zoom`, in pixels of a
    /// 256-pixel tile (Planetiler's `setPixelTolerance`). By default a thirty-second of a pixel;
    /// a schema that follows a Planetiler profile gives the profile's, from
    /// [`planetiler_tolerance_px`].
    fn tolerance_px(&self, layer: u8, zoom: u8, max_zoom: u8, props: &Props, drawn: Drawn) -> f64 {
        let _ = (layer, zoom, max_zoom, props, drawn);
        crate::vector::tiler::SIMPLIFY_PX * 256.0 / crate::vector::tiler::EXTENT
    }
    /// Whether a line or polygon of `layer` with these properties stays a feature of its own in a
    /// tile at `zoom`; by default, those of the same properties become one. A schema that follows
    /// a Planetiler profile merges what the profile merges, and no more.
    fn keeps_apart(&self, layer: u8, zoom: u8, props: &Props, geom: &TileGeom) -> bool {
        let _ = (layer, zoom, props, geom);
        false
    }
    /// What a node gives.
    fn node(&self, tags: &[(&str, &str)]) -> Made;
    /// What a node gives, knowing where it is (longitude, latitude); [`Schema::node`] by default.
    fn node_at(&self, tags: &[(&str, &str)], at: [f64; 2]) -> Made {
        let _ = at;
        self.node(tags)
    }
    /// What a way gives, of the given shape (its area 0 until known, see [`Schema::measures_area`]).
    fn way(&self, tags: &[(&str, &str)], shape: Shape) -> Made;
    /// Whether a node waits for the ways to be read, to be classified with what the ways through
    /// it tell ([`Schema::way_rank`]): it is then given to [`Schema::node_of_ways`] after them, as
    /// well as to [`Schema::node_at`] now. A motorway junction is of the class of its roads.
    fn waits_for_ways(&self, _tags: &[(&str, &str)]) -> bool {
        false
    }
    /// What a way tells the waiting nodes it goes through: each node keeps the highest of its
    /// ways; 0 tells nothing.
    fn way_rank(&self, _tags: &[(&str, &str)]) -> u8 {
        0
    }
    /// What a node that waited gives, with the highest rank of the ways through it (not 0).
    fn node_of_ways(&self, _tags: &[(&str, &str)], _at: [f64; 2], _rank: u8) -> Made {
        vec![]
    }
    /// Whether the schema reads the member ways of this relation with it (route and boundary
    /// relations): they are then given to [`Schema::way_in`].
    fn reads_members(&self, tags: &[(&str, &str)]) -> bool {
        let _ = tags;
        false
    }
    /// What a way gives, with the relations it is a member of that the schema reads (see
    /// [`Schema::reads_members`]); [`Schema::way`] by default.
    fn way_in(&self, tags: &[(&str, &str)], shape: Shape, relations: &[Member<'_>]) -> Made {
        let _ = relations;
        self.way(tags, shape)
    }
    /// Whether `--download` takes Natural Earth as its one GeoPackage, as the profile the schema
    /// follows does, and not as a file for each table.
    fn natural_earth_as_gpkg(&self) -> bool {
        false
    }
    /// The Natural Earth tables the schema reads (`ne_10m_lakes`, ...), none by default.
    fn natural_earth_tables(&self) -> &'static [&'static str] {
        &[]
    }
    /// What a Natural Earth record gives, from its attributes and geometry (longitude/latitude;
    /// the parts of a line, or one area, or a point). The schema may also keep what it joins
    /// with OpenStreetMap later: tables are read before the OpenStreetMap data.
    fn natural_earth(&self, table: &str, tags: &[(&str, &str)], geom: &[crate::vector::geom::Geom]) -> Made {
        let _ = (table, tags, geom);
        vec![]
    }
    /// Whether the schema draws land cover polygons (Daylight's, by their `class`): they are then
    /// read from a GeoPackage before the OpenStreetMap data and given to [`Schema::landcover`].
    fn reads_landcover(&self) -> bool {
        false
    }
    /// What a land cover polygon gives, from its attributes.
    fn landcover(&self, tags: &[(&str, &str)]) -> Made {
        let _ = tags;
        vec![]
    }
    /// Whether the schema ranks features by Wikidata's QRank: it is then read before the
    /// OpenStreetMap data and given to [`Schema::keep_qrank`].
    fn reads_qrank(&self) -> bool {
        false
    }
    /// Keeps QRank for the objects read after.
    fn keep_qrank(&self, qrank: crate::vector::sources::qrank::QRank) {
        let _ = qrank;
    }
    /// Whether the schema labels waters along lake centerlines: they are then read before the
    /// OpenStreetMap data (`--lake-centerlines`) and given to [`Schema::keep_lake_centerlines`].
    fn reads_lake_centerlines(&self) -> bool {
        false
    }
    /// Keeps the lake centerlines for the objects read after.
    fn keep_lake_centerlines(&self, _lines: crate::vector::sources::lake_centerlines::Centerlines) {}
    /// The lines kept for the object of this id, drawn by [`Draw::KeptLines`].
    fn kept_lines(&self, _id: i64) -> Option<&[Vec<crate::vector::geom::Pt>]> {
        None
    }
    /// What a relation gives, as a polygon of the given shape; nothing for relations it does not
    /// read as areas (which are then not assembled).
    fn relation(&self, tags: &[(&str, &str)], shape: Shape) -> Made;
    /// Whether the schema reads OpenStreetMap.
    fn reads_osm(&self) -> bool {
        true
    }
    /// Whether the schema reads Overture Maps, given to [`Schema::overture`].
    fn reads_overture(&self) -> bool {
        false
    }
    /// The types of Overture Maps the schema reads; all of them when none are named.
    fn overture_types(&self) -> Option<&'static [&'static str]> {
        None
    }
    /// The attribute columns of Overture Maps type `kind` the schema reads (excluding `geometry`,
    /// `bbox`, `type`, `theme`); `None` reads all columns.
    fn overture_columns(&self, kind: &str) -> Option<&'static [&'static str]> {
        let _ = kind;
        None
    }
    /// Whether [`Schema::overture`] uses `Record::size` (line length / polygon sqrt area in world
    /// coordinates). Returning `false` skips computing it for every row.
    fn overture_needs_size(&self) -> bool {
        true
    }
    /// Flat Parquet leaf column paths (each path is e.g. `&["height"]` or `&["names", "primary"]`)
    /// for types that can be read directly via columnar batch decoding instead of `RowIter`.
    fn overture_flat_specs(&self, kind: &str) -> Option<&'static [&'static [&'static str]]> {
        let _ = kind;
        None
    }
    /// Fast columnar counterpart to [`Schema::overture`] for types returning `Some` from
    /// [`Schema::overture_flat_specs`]. `cols` aligns 1-to-1 with the returned spec slice.
    fn overture_flat(
        &self,
        kind: &str,
        draw: Draw,
        cols: &[crate::vector::sources::overture::FlatCol],
        row: usize,
    ) -> Vec<crate::vector::sources::overture::Part> {
        let _ = (kind, draw, cols, row);
        vec![]
    }
    /// What a row of Overture Maps gives; its features are drawn as its geometry is, or as a part
    /// of its line.
    fn overture(&self, record: &crate::vector::sources::overture::Record<'_>) -> Vec<crate::vector::sources::overture::Part> {
        let _ = record;
        vec![]
    }
    /// The land made from coastlines (the whole box when there are none), if the schema draws it.
    fn land(&self) -> Option<Class> {
        None
    }
    /// The sea made from coastlines (none when there are none), if the schema draws it.
    fn ocean(&self) -> Option<Class> {
        None
    }
    /// Whether what a polygon gives depends on its area: it is then classified again with it.
    fn measures_area(&self) -> bool {
        false
    }
    /// Whether a way whose initial classification produced `made` actually needs a second
    /// classification pass with computed polygon area / `at`.
    fn needs_area_for(&self, _made: &[(Class, Draw)]) -> bool {
        self.measures_area()
    }
    /// The layer of GeoJSON features that name none.
    fn geojson_layer(&self) -> &'static str;
    /// A tile's features before they are encoded, at `zoom` of a run up to `max_zoom`: for work
    /// across the features of a tile, such as thinning labels. Left as they are by default.
    fn tile(&self, zoom: u8, max_zoom: u8, features: Vec<TileFeature>, props: &mut TileProps<'_>) -> Vec<TileFeature> {
        let _ = (zoom, max_zoom, props);
        features
    }
}

/// The schemas there are, Shortbread first.
pub fn all() -> [&'static dyn Schema; 5] {
    // OpenMapTiles keeps what it reads from Natural Earth, Protomaps QRank: one for the process.
    static OPENMAPTILES: OpenMapTiles = OpenMapTiles::new();
    static PROTOMAPS: Protomaps = Protomaps::new();
    [&Shortbread, &OPENMAPTILES, &PROTOMAPS, &EqualTiles, &Overture]
}

/// The schema of that name.
pub fn by_name(name: &str) -> Option<&'static dyn Schema> {
    all().into_iter().find(|s| s.name() == name)
}

/// The schema written unless another is asked for: Shortbread.
pub fn default_schema() -> &'static dyn Schema {
    &Shortbread
}

/// The index of a schema's layer, by name (case ignored).
pub fn layer_index(schema: &dyn Schema, name: &str) -> Option<u8> {
    schema.layers().iter().position(|l| l.eq_ignore_ascii_case(name)).map(|i| i as u8)
}
