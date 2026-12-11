use equaltiles_builder_rs::nodes::NodeStore;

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
