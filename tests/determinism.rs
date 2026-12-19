// The whole run gives the same bytes whatever the number of threads: the stages that overlap
// (reading ahead, writing and spilling on their own threads, tiles in parallel) must not change
// what is written or in which order properties are numbered.

use std::path::Path;
use std::process::Command;

fn geojson(path: &Path) {
    let mut fs = vec![];
    for i in 0..400 {
        let (x, y) = (139.0 + (i % 20) as f64 * 0.05, 35.0 + (i / 20) as f64 * 0.04);
        let ring = format!("[[{x},{y}],[{},{y}],[{},{}],[{x},{}],[{x},{y}]]", x + 0.03, x + 0.03, y + 0.025, y + 0.025);
        let kind = ["forest", "residential", "farmland", "grass", "industrial"][i % 5];
        fs.push(format!(
            r#"{{"type":"Feature","properties":{{"kind":"{kind}","name":"area {i}"}},"geometry":{{"type":"Polygon","coordinates":[{ring}]}}}}"#
        ));
    }
    std::fs::write(path, format!(r#"{{"type":"FeatureCollection","features":[{}]}}"#, fs.join(","))).unwrap();
}

fn run(input: &Path, out: &Path, cache: &Path, threads: usize, extra: &[&str]) {
    let st = Command::new(env!("CARGO_BIN_EXE_cosmotiler"))
        .arg("vector")
        .arg(input)
        .arg(out)
        .args(["--max-order", "10", "--cache"])
        .arg(cache)
        .args(extra)
        .env("RAYON_NUM_THREADS", threads.to_string())
        .output()
        .unwrap();
    assert!(st.status.success(), "{}", String::from_utf8_lossy(&st.stderr));
}

fn files(dir: &Path) -> Vec<(String, Vec<u8>)> {
    let mut v: Vec<_> = std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .map(|p| (p.file_name().unwrap().to_string_lossy().into_owned(), without_time(&p)))
        .collect();
    v.sort();
    v
}

/// A file's bytes; index.json without the time it was made at, which differs from run to run.
fn without_time(p: &Path) -> Vec<u8> {
    let b = std::fs::read(p).unwrap();
    if p.file_name().unwrap() != "index.json" {
        return b;
    }
    let mut v: serde_json::Value = serde_json::from_slice(&b).unwrap();
    fn strip(v: &mut serde_json::Value) {
        match v {
            serde_json::Value::Object(m) => {
                m.remove("made");
                m.values_mut().for_each(strip);
            }
            serde_json::Value::Array(a) => a.iter_mut().for_each(strip),
            _ => {}
        }
    }
    strip(&mut v);
    serde_json::to_vec(&v).unwrap()
}

#[test]
fn one_thread_and_many_write_the_same_bytes() {
    let d = tempfile::tempdir().unwrap();
    let input = d.path().join("areas.geojson");
    geojson(&input);
    let cache = d.path().join("cache");

    // Default projection is Web Mercator (one .pmtiles archive).
    let (ma, mb) = (d.path().join("m1").join("tiles.pmtiles"), d.path().join("m6").join("tiles.pmtiles"));
    run(&input, &ma, &cache, 1, &[]);
    run(&input, &mb, &cache, 6, &[]);
    assert_eq!(std::fs::read(&ma).unwrap(), std::fs::read(&mb).unwrap());

    // HEALPix multi-face bundle.
    let (a, b) = (d.path().join("a"), d.path().join("b"));
    run(&input, &a, &cache, 1, &["--projection", "healpix"]);
    run(&input, &b, &cache, 6, &["--projection", "healpix"]);
    let (fa, fb) = (files(&a), files(&b));
    assert!(fa.iter().any(|(n, _)| n.ends_with(".pmtiles")));
    assert_eq!(fa, fb);
}
