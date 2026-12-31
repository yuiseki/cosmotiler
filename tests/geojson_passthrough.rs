use std::collections::BTreeMap;
use std::process::Command;

use cosmotiler::core::{
    body::Grs80,
    projection::{HealpixAuthalic, TileProjection},
};
use mlt_core::geo_types::Geometry;
use mlt_core::geojson::FeatureCollection;
use mlt_core::{Decoder, Parser};
use pmtiles::{PmTilesReader, TileCoord};
use serde_json::json;

#[test]
fn keeps_custom_layers_and_attributes_only_in_selected_orders() {
    let dir = tempfile::tempdir().unwrap();
    let input = dir.path().join("test.geojsonl");
    let output = dir.path().join("bundle");
    let fixture = [("mesh-free/地物", "selected", 10, 12), ("another layer", "all-requested", 10, 13), ("mesh-free/地物", "above", 14, 15), ("mesh-free/地物", "below", 8, 9)].map(
        |(layer, name, min, max)| {
            json!({
                "type": "Feature",
                "geometry": {"type": "Point", "coordinates": [24.735, 59.436]},
                "properties": {
                    "layer": layer, "name": name, "min_order": min, "max_order": max,
                    "src_custom": "値", "signed": -4, "ratio": 0.7, "flag": true,
                    "_private_source_data": "kept"
                }
            })
            .to_string()
        },
    );
    std::fs::write(&input, fixture.join("\n")).unwrap();
    let result = Command::new(env!("CARGO_BIN_EXE_cosmotiler"))
        .arg("vector")
        .arg(&input)
        .arg(&output)
        .args(["--geojson-passthrough", "--projection", "healpix", "--ellipsoid", "grs80", "--min-order", "11", "--max-order", "13", "--cache"])
        .arg(dir.path().join("cache"))
        .output()
        .unwrap();
    assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));

    let index: serde_json::Value = serde_json::from_slice(&std::fs::read(output.join("index.json")).unwrap()).unwrap();
    assert_eq!(index["lat"], "authalic");
    assert_eq!(index["ellipsoid"], "GRS80");
    let mut seen = BTreeMap::<u8, Vec<String>>::new();
    let point = HealpixAuthalic::new(&Grs80).to_face(24.735, 59.436);
    assert_eq!(index["tiles"], 3);
    assert_eq!(index["faces"].as_array().unwrap().len(), 1);
    for face in index["faces"].as_array().unwrap() {
        assert_eq!(face["face"], point.face);
        let path = output.join(face["file"].as_str().unwrap());
        let archive = PmTilesReader::new_with_path(path).unwrap();
        for order in 8..=15 {
            let side = f64::from(1u32 << order);
            let coord = TileCoord::new(order, (point.x * side) as u32, (point.y * side) as u32).unwrap();
            let Some(payload) = archive.get_tile_decompressed(coord).unwrap() else {
                continue;
            };
            let mut parser = Parser::default();
            let mut decoder = Decoder::default();
            let layers = parser.parse_layers(&payload).unwrap().into_iter().map(|layer| layer.decode_all(&mut decoder).unwrap()).collect::<Vec<_>>();
            let collection = FeatureCollection::from_layers(layers, &mut decoder).unwrap();
            for item in collection.features {
                let props = &item.properties;
                assert_eq!(props["src_custom"], "値");
                assert_eq!(props["signed"], -4);
                assert_eq!(props["ratio"], 0.7);
                assert_eq!(props["flag"], true);
                assert_eq!(props["_private_source_data"], "kept");
                assert_eq!(props["_layer"], props["layer"]);
                seen.entry(coord.z()).or_default().push(props["name"].as_str().unwrap().to_owned());
            }
        }
    }
    for names in seen.values_mut() {
        names.sort();
    }
    assert_eq!(
        seen,
        BTreeMap::from([
            (11, vec!["all-requested".to_owned(), "selected".to_owned()]),
            (12, vec!["all-requested".to_owned(), "selected".to_owned()]),
            (13, vec!["all-requested".to_owned()]),
        ])
    );
}

