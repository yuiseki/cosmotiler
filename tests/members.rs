use equaltiles_builder_rs::members::{CoastStore, MemberStore};

#[test]
fn member_store_roundtrips_out_of_order_ids_and_cleans_up() {
    let dir = tempfile::tempdir().unwrap();
    let mut w = MemberStore::create(dir.path()).unwrap();
    w.append(300, &[[139_7000000, 35_6800000], [139_8000000, 35_6900000]]).unwrap();
    w.append(100, &[[-122_4194000, 37_7749000]]).unwrap();
    w.append(200, &[[0, 0], [1_0000000, -1_0000000], [2_0000000, 2_0000000]]).unwrap();
    assert_eq!(w.len(), 3);
    assert_eq!(w.points(), 6);

    let s = w.finish().unwrap();
    assert_eq!(s.len(), 3);
    assert_eq!(s.points(), 6);
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);

    let p100 = s.get(100).unwrap();
    assert_eq!(p100.len(), 1);
    assert!((p100[0][0] - -122.4194).abs() < 1e-7);
    assert!((p100[0][1] - 37.7749).abs() < 1e-7);

    let p200 = s.get(200).unwrap();
    assert_eq!(p200.len(), 3);
    assert!((p200[1][0] - 1.0).abs() < 1e-7);
    assert!((p200[1][1] - -1.0).abs() < 1e-7);

    let p300 = s.get(300).unwrap();
    assert_eq!(p300.len(), 2);
    assert!((p300[0][0] - 139.7).abs() < 1e-7);
    assert!((p300[1][1] - 35.69).abs() < 1e-7);

    assert!(s.get(999).is_none());

    drop(s);
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
}

#[test]
fn member_store_empty_roundtrips() {
    let dir = tempfile::tempdir().unwrap();
    let w = MemberStore::create(dir.path()).unwrap();
    let s = w.finish().unwrap();
    assert_eq!(s.len(), 0);
    assert_eq!(s.points(), 0);
    assert!(s.get(1).is_none());
    drop(s);
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
}

#[test]
fn coast_store_roundtrips_and_cleans_up() {
    let dir = tempfile::tempdir().unwrap();
    let mut w = CoastStore::create(dir.path()).unwrap();
    w.append(&[[10_0000000, 20_0000000], [11_0000000, 21_0000000]]).unwrap();
    w.append(&[[-5_0000000, -6_0000000], [-4_0000000, -5_0000000], [-3_0000000, -4_0000000]]).unwrap();
    assert_eq!(w.len(), 2);
    assert_eq!(w.points(), 5);
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);

    let chains = w.read_all().unwrap();
    assert_eq!(chains.len(), 2);
    assert_eq!(chains[0].len(), 2);
    assert!((chains[0][0][0] - 10.0).abs() < 1e-7);
    assert!((chains[0][1][1] - 21.0).abs() < 1e-7);
    assert_eq!(chains[1].len(), 3);
    assert!((chains[1][0][0] - -5.0).abs() < 1e-7);
    assert!((chains[1][2][1] - -4.0).abs() < 1e-7);
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
}

#[test]
fn coast_store_empty_returns_empty_and_cleans_up() {
    let dir = tempfile::tempdir().unwrap();
    let w = CoastStore::create(dir.path()).unwrap();
    let chains = w.read_all().unwrap();
    assert!(chains.is_empty());
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
}
