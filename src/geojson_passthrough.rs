//! Opt-in GeoJSON Lines profile with input-defined tile layers and scalar attributes.
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs::File;
use std::io::{BufRead, BufReader};
use std::ops::RangeInclusive;
use std::path::Path;
use std::sync::Arc;

use anyhow::{Context, Result, bail, ensure};

mod attribute_spool;
use attribute_spool::AttributeSpool;
use cosmotiler::core::bundle::{self, BundleSpec, FaceWriters};
use cosmotiler::core::projection::TileProjection;
use cosmotiler::vector::geom::signed_area;
use cosmotiler::vector::props::Props;
use cosmotiler::vector::schema::Class;
use cosmotiler::vector::sources::{geojson, osm::Feature};
use cosmotiler::vector::spill::Spill;
use cosmotiler::vector::tiler::{self, FaceFeature, FaceGeom, MltProfile, Piece, TileFeature, TileGeom};
use mlt_core::{LayerWriter, PropKind};
use rayon::prelude::*;
use serde_json::Value;

type Attributes = Vec<(usize, Scalar)>;

enum Scalar {
    String(Box<str>),
    Bool(bool),
    Int(i64),
    Float(f64),
}

const FEATURES_PER_BATCH: usize = 512;

/// No minimum size at any order.
const ANY_SIZE: [(u8, f64); 1] = [(u8::MAX, 0.0)];

/// An input record: a geometry for each part, all with the same class.
struct Record {
    id: u32,
    /// The record gives `min_order` or `max_order`: it is in all of these orders, however small.
    /// Others are left out below the highest order while under 2x2 pixels, as in the schemas.
    named: bool,
    parts: Vec<Feature>,
}

#[derive(Default)]
struct PropertyNames {
    lookup: HashMap<Arc<str>, usize>,
    by_id: Vec<Arc<str>>,
}

impl PropertyNames {
    fn id(&mut self, name: &str) -> usize {
        if let Some(&id) = self.lookup.get(name) {
            return id;
        }
        let id = self.by_id.len();
        let name = Arc::<str>::from(name);
        self.by_id.push(Arc::clone(&name));
        self.lookup.insert(name, id);
        id
    }
}

pub struct Options<'a> {
    pub orders: RangeInclusive<u8>,
    /// Tiles in every `order_step`-th of them only.
    pub order_step: u8,
    pub default_layer: &'a str,
    pub attribution: String,
    pub profile: MltProfile,
    pub equaltiles: &'static cosmotiler::core::equaltiles::Spec,
}

