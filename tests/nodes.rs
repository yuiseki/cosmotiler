use cosmotiler::nodes::NodeStore;

#[test]
fn locations_come_back_by_id() {
    let dir = tempfile::tempdir().unwrap();
    let mut w = NodeStore::create(dir.path()).unwrap();
    // More than one index step, with gaps between IDs.
    let n = 10_000i64;
    w.append(&(0..n).map(|i| (i * 7 + 3, (i as i32) * 10, -(i as i32))).collect::<Vec<_>>()).unwrap();
    let s = w.finish().unwrap();
    assert_eq!(s.len(), n as u64);
    for i in [0, 1, 255, 256, 257, 5000, n - 1] {
        assert_eq!(s.get(i * 7 + 3), Some([i as f64 * 10.0 * 1e-7, -(i as f64) * 1e-7]), "id {}", i * 7 + 3);
    }
    assert_eq!(s.get(4), None);
    assert_eq!(s.get(n * 7 + 3), None);
    assert_eq!(s.get(-1), None);
}

#[test]
fn ids_out_of_order_are_refused() {
    let dir = tempfile::tempdir().unwrap();
    let mut w = NodeStore::create(dir.path()).unwrap();
    w.append(&[(5, 0, 0)]).unwrap();
    assert!(w.append(&[(4, 0, 0)]).is_err());
}

#[test]
fn the_file_goes_when_the_store_is_dropped() {
    let dir = tempfile::tempdir().unwrap();
    let mut w = NodeStore::create(dir.path()).unwrap();
    w.append(&[(1, 0, 0)]).unwrap();
    let s = w.finish().unwrap();
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
    drop(s);
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
}

#[test]
fn dense_nodes_are_compact_and_handle_large_gaps_and_negative_ids() {
    let dir = tempfile::tempdir().unwrap();
    let mut w = NodeStore::create(dir.path()).unwrap();
    // Negative IDs, dense consecutive run, and a >u32::MAX chunk gap.
    let mut input = vec![
        (-1000i64, -100, -200),
        (-65, -65, 65),
        (-64, -64, 64),
        (-1, -1, 1),
    ];
    for i in 0..5000i64 {
        input.push((i, (i as i32) * 3, -(i as i32) * 5));
    }
    // Huge jump (> 64 * u32::MAX) to force a new page on delta overflow.
    let far = (1i64 << 40) + 123;
    input.push((far, 139_7000000, 35_6800000));
    input.push((far + 1, 139_8000000, 35_6900000));

    w.append(&input).unwrap();
    let s = w.finish().unwrap();
    assert_eq!(s.len(), input.len() as u64);

    // Verify file size is well below the old 16 bytes/node for dense data (expect ~8.5 B/node).
    let file_size = std::fs::read_dir(dir.path())
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .metadata()
        .unwrap()
        .len();
    assert!(
        file_size < (input.len() as u64) * 10,
        "expected <10 B/node for dense nodes, got {} bytes for {} nodes ({:.2} B/node)",
        file_size,
        input.len(),
        file_size as f64 / input.len() as f64
    );

    for &(id, lon, lat) in &input {
        assert_eq!(s.get_raw(id), Some([lon, lat]), "mismatch for id {id}");
    }
    for missing in [-1001, -999, -2, 5000, 10_000, far - 1, far + 2] {
        assert_eq!(s.get_raw(missing), None, "unexpected hit for id {missing}");
    }
}

#[test]
fn delta_zigzag_handles_extreme_i32_jumps_and_compresses_dense_coords() {
    let dir = tempfile::tempdir().unwrap();
    let mut w = NodeStore::create(dir.path()).unwrap();
    // Extreme wrapping deltas inside one 64-ID chunk.
    let extreme = vec![
        (0i64, i32::MIN, i32::MAX),
        (1, i32::MAX, i32::MIN),
        (2, -1_800_000_000, 900_000_000),
        (3, 1_800_000_000, -900_000_000),
        (4, 0, 0),
        (63, 0, 0),
    ];
    w.append(&extreme).unwrap();
    // Dense realistic urban coordinates (small ~10m steps = 1000 decimicro degrees) across 640 nodes.
    let mut dense = Vec::with_capacity(640);
    let (mut lon, mut lat) = (1_397_670_000i32, 356_810_000i32);
    for i in 0..640i64 {
        lon += if i % 2 == 0 { 120 } else { -85 };
        lat += if i % 3 == 0 { 95 } else { -60 };
        dense.push((1000 + i, lon, lat));
    }
    w.append(&dense).unwrap();
    let s = w.finish().unwrap();

    for &(id, lo, la) in extreme.iter().chain(dense.iter()) {
        assert_eq!(s.get_raw(id), Some([lo, la]), "mismatch at id {id}");
    }
    let file_size = std::fs::read_dir(dir.path()).unwrap().next().unwrap().unwrap().metadata().unwrap().len();
    assert!(
        file_size < (dense.len() as u64) * 5,
        "expected <5 B/node for dense delta-compressed nodes, got {file_size} bytes"
    );

    // Test get_raw_into with ascending, repeated (closed ring), descending, and cross-chunk IDs.
    let query = vec![1000, 1001, 1005, 1005, 1002, 1063, 1064, 1070, 1000];
    let mut got = Vec::new();
    assert!(s.get_raw_into(&query, &mut got));
    let expected: Vec<[i32; 2]> = query.iter().map(|&id| s.get_raw(id).unwrap()).collect();
    assert_eq!(got, expected);
    // Missing ID must return false.
    assert!(!s.get_raw_into(&[1000, 999_999, 1001], &mut got));
}
