use std::io::Read;

use equaltiles_builder_rs::archive::{self, FaceWriters};
use flate2::read::GzDecoder;

#[test]
fn gzip_roundtrips() {
    let cases: Vec<Vec<u8>> = vec![
        vec![],
        b"short".to_vec(),
        b"hello equaltiles ".repeat(100),
        (0u32..50_000).flat_map(|i| i.to_le_bytes()).collect(),
    ];
    for raw in &cases {
        let gz = archive::gzip(raw).unwrap();
        let mut dec = GzDecoder::new(gz.as_slice());
        let mut back = vec![];
        dec.read_to_end(&mut back).unwrap();
        assert_eq!(&back, raw);
    }
}

#[test]
fn gzip_of_a_large_incompressible_tile_is_whole_and_the_same_every_time() {
    // Pseudo-random bytes do not shrink: the output must still hold all of them.
    let mut x = 0x9e37_79b9_7f4a_7c15u64;
    let raw: Vec<u8> = (0..5_000_000)
        .map(|_| {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            x as u8
        })
        .collect();
    let gz = archive::gzip(&raw).unwrap();
    assert_eq!(&gz[..3], &[0x1f, 0x8b, 0x08]);
    let mut back = vec![];
    GzDecoder::new(gz.as_slice()).read_to_end(&mut back).unwrap();
    assert_eq!(back, raw);
    assert_eq!(archive::gzip(&raw).unwrap(), gz);
    // Across threads, each with its own compressor state.
    let other = std::thread::spawn({
        let raw = raw.clone();
        move || archive::gzip(&raw).unwrap()
    })
    .join()
    .unwrap();
    assert_eq!(other, gz);
}

#[test]
fn face_writers_produce_valid_pmtiles_and_index_and_clean_scratch() {
    let out = tempfile::tempdir().unwrap();
    let cache = tempfile::tempdir().unwrap();

    let mut w = FaceWriters::new(out.path(), cache.path(), 4, 6, "Test Attribution").unwrap();
    // Insert out of tile-id order across two faces.
    w.add(1, 6, 10, 20, &archive::gzip(b"tile-1-6-10-20").unwrap()).unwrap();
    w.add(1, 4, 0, 0, &archive::gzip(b"tile-1-4-0-0").unwrap()).unwrap();
    w.add(0, 5, 3, 4, &archive::gzip(b"tile-0-5-3-4").unwrap()).unwrap();
    w.add(1, 5, 1, 2, &archive::gzip(b"tile-1-5-1-2").unwrap()).unwrap();

    let summary = w.finish().unwrap();
    assert_eq!(summary.len(), 2);
    assert_eq!(summary[0].face, 0);
    assert_eq!(summary[0].tiles, 1);
    assert_eq!(summary[1].face, 1);
    assert_eq!(summary[1].tiles, 3);

    // Scratch directory must be empty after finish.
    assert_eq!(std::fs::read_dir(cache.path()).unwrap().count(), 0);

    // Both PMTiles archives must exist and carry the PMTiles v3 magic header.
    for f in &summary {
        let data = std::fs::read(out.path().join(&f.file)).unwrap();
        assert_eq!(data.len() as u64, f.bytes);
        assert_eq!(&data[..7], b"PMTiles");
        assert_eq!(data[7], 3);
    }

    archive::write_index(out.path(), &summary, 4, 6, "test-source", "Test Attribution").unwrap();
    let idx: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(out.path().join("index.json")).unwrap()).unwrap();
    assert_eq!(idx["format"], "mlt");
    assert_eq!(idx["minOrder"], 4);
    assert_eq!(idx["maxOrder"], 6);
    assert_eq!(idx["extent"], 4096);
    assert_eq!(idx["tiles"], 4);
    assert_eq!(idx["source"], "test-source");
    assert_eq!(idx["attribution"], "Test Attribution");
    assert_eq!(idx["faces"].as_array().unwrap().len(), 2);
}

#[test]
fn face_writers_drop_removes_scratch_on_abort() {
    let out = tempfile::tempdir().unwrap();
    let cache = tempfile::tempdir().unwrap();
    {
        let mut w = FaceWriters::new(out.path(), cache.path(), 4, 4, "").unwrap();
        w.add(2, 4, 0, 0, &archive::gzip(b"partial").unwrap()).unwrap();
        assert_eq!(std::fs::read_dir(cache.path()).unwrap().count(), 1);
    }
    assert_eq!(std::fs::read_dir(cache.path()).unwrap().count(), 0);
}