pub fn run(
    input: &Path,
    output: &Path,
    cache: &Path,
    projection: &dyn TileProjection,
    mut spill: Spill,
    options: Options<'_>,
) -> Result<()> {
    ensure!(
        matches!(
            input.extension().and_then(|ext| ext.to_str()),
            Some("geojsonl" | "ndjson")
        ),
        "--geojson-passthrough currently accepts .geojsonl or .ndjson"
    );
    // One .equat file replaces an older one, as with the schemas; a bundle needs a new directory.
    let equat = output.extension().is_some_and(|ext| ext == "equat");
    ensure!(
        equat || !output.try_exists()?,
        "output already exists: {}",
        output.display()
    );
    let parent = output
        .parent()
        .filter(|path| !path.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    std::fs::create_dir_all(parent)?;
    let staging = tempfile::Builder::new()
        .prefix(".geojson-")
        .tempdir_in(parent)?;
    // The temporary directory is its owner's alone: the bundle is one inside it, with the
    // permissions of any other directory.
    let bundle_dir = staging.path().join("bundle");

    let mut layers = Vec::new();
    let mut layer_ids = BTreeMap::new();
    // Piece IDs address a scratch file. Only properties needed by the current bucket are loaded.
    let mut attributes = AttributeSpool::new(cache)?;
    let mut property_names = PropertyNames::default();
    // JSON has one kind of number: a column with a fraction anywhere is floating-point everywhere.
    let mut fractions = HashSet::<(u8, usize)>::new();
    let mut batch = Vec::with_capacity(FEATURES_PER_BATCH);
    for (index, line) in BufReader::new(File::open(input)?).lines().enumerate() {
        let line = line?;
        let line = line.trim_start_matches('\u{1e}').trim();
        if line.is_empty() {
            continue;
        }
        let mut add = || -> Result<()> {
            let feature: Value = serde_json::from_str(line)?;
            ensure!(
                feature.get("type").and_then(Value::as_str) == Some("Feature"),
                "expected a GeoJSON Feature"
            );
            let empty = serde_json::Map::new();
            let props = match feature.get("properties") {
                None | Some(Value::Null) => &empty,
                Some(Value::Object(props)) => props,
                _ => bail!("properties must be an object or null"),
            };
            let named = ["min_order", "max_order"].iter().any(|k| props.get(*k).is_some_and(|v| !v.is_null()));
            let requested_min = order(props.get("min_order"), "min_order", 0)?;
            let requested_max = order(props.get("max_order"), "max_order", 24)?;
            ensure!(
                requested_min <= requested_max,
                "min_order exceeds max_order"
            );
            let min = requested_min.max(*options.orders.start());
            let max = requested_max.min(*options.orders.end());
            if min > max {
                return Ok(());
            }
            let name = match props.get("layer") {
                None | Some(Value::Null) => options.default_layer,
                Some(Value::String(name)) if !name.is_empty() => name,
                Some(Value::String(_)) => bail!("layer name must not be empty"),
                // A numeric layer can carry stacking information in source data.
                Some(_) => options.default_layer,
            };
            let layer = match layer_ids.get(name) {
                Some(&layer) => layer,
                None => {
                    let id = u8::try_from(layers.len()).context("more than 256 layers")?;
                    layers.push(name.to_owned());
                    layer_ids.insert(name.to_owned(), id);
                    id
                }
            };
            let values = props
                .iter()
                .filter(|(_, value)| !value.is_null())
                .map(|(name, value)| {
                    Ok((
                        property_names.id(name),
                        scalar(value).with_context(|| format!("property {name:?}"))?,
                    ))
                })
                .collect::<Result<Attributes>>()?;
            let geoms = feature
                .get("geometry")
                .map(geojson::parse_geometry)
                .unwrap_or_default();
            ensure!(!geoms.is_empty(), "missing or unsupported geometry");
            fractions.extend(values.iter().filter(|(_, v)| matches!(v, Scalar::Float(_))).map(|(key, _)| (layer, *key)));
            let id = attributes.append(&values)?;
            let class = Class {
                layer,
                props: Props::new(),
                min,
                max,
                min_px: None,
            };
            let parts = geoms.into_iter().map(|geom| Feature { class: class.clone(), geom }).collect();
            batch.push(Record { id, named, parts });
            Ok(())
        };
        add().with_context(|| format!("{}:{}", input.display(), index + 1))?;
        if batch.len() >= FEATURES_PER_BATCH {
            flush_batch(projection, &mut batch, &options.orders, &mut spill)?;
        }
    }
    flush_batch(projection, &mut batch, &options.orders, &mut spill)?;
    attributes.finish_writing()?;
    drop(property_names.lookup);

    let names = layers.iter().map(String::as_str).collect::<Vec<_>>();
    let spec = BundleSpec::vector_mlt_layers(
        *options.orders.start(),
        *options.orders.end(),
        options.attribution,
        &names,
    )
    .with_order_step(options.order_step)
    .with_projection(projection)
    .with_equaltiles(options.equaltiles);
    let mut writer = FaceWriters::with_spec(&bundle_dir, cache, spec.clone())?;
    for bucket in spill.finish()?.iter() {
        let pieces = bucket.read()?;
        let mut ids = pieces
            .iter()
            .map(|(_, feature)| feature.props)
            .collect::<Vec<_>>();
        ids.sort_unstable();
        ids.dedup();
        let mut bucket_attributes = Vec::with_capacity(ids.len());
        for &id in &ids {
            bucket_attributes.push(attributes.read(id)?);
        }
        let mut tiles = BTreeMap::new();
        for (key, mut feature) in pieces {
            feature.props = ids
                .binary_search(&feature.props)
                .expect("bucket property ID") as u32;
            tiles.entry(key).or_insert_with(Vec::new).push(feature);
        }
        let tiles = tiles.into_iter().collect::<Vec<_>>();
        for group in tiles.chunks(512) {
            let encoded = group
                .par_iter()
                .map(|&((order, face, ix, iy), ref features)| {
                    let bytes = encode_tile(
                        features,
                        &bucket_attributes,
                        &property_names.by_id,
                        &layers,
                        &fractions,
                        options.profile,
                    )
                    .with_context(|| format!("face {face}, order {order}, cell {ix}/{iy}"))?;
                    bundle::gzip(&bytes)
                })
                .collect::<Result<Vec<_>>>()?;
            for (&((order, face, ix, iy), _), bytes) in group.iter().zip(encoded) {
                writer.add(face, order, ix, iy, &bytes)?;
            }
        }
    }
    let source = format!("{} (cosmotiler {})", source_name(input), env!("CARGO_PKG_VERSION"));
    if equat {
        writer.finish_equat(output, &source)?;
        return Ok(());
    }
    bundle::write_index_with_spec(&bundle_dir, &writer.finish()?, &spec, &source)?;
    ensure!(
        !output.try_exists()?,
        "output already exists: {}",
        output.display()
    );
    std::fs::rename(&bundle_dir, output)?;
    Ok(())
}

fn source_name(input: &Path) -> String {
    input
        .file_name()
        .unwrap_or(input.as_os_str())
        .to_string_lossy()
        .into_owned()
}

fn flush_batch(
    projection: &dyn TileProjection,
    batch: &mut Vec<Record>,
    orders: &RangeInclusive<u8>,
    spill: &mut Spill,
) -> Result<()> {
    let blocks = batch
        .par_chunks(64)
        .map(|records| records.iter().flat_map(|r| pieces_of(projection, r, orders)).collect::<Vec<_>>())
        .collect::<Vec<_>>();
    for block in blocks {
        spill.add(block)?;
    }
    batch.clear();
    Ok(())
}

/// A record cut into tiles, with a mark of one unit in place of what is too small for the grid at
/// an order it has to be in.
fn pieces_of(projection: &dyn TileProjection, record: &Record, orders: &RangeInclusive<u8>) -> Vec<Piece> {
    let (first, last) = (*orders.start(), *orders.end());
    let fragments: Vec<FaceFeature> = record.parts.iter().flat_map(|f| tiler::project_one_with(projection, f, record.id).0).collect();
    let mut pieces = Vec::<Piece>::new();
    for f in &fragments {
        if record.named {
            // The tiler has a minimum size of its own at the last order: put that out of reach.
            pieces.extend(tiler::pieces_of_sized(f, first, last + 1, Some(&ANY_SIZE)));
        } else {
            pieces.extend(tiler::pieces_of(f, first, last));
        }
    }
    pieces.retain_mut(|(_, f)| match &mut f.geom {
        TileGeom::Polygons(polygons) => {
            polygons.retain(|rings| rings.first().is_some_and(|ring| has_area(ring)));
            !polygons.is_empty()
        }
        _ => true,
    });
    if let Some(f) = fragments.first() {
        let (min, max) = (f.min.max(first), f.max.min(last));
        for k in min..=max {
            if (record.named || k == last) && !pieces.iter().any(|(key, _)| key.0 == k) {
                pieces.extend(mark(f, k));
            }
        }
    }
    pieces
}

fn has_area(ring: &[[i32; 2]]) -> bool {
    signed_area(&ring.iter().map(|p| p.map(f64::from)).collect::<Vec<_>>()) != 0.0
}

/// The smallest line or square of the grid at order `k`, where the feature is.
fn mark(f: &FaceFeature, k: u8) -> Option<Piece> {
    let at = match &f.geom {
        FaceGeom::Point(p) => p,
        FaceGeom::Lines(lines) => lines.first()?.first()?,
        FaceGeom::Polygons(polygons) => polygons.first()?.0.first()?,
    };
    let tiles = 1u32 << k;
    let extent = tiler::EXTENT as i32;
    // The tile, and the unit of its grid that has room for one more.
    let cell = |v: f64| {
        let t = ((v * f64::from(tiles)) as u32).min(tiles - 1);
        (t, (((v * f64::from(tiles) - f64::from(t)) * tiler::EXTENT) as i32).clamp(0, extent - 1))
    };
    let ((ix, x), (iy, y)) = (cell(at[0]), cell(at[1]));
    let geom = match &f.geom {
        FaceGeom::Point(_) => TileGeom::Point([x, y]),
        FaceGeom::Lines(_) => TileGeom::Lines(vec![vec![[x, y], [x + 1, y]]]),
        FaceGeom::Polygons(_) => TileGeom::Polygons(vec![vec![vec![[x, y], [x + 1, y], [x + 1, y + 1], [x, y + 1], [x, y]]]]),
    };
    Some(((k, f.face, ix, iy), TileFeature { layer: f.layer, props: f.props, geom }))
}

fn order(value: Option<&Value>, name: &str, default: u8) -> Result<u8> {
    match value {
        None | Some(Value::Null) => Ok(default),
        Some(value) => value
            .as_u64()
            .filter(|&order| order <= 24)
            .map(|order| order as u8)
            .with_context(|| format!("{name} must be an integer in 0..=24")),
    }
}

fn scalar(value: &Value) -> Result<Scalar> {
    Ok(match value {
        Value::String(value) => Scalar::String(value.as_str().into()),
        Value::Bool(value) => Scalar::Bool(*value),
        Value::Number(value) if value.is_i64() => Scalar::Int(value.as_i64().unwrap()),
        Value::Number(value) if value.is_f64() => Scalar::Float(value.as_f64().unwrap()),
        _ => bail!("expected a string, boolean, signed 64-bit integer, or floating-point number"),
    })
}

fn kind(value: &Scalar) -> PropKind {
    match value {
        Scalar::String(_) => PropKind::Str,
        Scalar::Bool(_) => PropKind::Bool,
        Scalar::Int(_) => PropKind::I64,
        Scalar::Float(_) => PropKind::F64,
    }
}

fn encode_tile(
    features: &[TileFeature],
    attributes: &[Attributes],
    property_names: &[Arc<str>],
    layers: &[String],
    fractions: &HashSet<(u8, usize)>,
    profile: MltProfile,
) -> Result<Vec<u8>> {
    let mut output = Vec::new();
    let mut by_layer = BTreeMap::<u8, Vec<&TileFeature>>::new();
    for feature in features {
        by_layer.entry(feature.layer).or_default().push(feature);
    }
    for (layer, features) in by_layer {
        let mut writer = LayerWriter::new(&layers[usize::from(layer)], tiler::EXTENT as u32)?;
        let mut columns = BTreeMap::new();
        for feature in &features {
            for (key, value) in &attributes[feature.props as usize] {
                let ty = match value {
                    Scalar::Int(_) if fractions.contains(&(layer, *key)) => PropKind::F64,
                    _ => kind(value),
                };
                let name = &property_names[*key];
                match columns.get(key) {
                    Some(&(_, old)) => ensure!(old == ty, "mixed types in column {name:?}"),
                    None => {
                        columns.insert(*key, (writer.add_property(name.as_ref(), ty)?, ty));
                    }
                }
            }
        }
        for feature in features {
            let mut output = writer.feature(feature.geom.geometry_type());
            feature.geom.write_geometry(&mut output)?;
            for (key, value) in &attributes[feature.props as usize] {
                let (column, ty) = columns[key];
                match value {
                    Scalar::String(value) => output.property(column, &**value)?,
                    Scalar::Bool(value) => output.property(column, *value)?,
                    Scalar::Int(value) if ty == PropKind::F64 => output.property(column, *value as f64)?,
                    Scalar::Int(value) => output.property(column, *value)?,
                    Scalar::Float(value) => output.property(column, *value)?,
                };
            }
            output.finish()?;
        }
        output.extend(writer.encode(profile.config())?);
    }
    Ok(output)
}
