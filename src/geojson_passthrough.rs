//! Opt-in GeoJSON Lines profile with input-defined tile layers and scalar attributes.
use std::collections::{BTreeMap, HashMap};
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
use cosmotiler::vector::props::Props;
use cosmotiler::vector::schema::Class;
use cosmotiler::vector::sources::{geojson, osm::Feature};
use cosmotiler::vector::spill::Spill;
use cosmotiler::vector::tiler::{self, MltProfile, Piece, TileFeature};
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
    pub default_layer: &'a str,
    pub attribution: String,
    pub profile: MltProfile,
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
    ensure!(
        !output.try_exists()?,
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

    let mut layers = Vec::new();
    let mut layer_ids = BTreeMap::new();
    // Piece IDs address a scratch file. Only properties needed by the current bucket are loaded.
    let mut attributes = AttributeSpool::new(cache)?;
    let mut property_names = PropertyNames::default();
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
            let id = attributes.append(&values)?;
            let class = Class {
                layer,
                props: Props::new(),
                min,
                max,
                min_px: None,
            };
            batch.extend(geoms.into_iter().map(|geom| {
                (
                    id,
                    Feature {
                        class: class.clone(),
                        geom,
                    },
                )
            }));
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
    .with_projection(projection);
    let mut writer = FaceWriters::with_spec(staging.path(), cache, spec.clone())?;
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
    bundle::write_index_with_spec(
        staging.path(),
        &writer.finish()?,
        &spec,
        &source_name(input),
    )?;
    ensure!(
        !output.try_exists()?,
        "output already exists: {}",
        output.display()
    );
    std::fs::rename(staging.path(), output)?;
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
    batch: &mut Vec<(u32, Feature)>,
    orders: &RangeInclusive<u8>,
    spill: &mut Spill,
) -> Result<()> {
    let blocks = batch
        .par_chunks(64)
        .map(|features| {
            let mut pieces = Vec::<Piece>::new();
            for (id, feature) in features {
                let (projected, _) = tiler::project_one_with(projection, feature, *id);
                for fragment in &projected {
                    pieces.extend(tiler::pieces_of(fragment, *orders.start(), *orders.end()));
                }
            }
            pieces
        })
        .collect::<Vec<_>>();
    for block in blocks {
        spill.add(block)?;
    }
    batch.clear();
    Ok(())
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
                let ty = kind(value);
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
                let (column, _) = columns[key];
                match value {
                    Scalar::String(value) => output.property(column, &**value)?,
                    Scalar::Bool(value) => output.property(column, *value)?,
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
