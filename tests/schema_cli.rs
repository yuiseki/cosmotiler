// The command writes Shortbread unless told --schema equaltiles; GeoJSON has its own layers.

use std::path::Path;
use std::process::{Command, Output};

fn run(input: &Path, out: &Path, extra: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_cosmotiler"))
        .arg("vector")
        .arg(input)
        .arg(out)
        .arg("--cache")
        .arg(out.with_extension("cache"))
        // A HEALPix bundle, for its index.json.
        .args(["--projection", "healpix"])
        .args(extra)
        .output()
        .unwrap()
}

fn layers(out: &Path) -> Vec<String> {
    let index: serde_json::Value = serde_json::from_slice(&std::fs::read(out.join("index.json")).unwrap()).unwrap();
    index["layers"].as_array().unwrap().iter().map(|l| l.as_str().unwrap().to_string()).collect()
}

const TOWN: &str = "tests/fixtures/shortbread-town.osm.pbf";

#[test]
fn shortbread_by_default_and_equaltiles_when_asked() {
    let dir = tempfile::tempdir().unwrap();
    let sb = dir.path().join("sb");
    let o = run(Path::new(TOWN), &sb, &["--max-zoom", "8"]);
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    let l = layers(&sb);
    assert_eq!(l.len(), 26);
    assert!(l.contains(&"ocean".to_string()) && l.contains(&"pois".to_string()));

    let et = dir.path().join("et");
    let o = run(Path::new(TOWN), &et, &["--max-zoom", "8", "--schema", "equaltiles"]);
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    assert_eq!(layers(&et), ["earth", "landuse", "water", "roads", "places"]);
}

#[test]
fn an_unknown_schema_and_shortbread_from_geojson_are_refused() {
    let dir = tempfile::tempdir().unwrap();
    let o = run(Path::new(TOWN), &dir.path().join("x"), &["--schema", "openmaptiles"]);
    assert!(!o.status.success());
    assert!(String::from_utf8_lossy(&o.stderr).contains("shortbread"));

    let gj = dir.path().join("a.geojson");
    std::fs::write(&gj, r#"{"type":"FeatureCollection","features":[]}"#).unwrap();
    let o = run(&gj, &dir.path().join("g"), &["--schema", "shortbread"]);
    assert!(!o.status.success());
    // Without --schema, GeoJSON keeps its five layers.
    let o = run(&gj, &dir.path().join("g2"), &[]);
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    assert_eq!(layers(&dir.path().join("g2")).len(), 5);
}
