// Vector tiles go up to zoom 14 unless asked otherwise, as Planetiler does, and up to 16 when asked.

use std::path::Path;
use std::process::{Command, Output};

fn geojson(path: &Path) {
    let f = r#"{"type":"Feature","properties":{"kind":"forest"},"geometry":{"type":"Polygon","coordinates":[[[139.70,35.68],[139.71,35.68],[139.71,35.69],[139.70,35.69],[139.70,35.68]]]}}"#;
    std::fs::write(path, format!(r#"{{"type":"FeatureCollection","features":[{f}]}}"#)).unwrap();
}

fn run(dir: &Path, out: &str, extra: &[&str]) -> Output {
    let input = dir.join("a.geojson");
    geojson(&input);
    Command::new(env!("CARGO_BIN_EXE_equaltiles-builder-rs"))
        .arg("vector")
        .arg(&input)
        .arg(dir.join(out))
        .arg("--cache")
        .arg(dir.join("cache"))
        .args(extra)
        .output()
        .unwrap()
}

fn max_order(dir: &Path) -> u64 {
    let index: serde_json::Value = serde_json::from_slice(&std::fs::read(dir.join("index.json")).unwrap()).unwrap();
    index["maxOrder"].as_u64().unwrap()
}

#[test]
fn vector_tiles_go_to_zoom_14_by_default() {
    let d = tempfile::tempdir().unwrap();
    let o = run(d.path(), "out", &[]);
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    assert_eq!(max_order(&d.path().join("out")), 14);
}

#[test]
fn zoom_16_when_asked_and_no_further() {
    let d = tempfile::tempdir().unwrap();
    let o = run(d.path(), "out", &["--max-zoom", "16"]);
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    assert_eq!(max_order(&d.path().join("out")), 16);

    let o = run(d.path(), "out17", &["--max-zoom", "17"]);
    assert!(!o.status.success());
    assert!(String::from_utf8_lossy(&o.stderr).contains("16"), "{}", String::from_utf8_lossy(&o.stderr));
}

#[test]
fn the_highest_zoom_holds_tiles_in_web_mercator() {
    let d = tempfile::tempdir().unwrap();
    let o = run(d.path(), "m/tiles.pmtiles", &["--projection", "mercator"]);
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    // The PMTiles header: max zoom is byte 101.
    let bytes = std::fs::read(d.path().join("m/tiles.pmtiles")).unwrap();
    assert_eq!(bytes[101], 14);
}
