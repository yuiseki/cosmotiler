// Overture Maps as its own Planetiler profiles draw it: each type a layer, each column an
// attribute, nested ones as JSON.

use std::collections::BTreeMap;
use std::path::Path;
use std::process::{Command, Output};

use cosmotiler::core::projection::WebMercator;
use cosmotiler::overture;
use cosmotiler::schema::{self, Props, TileProps};
use cosmotiler::spill::Spill;
use cosmotiler::tiler;

const MONACO: &str = "tests/fixtures/overture";

/// The properties of the features of each layer at each zoom, in the order of the tiles.
fn tiles(max: u8) -> BTreeMap<(&'static str, u8), Vec<Props>> {
    let dir = tempfile::tempdir().unwrap();
    let s = schema::by_name("overture").unwrap();
    let mut spill = Spill::create(dir.path()).unwrap();
    let (props, st) = overture::read(s, &WebMercator, Path::new(MONACO), 0, max, vec![], None, &mut spill).unwrap();
    assert_eq!(st.files, 15);
    let mut out: BTreeMap<_, Vec<Props>> = BTreeMap::new();
    for b in spill.finish().unwrap().iter() {
        let tiler::Tiled { tiles, props: tp } = tiler::group(b.read().unwrap(), &props);
        for (key, fs) in tiles {
            let mut tp = TileProps::new(&tp);
            for f in s.tile(key.0, max, fs, &mut tp) {
                out.entry((s.layers()[f.layer as usize], key.0)).or_default().push(tp.get(f.props).clone());
            }
        }
    }
    out
}

#[test]
fn each_type_is_a_layer_from_the_zoom_the_profiles_say() {
    let t = tiles(14);
    let from = |layer: &str| t.keys().filter(|(l, _)| *l == layer).map(|(_, z)| *z).min();
    for layer in schema::by_name("overture").unwrap().layers() {
        assert!(t.contains_key(&(*layer, 14)) || *layer == "land_cover", "{layer}");
    }
    assert_eq!(from("address"), Some(14));
    assert_eq!(from("place"), Some(14));
    assert_eq!(from("connector"), Some(13));
    assert_eq!(from("infrastructure"), Some(13));
    assert_eq!(from("bathymetry"), Some(0));
}

#[test]
fn every_column_is_an_attribute_and_nested_ones_are_json() {
    let t = tiles(14);
    for p in t.iter().filter(|((_, z), _)| *z == 14).flat_map(|(_, ps)| ps) {
        assert!(p.str("id").is_some() && p.int("version").is_some(), "{p:?}");
        assert!(p.get("bbox").is_none() && p.get("geometry").is_none());
        let sources: serde_json::Value = serde_json::from_str(p.str("sources").unwrap()).unwrap();
        assert!(sources[0]["dataset"].is_string(), "{sources}");
        // What has no value is left out, not written as null.
        assert!(sources[0].as_object().unwrap().values().all(|v| !v.is_null()));
    }
    let place = &t[&("place", 14)][0];
    assert!(place.float("confidence").is_some());
    let division = t[&("division", 14)].iter().find(|p| p.get("names").is_some()).unwrap();
    let names: serde_json::Value = serde_json::from_str(division.str("names").unwrap()).unwrap();
    assert_eq!(names["primary"].as_str(), division.str("@name"));
    assert!(t[&("building", 14)].iter().all(|p| p.str("@geometry_source").is_some()));
}

#[test]
fn small_features_carry_their_attributes_only_where_they_are_large_enough() {
    let t = tiles(14);
    // From zoom 0 with the source helpers alone, all of it at 14.
    for ((_, z), ps) in t.iter().filter(|((l, _), _)| *l == "building") {
        assert_eq!(ps.iter().all(|p| p.get("id").is_some()), *z == 14, "zoom {z}");
    }
}

#[test]
fn prominent_divisions_come_first_in_a_tile() {
    let t = tiles(10);
    let ps: Vec<i64> = t[&("division", 10)].iter().filter_map(|p| p.int("@prominence")).collect();
    assert!(ps.len() > 1 && ps.is_sorted_by(|a, b| a >= b), "{ps:?}");
}

fn run(input: &str, out: &Path, extra: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_cosmotiler")).args(["vector", input]).arg(out).arg("--cache").arg(out.with_extension("cache")).args(extra).output().unwrap()
}

#[test]
fn the_command_reads_a_folder_as_overture_maps() {
    let dir = tempfile::tempdir().unwrap();
    let out = dir.path().join("a.pmtiles");
    let o = run(MONACO, &out, &[]);
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    let again = dir.path().join("b/a.pmtiles");
    assert!(run(MONACO, &again, &[]).status.success());
    assert_eq!(std::fs::read(&out).unwrap(), std::fs::read(&again).unwrap());

    for (input, schema, says) in [
        (MONACO, "shortbread", "--schema protomaps or overture"),
        ("tests/fixtures/shortbread-town.osm.pbf", "overture", "--schema shortbread"),
        ("tests/fixtures/gpkg", "overture", "type=water"),
    ] {
        let o = run(input, &out, &["--schema", schema]);
        let err = String::from_utf8_lossy(&o.stderr);
        assert!(!o.status.success() && err.contains(says), "{input}: {err}");
    }
}

/// macOS puts `._name` beside a file on disks that cannot hold its attributes.
#[test]
fn hidden_files_are_not_data() {
    let dir = tempfile::tempdir().unwrap();
    let ty = dir.path().join("theme=places/type=place");
    std::fs::create_dir_all(&ty).unwrap();
    for f in ["a.parquet", "._a.parquet", ".DS_Store"] {
        std::fs::write(ty.join(f), b"").unwrap();
    }
    let found = overture::sources(dir.path()).unwrap();
    assert_eq!(found.iter().map(|s| s.path.clone()).collect::<Vec<_>>(), [ty.join("a.parquet")]);
}
