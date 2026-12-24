//! Opt-in GeoJSON Lines profile with input-defined tile layers and scalar attributes.
use std::collections::BTreeMap;
use std::fs::File;
use std::io::{BufRead, BufReader};
use std::ops::RangeInclusive;
use std::path::Path;

use anyhow::{Context, Result, bail, ensure};
use cosmotiler::core::bundle::{self, BundleSpec, FaceWriters};
use cosmotiler::core::projection::TileProjection;
use cosmotiler::vector::props::{Props, Val};
use cosmotiler::vector::schema::Class;
use cosmotiler::vector::sources::{geojson, osm::Feature};
use cosmotiler::vector::spill::Spill;
use cosmotiler::vector::tiler::{self, MltProfile, TileFeature};
use mlt_core::{LayerWriter, PropKind};
use serde_json::Value;

type Attributes = BTreeMap<String, Val>;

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
    let mut layers = Vec::new();
    let mut layer_ids = BTreeMap::new();
    // Property values are owned by the run. Piece IDs refer to this table even after spill.
    let mut attributes = Vec::new();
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
                _ => bail!("layer must be a non-empty string"),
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
                        name.clone(),
                        scalar(value).with_context(|| format!("property {name:?}"))?,
                    ))
                })
                .collect::<Result<Attributes>>()?;
            let geoms = feature
                .get("geometry")
                .map(geojson::parse_geometry)
                .unwrap_or_default();
            ensure!(!geoms.is_empty(), "missing or unsupported geometry");
            let id = u32::try_from(attributes.len()).context("too many input features")?;
            attributes.push(values);
            let class = Class {
                layer,
                props: Props::new(),
                min,
                max,
                min_px: None,
            };
            for geom in geoms {
                let (projected, _) = tiler::project_one_with(
                    projection,
                    &Feature {
                        class: class.clone(),
                        geom,
                    },
                    id,
                );
                for fragment in &projected {
                    spill.add(
                        tiler::pieces_of(fragment, *options.orders.start(), *options.orders.end())
                            .collect(),
                    )?;
                }
            }
            Ok(())
        };
        add().with_context(|| format!("{}:{}", input.display(), index + 1))?;
    }

    let names = layers.iter().map(String::as_str).collect::<Vec<_>>();
    let spec = BundleSpec::vector_mlt_layers(
        *options.orders.start(),
        *options.orders.end(),
        options.attribution,
        &names,
    )
    .with_projection(projection);
    let mut writer = FaceWriters::with_spec(output, cache, spec.clone())?;
    for bucket in spill.finish()?.iter() {
        let mut tiles = BTreeMap::new();
        for (key, feature) in bucket.read()? {
            tiles.entry(key).or_insert_with(Vec::new).push(feature);
        }
        for ((order, face, ix, iy), features) in tiles {
            let bytes = encode_tile(&features, &attributes, &layers, options.profile)
                .with_context(|| format!("face {face}, order {order}, cell {ix}/{iy}"))?;
            writer.add(face, order, ix, iy, &bundle::gzip(&bytes)?)?;
        }
    }
    bundle::write_index_with_spec(
        output,
        &writer.finish()?,
        &spec,
        &input.display().to_string(),
    )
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

fn scalar(value: &Value) -> Result<Val> {
    Ok(match value {
        Value::String(value) => Val::from(value.as_str()),
        Value::Bool(value) => Val::Bool(*value),
        Value::Number(value) if value.is_i64() => Val::Int(value.as_i64().unwrap()),
        Value::Number(value) if value.is_f64() => Val::Float(value.as_f64().unwrap()),
        _ => bail!("expected a string, boolean, signed 64-bit integer, or floating-point number"),
    })
}

fn kind(value: &Val) -> PropKind {
    match value {
        Val::Str(_) => PropKind::Str,
        Val::Bool(_) => PropKind::Bool,
        Val::Int(_) => PropKind::I64,
        Val::Float(_) => PropKind::F64,
    }
}

fn encode_tile(
    features: &[TileFeature],
    attributes: &[Attributes],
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
            for (name, value) in &attributes[feature.props as usize] {
                let ty = kind(value);
                match columns.get(name) {
                    Some(&(_, old)) => ensure!(old == ty, "mixed types in column {name:?}"),
                    None => {
                        columns.insert(name, (writer.add_property(name, ty)?, ty));
                    }
                }
            }
        }
        for feature in features {
            let mut output = writer.feature(feature.geom.geometry_type());
            feature.geom.write_geometry(&mut output)?;
            for (name, value) in &attributes[feature.props as usize] {
                let (column, _) = columns[name];
                match value {
                    Val::Str(value) => output.property(column, &**value)?,
                    Val::Bool(value) => output.property(column, *value)?,
                    Val::Int(value) => output.property(column, *value)?,
                    Val::Float(value) => output.property(column, *value)?,
                };
            }
            output.finish()?;
        }
        output.extend(writer.encode(profile.config())?);
    }
    Ok(output)
}
