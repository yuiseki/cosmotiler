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
    Command::new(env!("CARGO_BIN_EXE_cosmotiler"))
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

/// The highest zoom of a PMTiles archive: byte 101 of its header.
fn max_zoom(path: &Path) -> u8 {
    std::fs::read(path).unwrap()[101]
}

#[test]
fn vector_tiles_go_to_zoom_14_by_default() {
    let d = tempfile::tempdir().unwrap();
    let o = run(d.path(), "t.pmtiles", &[]);
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    assert_eq!(max_zoom(&d.path().join("t.pmtiles")), 14);
}

#[test]
fn zoom_16_when_asked_and_no_further() {
    let d = tempfile::tempdir().unwrap();
    let o = run(d.path(), "t.pmtiles", &["--max-zoom", "16"]);
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    assert_eq!(max_zoom(&d.path().join("t.pmtiles")), 16);

    let o = run(d.path(), "t17.pmtiles", &["--max-zoom", "17"]);
    assert!(!o.status.success());
    assert!(String::from_utf8_lossy(&o.stderr).contains("16"), "{}", String::from_utf8_lossy(&o.stderr));
}

#[test]
fn healpix_bundles_go_to_norder_14_by_default_too() {
    let d = tempfile::tempdir().unwrap();
    let o = run(d.path(), "out", &["--projection", "healpix"]);
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    assert_eq!(max_order(&d.path().join("out")), 14);
}