#[test]
fn invalid_attributes_leave_no_bundle() {
    let dir = tempfile::tempdir().unwrap();
    let input = dir.path().join("invalid.geojsonl");
    let output = dir.path().join("bundle");
    let point = json!({"type": "Point", "coordinates": [24.735, 59.436]});
    let records = [json!({"type": "Feature", "geometry": point, "properties": {"check": 5}}), json!({"type": "Feature", "geometry": point, "properties": {"check": "five"}})];
    std::fs::write(&input, format!("{}\n{}\n", records[0], records[1])).unwrap();
    let result = Command::new(env!("CARGO_BIN_EXE_cosmotiler"))
        .arg("vector")
        .arg(&input)
        .arg(&output)
        .args(["--geojson-passthrough", "--projection", "healpix", "--min-order", "11", "--max-order", "11", "--cache"])
        .arg(dir.path().join("cache"))
        .output()
        .unwrap();
    assert!(!result.status.success());
    assert!(String::from_utf8_lossy(&result.stderr).contains("mixed types"));
    assert!(!output.exists());
}

/// Bakes `records` with orders 4 to 8 into `name` in `dir`, with `--geojson-passthrough`.
fn bake(dir: &std::path::Path, records: &[serde_json::Value], name: &str) -> std::path::PathBuf {
    let (input, output) = (dir.join("in.geojsonl"), dir.join(name));
    std::fs::write(&input, records.iter().map(|r| r.to_string()).collect::<Vec<_>>().join("\n")).unwrap();
    let result = Command::new(env!("CARGO_BIN_EXE_cosmotiler"))
        .arg("vector")
        .arg(&input)
        .arg(&output)
        .args(["--geojson-passthrough", "--projection", "healpix", "--min-order", "4", "--max-order", "8", "--cache"])
        .arg(dir.join("cache"))
        .output()
        .unwrap();
    assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
    output
}

/// (order, properties, geometry type) of every feature of a bundle.
fn features(bundle: &std::path::Path) -> Vec<(u8, BTreeMap<String, serde_json::Value>, &'static str)> {
    let index: serde_json::Value = serde_json::from_slice(&std::fs::read(bundle.join("index.json")).unwrap()).unwrap();
    let mut out = vec![];
    for face in index["faces"].as_array().unwrap() {
        let archive = PmTilesReader::new_with_path(bundle.join(face["file"].as_str().unwrap())).unwrap();
        let coords = (4..=8u8).flat_map(|z| (0..1u32 << z).flat_map(move |x| (0..1u32 << z).map(move |y| (z, x, y))));
        for (z, x, y) in coords {
            let Some(payload) = archive.get_tile_decompressed(TileCoord::new(z, x, y).unwrap()).unwrap() else { continue };
            let (mut parser, mut decoder) = (Parser::default(), Decoder::default());
            let layers = parser.parse_layers(&payload).unwrap().into_iter().map(|l| l.decode_all(&mut decoder).unwrap()).collect::<Vec<_>>();
            for f in FeatureCollection::from_layers(layers, &mut decoder).unwrap().features {
                let geometry = match f.geometry {
                    Geometry::Point(_) => "Point",
                    Geometry::LineString(_) => "LineString",
                    Geometry::Polygon(_) => "Polygon",
                    _ => "other",
                };
                out.push((z, f.properties.into_iter().collect(), geometry));
            }
        }
    }
    out
}

/// A square and a line of `size` degrees, with `orders` in their properties.
fn small(size: f64, orders: serde_json::Value) -> Vec<serde_json::Value> {
    let (x, y) = (24.735, 59.436);
    let square = json!([[[x, y], [x + size, y], [x + size, y + size], [x, y + size], [x, y]]]);
    [("Polygon", square), ("LineString", json!([[x, y], [x + size, y + size]]))]
        .into_iter()
        .map(|(ty, coordinates)| json!({"type": "Feature", "geometry": {"type": ty, "coordinates": coordinates}, "properties": orders}))
        .collect()
}

