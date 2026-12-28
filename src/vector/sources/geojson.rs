//! GeoJSON / GeoJSONSeq (.geojson, .geojsonl, .ndjson) to tile pieces.
//!
//! Supports both standard GeoJSON (`FeatureCollection` or single `Feature`) and streaming
//! newline-delimited GeoJSONSeq / NDJSON (optionally prefixed with RFC 8142 `\x1e` record
//! separators). Polygon rings are automatically closed and normalized to counter-clockwise outer
//! rings and clockwise holes before projecting to HEALPix faces.

use std::fs::File;
use std::io::{BufRead, BufReader};
use std::path::Path;

use anyhow::{Context, Result, bail};
use rayon::prelude::*;
use serde_json::Value;

use crate::vector::geom::{Feature, Geom, Polygon, Pt, signed_area};
use crate::schema::{self, Class, Props, PropsInterner, PropsTable, Schema};
use crate::spill::Spill;
use crate::tiler::{self, Piece};

const BATCH: usize = 4096;

/// Options controlling how GeoJSON features are mapped into a schema's layers and properties.
#[derive(Debug, Clone)]
pub struct Options {
    /// The schema's layers: a feature's `layer` property names one of them.
    pub layers: &'static [&'static str],
    /// Default layer index (in `layers`) when a feature does not specify a valid `layer` property.
    pub layer: u8,
    /// Optional fallback `kind` when a feature has neither `kind` nor `class` in its properties.
    pub kind: Option<String>,
}

impl Options {
    /// Into the layers of `schema`, by default its [`Schema::geojson_layer`].
    pub fn for_schema(schema: &dyn Schema) -> Self {
        let layer = schema::layer_index(schema, schema.geojson_layer()).expect("a schema's GeoJSON layer is one of its layers");
        Self { layers: schema.layers(), layer, kind: None }
    }
}

impl Default for Options {
    /// Into the default schema (Shortbread).
    fn default() -> Self {
        Self::for_schema(schema::default_schema())
    }
}

/// Counts from reading a GeoJSON / GeoJSONSeq source.
#[derive(Debug, Default)]
pub struct Stats {
    pub features_in: u64,
    pub skipped: u64,
    pub features: u64,
    pub across_faces: u64,
}

/// Look up a layer index by name among `layers` (case ignored).
pub fn layer_id(layers: &[&str], name: &str) -> Option<u8> {
    layers.iter().position(|&l| l.eq_ignore_ascii_case(name)).map(|i| i as u8)
}

/// Return true if `path` has a GeoJSON / GeoJSONSeq extension.
pub fn is_geojson_path(path: &Path) -> bool {
    let Some(ext) = path.extension().and_then(|e| e.to_str()) else {
        return false;
    };
    matches!(ext.to_ascii_lowercase().as_str(), "geojson" | "geojsonl" | "ndjson" | "json")
}

#[derive(Default)]
struct BlockOut {
    pieces: Vec<Piece>,
    props: Vec<Props>,
    across_faces: u64,
}

fn intern_and_spill(interner: &mut PropsInterner, mut pieces: Vec<Piece>, props: Vec<Props>, out: &mut Spill) -> Result<()> {
    let map: Vec<u32> = props.iter().map(|p| interner.intern(p)).collect();
    for (_, f) in pieces.iter_mut() {
        f.props = map[f.props as usize];
    }
    out.add(pieces)
}

fn cut_features(proj: &dyn crate::core::projection::TileProjection, fs: &[Feature], min: u8, max: u8, o: &mut BlockOut) {
    for f in fs {
        let id = o.props.len() as u32;
        let (projected, across) = tiler::project_one_with(proj, f, id);
        o.across_faces += across;
        let before = o.pieces.len();
        for ff in &projected {
            o.pieces.extend(tiler::pieces_of(ff, min, max));
        }
        if o.pieces.len() > before {
            o.props.push(f.class.props.clone());
        }
    }
}

