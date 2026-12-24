use std::collections::BTreeMap;
use std::process::Command;

use cosmotiler::core::{
    body::Grs80,
    projection::{HealpixAuthalic, TileProjection},
};
use mlt_core::geojson::FeatureCollection;
use mlt_core::{Decoder, Parser};
use pmtiles::{PmTilesReader, TileCoord};
use serde_json::json;

#[test]
fn keeps_custom_layers_and_attributes_only_in_selected_orders() {
    let dir = tempfile::tempdir().unwrap();
    let input = dir.path().join("test.geojsonl");
    let output = dir.path().join("bundle");
    let fixture = [
        ("mesh-free/地物", "selected", 10, 12),
        ("another layer", "all-requested", 10, 13),
        ("mesh-free/地物", "above", 14, 15),
        ("mesh-free/地物", "below", 8, 9),
    ]
    .map(|(layer, name, min, max)| {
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
    });
    std::fs::write(&input, fixture.join("\n")).unwrap();
    let result = Command::new(env!("CARGO_BIN_EXE_cosmotiler"))
        .arg("vector")
        .arg(&input)
        .arg(&output)
        .args([
            "--geojson-passthrough",
            "--projection",
            "healpix",
            "--ellipsoid",
            "grs80",
            "--min-order",
            "11",
            "--max-order",
            "13",
            "--cache",
        ])
        .arg(dir.path().join("cache"))
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );

    let index: serde_json::Value =
        serde_json::from_slice(&std::fs::read(output.join("index.json")).unwrap()).unwrap();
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
            let coord =
                TileCoord::new(order, (point.x * side) as u32, (point.y * side) as u32).unwrap();
            let Some(payload) = archive.get_tile_decompressed(coord).unwrap() else {
                continue;
            };
            let mut parser = Parser::default();
            let mut decoder = Decoder::default();
            let layers = parser
                .parse_layers(&payload)
                .unwrap()
                .into_iter()
                .map(|layer| layer.decode_all(&mut decoder).unwrap())
                .collect::<Vec<_>>();
            let collection = FeatureCollection::from_layers(layers, &mut decoder).unwrap();
            for item in collection.features {
                let props = &item.properties;
                assert_eq!(props["src_custom"], "値");
                assert_eq!(props["signed"], -4);
                assert_eq!(props["ratio"], 0.7);
                assert_eq!(props["flag"], true);
                assert_eq!(props["_private_source_data"], "kept");
                assert_eq!(props["_layer"], props["layer"]);
                seen.entry(coord.z())
                    .or_default()
                    .push(props["name"].as_str().unwrap().to_owned());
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
    let records = [
        json!({"type": "Feature", "geometry": point, "properties": {"check": 5}}),
        json!({"type": "Feature", "geometry": point, "properties": {"check": "five"}}),
    ];
    std::fs::write(&input, format!("{}\n{}\n", records[0], records[1])).unwrap();
    let result = Command::new(env!("CARGO_BIN_EXE_cosmotiler"))
        .arg("vector")
        .arg(&input)
        .arg(&output)
        .args([
            "--geojson-passthrough",
            "--projection",
            "healpix",
            "--min-order",
            "11",
            "--max-order",
            "11",
            "--cache",
        ])
        .arg(dir.path().join("cache"))
        .output()
        .unwrap();
    assert!(!result.status.success());
    assert!(String::from_utf8_lossy(&result.stderr).contains("mixed types"));
    assert!(!output.exists());
}