fn orders_of(found: &[(u8, BTreeMap<String, serde_json::Value>, &'static str)], ty: &str) -> Vec<u8> {
    let mut orders: Vec<u8> = found.iter().filter(|f| f.2 == ty).map(|f| f.0).collect();
    orders.sort();
    orders
}

#[test]
fn a_feature_is_in_each_order_it_names_however_small() {
    // About 100 m, 1 m and a millimetre.
    for size in [1e-3, 1e-5, 1e-8] {
        let dir = tempfile::tempdir().unwrap();
        let found = features(&bake(dir.path(), &small(size, json!({"min_order": 5, "max_order": 8})), "b"));
        for ty in ["Polygon", "LineString"] {
            assert_eq!(orders_of(&found, ty), [5, 6, 7, 8], "{ty} of {size} degrees");
        }
    }
}

#[test]
fn a_small_feature_that_names_no_order_is_in_the_highest() {
    let dir = tempfile::tempdir().unwrap();
    let found = features(&bake(dir.path(), &small(1e-5, json!({})), "b"));
    for ty in ["Polygon", "LineString"] {
        assert_eq!(orders_of(&found, ty), [8], "{ty}");
    }
}

#[test]
fn whole_numbers_and_fractions_share_a_column() {
    let dir = tempfile::tempdir().unwrap();
    // Far apart: in different tiles.
    let record = |lon: f64, height: serde_json::Value| json!({"type": "Feature", "geometry": {"type": "Point", "coordinates": [lon, 35.0]}, "properties": {"height": height}});
    let found = features(&bake(dir.path(), &[record(139.0, json!(3)), record(139.0, json!(2.5)), record(20.0, json!(7))], "b"));
    let mut heights: Vec<f64> = found.iter().filter(|f| f.0 == 8).map(|f| f.1["height"].as_f64().unwrap()).collect();
    heights.sort_by(f64::total_cmp);
    assert_eq!(heights, [2.5, 3.0, 7.0]);
}

#[test]
fn passthrough_writes_one_equat_file_too() {
    let dir = tempfile::tempdir().unwrap();
    let records = small(0.5, json!({"min_order": 5}));
    let bundle = bake(dir.path(), &records, "b");
    let index: serde_json::Value = serde_json::from_slice(&std::fs::read(bundle.join("index.json")).unwrap()).unwrap();
    // Again over the file before: it is replaced.
    for _ in 0..2 {
        let bytes = std::fs::read(bake(dir.path(), &records, "a.equat")).unwrap();
        assert_eq!(&bytes[..5], b"equat");
        assert_eq!(index["tiles"].as_u64().unwrap(), u64::from_le_bytes(bytes[72..80].try_into().unwrap()));
    }
    assert!(!std::fs::read_dir(dir.path()).unwrap().any(|e| e.unwrap().file_name().to_string_lossy().starts_with('.')));
}

#[cfg(unix)]
#[test]
fn a_bundle_has_the_permissions_of_any_other_directory() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let bundle = bake(dir.path(), &small(0.5, json!({})), "b");
    let plain = dir.path().join("plain");
    std::fs::create_dir(&plain).unwrap();
    let mode = |p| std::fs::metadata(p).unwrap().permissions().mode();
    assert_eq!(mode(&bundle), mode(&plain));
}

// Check the actual PMTiles coordinates, including orders outside both endpoints.
// A single isolated point has exactly one tile at each retained order.
#[test]
fn stepped_bundle_contains_exactly_the_requested_orders() {
    let dir = tempfile::tempdir().unwrap();
    let input = dir.path().join("point.geojsonl");
    let record = json!({
        "type": "Feature", "geometry": {"type": "Point", "coordinates": [24.735, 59.436]},
        "properties": {"layer": "sample", "min_order": 0, "max_order": 16}
    });
    std::fs::write(&input, record.to_string()).unwrap();
    let point = HealpixAuthalic::new(&Grs80).to_face(24.735, 59.436);
    for (first, step, last) in [(0u8, 1u8, 4u8), (1, 2, 9), (3, 3, 15), (4, 4, 16)] {
        let out = dir.path().join(format!("step-{step}"));
        let result = Command::new(env!("CARGO_BIN_EXE_cosmotiler"))
            .arg("vector")
            .arg(&input)
            .arg(&out)
            .args(["--geojson-passthrough", "--projection", "healpix", "--ellipsoid", "grs80"])
            .args(["--min-order", &first.to_string(), "--max-order", &last.to_string(), "--order-step", &step.to_string(), "--cache"])
            .arg(dir.path().join("cache"))
            .output()
            .unwrap();
        assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
        let index: serde_json::Value = serde_json::from_slice(&std::fs::read(out.join("index.json")).unwrap()).unwrap();
        let faces = index["faces"].as_array().unwrap();
        assert_eq!(faces.len(), 1);
        assert_eq!(faces[0]["face"], point.face);
        let archive = PmTilesReader::new_with_path(out.join(faces[0]["file"].as_str().unwrap())).unwrap();
        let wanted: Vec<_> = (first..=last).step_by(usize::from(step)).collect();
        assert_eq!(index["tiles"], wanted.len());
        let found: Vec<_> = (0..=16)
            .filter(|&k| {
                let n = f64::from(1u32 << k);
                let coord = TileCoord::new(k, (point.x * n) as u32, (point.y * n) as u32).unwrap();
                archive.get_tile_decompressed(coord).unwrap().is_some()
            })
            .collect();
        assert_eq!(found, wanted);
    }
}