fn flush_batch(proj: &dyn crate::core::projection::TileProjection, batch: &mut Vec<Feature>, min: u8, max: u8, interner: &mut PropsInterner, out: &mut Spill, stats: &mut Stats) -> Result<()> {
    if batch.is_empty() {
        return Ok(());
    }
    let outs: Vec<BlockOut> = batch
        .par_chunks(64)
        .map(|fs| {
            let mut o = BlockOut::default();
            cut_features(proj, fs, min, max, &mut o);
            o
        })
        .collect();
    batch.clear();
    for o in outs {
        stats.across_faces += o.across_faces;
        intern_and_spill(interner, o.pieces, o.props, out)?;
    }
    Ok(())
}

/// Read a GeoJSON or GeoJSONSeq file and cut all features into tile pieces of Norder `min`..=`max`,
/// spilled to `out`. Returns the interned property table and read statistics.
pub fn read(path: &Path, min: u8, max: u8, opts: &Options, out: &mut Spill) -> Result<(PropsTable, Stats)> {
    read_with(&crate::core::projection::Healpix, path, min, max, opts, out)
}

/// [`read`] in the given tile projection.
pub fn read_with(proj: &dyn crate::core::projection::TileProjection, path: &Path, min: u8, max: u8, opts: &Options, out: &mut Spill) -> Result<(PropsTable, Stats)> {
    let mut stats = Stats::default();
    let mut interner = PropsInterner::default();
    let mut batch: Vec<Feature> = Vec::with_capacity(BATCH);

    let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
    let force_seq = matches!(ext.as_str(), "geojsonl" | "ndjson");

    let file = File::open(path).with_context(|| format!("opening {}", path.display()))?;
    let mut reader = BufReader::with_capacity(1 << 20, file);

    // Peek at the first non-empty line to distinguish GeoJSONSeq / NDJSON from standard GeoJSON.
    let mut first_line = String::new();
    let mut is_seq = force_seq;
    loop {
        first_line.clear();
        let n = reader.read_line(&mut first_line)?;
        if n == 0 {
            // Empty file.
            return Ok((interner.into_table(), stats));
        }
        let trimmed = first_line.trim_start_matches('\u{1e}').trim();
        if !trimmed.is_empty() {
            if first_line.starts_with('\u{1e}') {
                is_seq = true;
            } else if !is_seq {
                if let Ok(v) = serde_json::from_str::<Value>(trimmed) {
                    if v.get("type").and_then(Value::as_str) == Some("Feature") {
                        is_seq = true;
                    }
                }
            }
            break;
        }
    }

    if is_seq {
        process_line(&first_line, min, max, opts, &mut batch, &mut stats)?;
        let mut line = String::new();
        loop {
            line.clear();
            let n = reader.read_line(&mut line)?;
            if n == 0 {
                break;
            }
            process_line(&line, min, max, opts, &mut batch, &mut stats)?;
            if batch.len() >= BATCH {
                flush_batch(proj, &mut batch, min, max, &mut interner, out, &mut stats)?;
            }
        }
        flush_batch(proj, &mut batch, min, max, &mut interner, out, &mut stats)?;
    } else {
        // Re-open and parse as standard GeoJSON (FeatureCollection or single Feature).
        drop(reader);
        let file = File::open(path).with_context(|| format!("opening {}", path.display()))?;
        let root: Value = serde_json::from_reader(BufReader::with_capacity(1 << 20, file))
            .with_context(|| format!("parsing GeoJSON {}", path.display()))?;
        match root.get("type").and_then(Value::as_str) {
            Some("FeatureCollection") => {
                let features = root
                    .get("features")
                    .and_then(Value::as_array)
                    .context("GeoJSON FeatureCollection missing 'features' array")?;
                for feat in features {
                    ingest_feature(feat, min, max, opts, &mut batch, &mut stats);
                    if batch.len() >= BATCH {
                        flush_batch(proj, &mut batch, min, max, &mut interner, out, &mut stats)?;
                    }
                }
                flush_batch(proj, &mut batch, min, max, &mut interner, out, &mut stats)?;
            }
            Some("Feature") => {
                ingest_feature(&root, min, max, opts, &mut batch, &mut stats);
                flush_batch(proj, &mut batch, min, max, &mut interner, out, &mut stats)?;
            }
            other => bail!("unsupported GeoJSON top-level type: {other:?}"),
        }
    }

    let table = interner.into_table();
    stats.features = table.len() as u64;
    Ok((table, stats))
}

