//! `vector ... out.equat`: the archive holds the tiles of the bundle of the same input.
use std::path::Path;
use std::process::{Command, Output};

fn vector(input: &Path, out: &Path, args: &[&str]) -> Output {
    let cache = input.parent().unwrap().join("cache");
    Command::new(env!("CARGO_BIN_EXE_cosmotiler")).arg("vector").arg(input).arg(out).args(args).arg("--cache").arg(cache).output().unwrap()
}

fn input(dir: &Path) -> std::path::PathBuf {
    let path = dir.join("in.geojsonl");
    let line = |lon: f64, name: &str| {
        format!(
            r#"{{"type":"Feature","geometry":{{"type":"LineString","coordinates":[[{lon},35.6],[{},35.7]]}},"properties":{{"layer":"streets","kind":"primary","name":"{name}"}}}}"#,
            lon + 0.2
        )
    };
    std::fs::write(&path, [line(139.7, "a"), line(134.9, "b")].join("\n")).unwrap();
    path
}

#[test]
fn an_equat_file_has_the_tiles_of_the_bundle() {
    let dir = tempfile::tempdir().unwrap();
    let input = input(dir.path());
    let (equat, bundle) = (dir.path().join("made/for/it/a.equat"), dir.path().join("b"));
    let args = ["--projection", "healpix", "--min-zoom", "0", "--max-zoom", "10"];
    for out in [&equat, &bundle] {
        let r = vector(&input, out, &args);
        assert!(r.status.success(), "{}", String::from_utf8_lossy(&r.stderr));
    }
    let bytes = std::fs::read(&equat).unwrap();
    assert_eq!(&bytes[..8], b"equat\0\0\x01");
    let index: serde_json::Value = serde_json::from_slice(&std::fs::read(bundle.join("index.json")).unwrap()).unwrap();
    assert!(index["tiles"].as_u64().unwrap() > 10);
    assert_eq!(index["tiles"].as_u64().unwrap(), u64::from_le_bytes(bytes[72..80].try_into().unwrap()));
    // Vector tiles have no kind (SPEC section 7).
    assert_eq!(index.get("kind"), None);
}

#[test]
fn an_equat_file_is_refused_before_the_input_is_read() {
    let dir = tempfile::tempdir().unwrap();
    let input = input(dir.path());
    let out = dir.path().join("a.equat");
    for (args, why) in [(&["--projection", "healpix", "--latitude", "geodetic"][..], "authalic"), (&[][..], "healpix")] {
        let r = vector(&input, &out, args);
        assert!(!r.status.success());
        assert!(String::from_utf8_lossy(&r.stderr).contains(why), "{}", String::from_utf8_lossy(&r.stderr));
        assert!(!out.exists());
    }
}

#[test]
fn an_order_step_leaves_out_the_orders_between() {
    let dir = tempfile::tempdir().unwrap();
    let input = input(dir.path());
    let made = |name: &str, more: &[&str]| {
        let out = dir.path().join(name);
        let r = vector(&input, &out, &[&["--projection", "healpix", "--min-zoom", "1", "--max-zoom", "9"], more].concat());
        assert!(r.status.success(), "{}", String::from_utf8_lossy(&r.stderr));
        let index: serde_json::Value = serde_json::from_slice(&std::fs::read(out.join("index.json")).unwrap()).unwrap();
        index
    };
    for passthrough in [&[][..], &["--geojson-passthrough"]] {
        let name = |s: &str| format!("{s}{}", passthrough.len());
        let every = made(&name("every"), passthrough);
        let second = made(&name("second"), &[passthrough, &["--order-step", "2"]].concat());
        assert_eq!(every.get("levels"), None);
        assert_eq!(second["levels"]["step"], 2);
        assert_eq!((&second["minOrder"], &second["maxOrder"]), (&every["minOrder"], &every["maxOrder"]));
        assert!(second["tiles"].as_u64().unwrap() < every["tiles"].as_u64().unwrap());
    }
    // An .equat file says it too, and the step has to lead from the first order to the last.
    let equat = dir.path().join("a.equat");
    assert!(vector(&input, &equat, &["--projection", "healpix", "--min-zoom", "0", "--max-zoom", "8", "--order-step", "2"]).status.success());
    for (args, why) in [
        (&["--projection", "healpix", "--min-zoom", "0", "--max-zoom", "9", "--order-step", "2"][..], "does not lead from order 0 to order 9"),
        (&["--projection", "healpix", "--min-zoom", "0", "--max-zoom", "8", "--order-step", "0"], "does not lead"),
    ] {
        let r = vector(&input, &equat, args);
        assert!(!r.status.success() && String::from_utf8_lossy(&r.stderr).contains(why), "{}", String::from_utf8_lossy(&r.stderr));
    }
}