fn process_line(line: &str, min: u8, max: u8, opts: &Options, batch: &mut Vec<Feature>, stats: &mut Stats) -> Result<()> {
    let trimmed = line.trim_start_matches('\u{1e}').trim();
    if trimmed.is_empty() {
        return Ok(());
    }
    let val: Value = serde_json::from_str(trimmed).context("parsing GeoJSONSeq feature line")?;
    ingest_feature(&val, min, max, opts, batch, stats);
    Ok(())
}

fn ingest_feature(val: &Value, min: u8, max: u8, opts: &Options, batch: &mut Vec<Feature>, stats: &mut Stats) {
    stats.features_in += 1;
    let Some(geom_val) = val.get("geometry").filter(|g| !g.is_null()) else {
        stats.skipped += 1;
        return;
    };
    let geoms = crate::vector::geom::one_of(parse_geometry(geom_val));
    if geoms.is_empty() {
        stats.skipped += 1;
        return;
    }
    let props_obj = val.get("properties").and_then(Value::as_object);
    let class = classify(props_obj, min, max, opts);
    for geom in geoms {
        batch.push(Feature { class: class.clone(), geom });
    }
}

/// Map a GeoJSON feature's properties to a [`Class`] in the layers of `opts`.
///
/// Recognizes `layer`, `kind`, `kind_detail`, `class` (with landcover normalization such as
/// Daylight Landcover / ESA WorldCover `tree` -> `forest`, `shrub`/`grass` -> `grass`, etc.),
/// `name`/`NAME`, `ref`, `min_order`, and `max_order`.
pub fn classify(props: Option<&serde_json::Map<String, Value>>, min: u8, max: u8, opts: &Options) -> Class {
    let get_str = |k: &str| -> Option<&str> {
        props.and_then(|m| m.get(k)).and_then(Value::as_str).filter(|s| !s.is_empty())
    };
    let get_u8 = |k: &str| -> Option<u8> {
        props.and_then(|m| m.get(k)).and_then(Value::as_u64).and_then(|v| u8::try_from(v).ok())
    };

    let layer = get_str("layer").and_then(|l| layer_id(opts.layers, l)).unwrap_or(opts.layer);
    let (kind, kind_detail) = if let Some(k) = get_str("kind") {
        (k.to_string(), get_str("kind_detail").map(str::to_string))
    } else if let Some(raw) = get_str("class") {
        let (mapped, detail) = map_landcover_class(raw);
        let detail = get_str("kind_detail").map(str::to_string).or(detail);
        (mapped, detail)
    } else if let Some(k) = &opts.kind {
        (k.clone(), get_str("kind_detail").map(str::to_string))
    } else {
        (opts.layers[layer as usize].to_string(), get_str("kind_detail").map(str::to_string))
    };

    let feat_min = get_u8("min_order").map(|v| v.clamp(min, max)).unwrap_or(min);
    let feat_max = get_u8("max_order").map(|v| v.clamp(feat_min, max)).unwrap_or(max);

    let mut p = Props::new().with("kind", kind);
    if let Some(d) = kind_detail {
        p.set("kind_detail", d, 0);
    }
    if let Some(n) = get_str("name").or_else(|| get_str("NAME")) {
        p.set("name", n, feat_min);
    }
    if let Some(r) = get_str("ref") {
        p.set("ref", r, feat_min);
    }
    if let Some(l) = props.and_then(|m| m.get("layer")).and_then(Value::as_i64) {
        p.set("layer", l, 0);
    }

    Class {
        layer,
        props: p,
        min: feat_min,
        max: feat_max,
        min_px: None,
    }
}

/// Normalize common landcover class names (e.g., Daylight Landcover / ESA WorldCover) to the
/// `kind` vocabulary used by EqualTiles styles (`forest`, `grass`, `farmland`, `wetland`, etc.).
fn map_landcover_class(raw: &str) -> (String, Option<String>) {
    let lower = raw.to_ascii_lowercase();
    let mapped = match lower.as_str() {
        "tree" | "trees" | "forest" | "wood" | "mangroves" | "mangrove" => "forest",
        "shrub" | "shrubland" | "grass" | "grassland" | "herbaceous" | "moss" | "moss_and_lichen" => "grass",
        "crop" | "cropland" | "farmland" => "farmland",
        "wetland" | "herbaceous_wetland" => "wetland",
        "urban" | "built" | "built_up" => "residential",
        "snow" | "ice" | "snow_and_ice" => "glacier",
        "water" | "permanent_water" => "water",
        "bare" | "barren" | "sand" | "desert" => "sand",
        _ => return (raw.to_string(), None),
    };
    let detail = if mapped == lower { None } else { Some(raw.to_string()) };
    (mapped.to_string(), detail)
}

fn parse_pt(v: &Value) -> Option<Pt> {
    let arr = v.as_array()?;
    if arr.len() < 2 {
        return None;
    }
    let lon = arr[0].as_f64()?;
    let lat = arr[1].as_f64()?;
    if !lon.is_finite() || !lat.is_finite() {
        return None;
    }
    Some([lon, lat])
}

fn parse_pts(v: &Value) -> Vec<Pt> {
    let Some(arr) = v.as_array() else { return vec![] };
    arr.iter().filter_map(parse_pt).collect()
}

/// Normalize a ring: close it if open, reject degenerate rings, and orient CCW (`counter = true`)
/// or CW (`counter = false`) in longitude/latitude.
fn normalize_ring(mut ring: Vec<Pt>, counter: bool) -> Option<Vec<Pt>> {
    if ring.len() < 3 {
        return None;
    }
    if ring.first() != ring.last() {
        ring.push(ring[0]);
    }
    if ring.len() < 4 {
        return None;
    }
    let area = signed_area(&ring);
    if area == 0.0 || !area.is_finite() {
        return None;
    }
    if (area > 0.0) != counter {
        ring.reverse();
    }
    Some(ring)
}

fn parse_polygon(rings_val: &Value) -> Option<Polygon> {
    let rings = rings_val.as_array()?;
    let outer = normalize_ring(parse_pts(rings.first()?), true)?;
    let holes: Vec<Vec<Pt>> = rings[1..].iter().filter_map(|r| normalize_ring(parse_pts(r), false)).collect();
    Some((outer, holes))
}

/// Parse a GeoJSON Geometry object into one or more [`Geom`] values.
pub fn parse_geometry(v: &Value) -> Vec<Geom> {
    let Some(ty) = v.get("type").and_then(Value::as_str) else {
        return vec![];
    };
    match ty {
        "Point" => v.get("coordinates").and_then(parse_pt).map(|p| vec![Geom::Point(p)]).unwrap_or_default(),
        "MultiPoint" => v.get("coordinates").map(parse_pts).unwrap_or_default().into_iter().map(Geom::Point).collect(),
        "LineString" => {
            let pts = v.get("coordinates").map(parse_pts).unwrap_or_default();
            if pts.len() >= 2 { vec![Geom::Line(pts)] } else { vec![] }
        }
        "MultiLineString" => v
            .get("coordinates")
            .and_then(Value::as_array)
            .map(|ls| {
                ls.iter()
                    .map(parse_pts)
                    .filter(|pts| pts.len() >= 2)
                    .map(Geom::Line)
                    .collect()
            })
            .unwrap_or_default(),
        "Polygon" => v
            .get("coordinates")
            .and_then(parse_polygon)
            .map(|p| vec![Geom::Area(vec![p])])
            .unwrap_or_default(),
        "MultiPolygon" => {
            let polys: Vec<Polygon> = v
                .get("coordinates")
                .and_then(Value::as_array)
                .map(|ps| ps.iter().filter_map(parse_polygon).collect())
                .unwrap_or_default();
            if polys.is_empty() { vec![] } else { vec![Geom::Area(polys)] }
        }
        "GeometryCollection" => v
            .get("geometries")
            .and_then(Value::as_array)
            .map(|gs| gs.iter().flat_map(parse_geometry).collect())
            .unwrap_or_default(),
        _ => vec![],
    }
}
