use cosmotiler::spill::{DEFAULT_BLOCK_BITS, Spill};
use cosmotiler::tiler::{TileFeature, TileGeom};

fn piece(k: u8, face: u8, ix: u32, iy: u32, g: TileGeom) -> ((u8, u8, u32, u32), TileFeature) {
    ((k, face, ix, iy), TileFeature { layer: 3, props: 42, geom: g })
}

#[test]
fn pieces_come_back_by_bucket_with_every_tile_whole() {
    let dir = tempfile::tempdir().unwrap();
    let mut s = Spill::create(dir.path()).unwrap();
    let mut all = vec![];
    for k in [4u8, 9, 12] {
        let n = 1u32 << k;
        for i in 0..50u32 {
            let (ix, iy) = ((i * 37) % n, (i * 101) % n);
            all.push(piece(k, (i % 12) as u8, ix, iy, TileGeom::Point([i as i32, -(i as i32)])));
            all.push(piece(k, (i % 12) as u8, ix, iy, TileGeom::Lines(vec![vec![[0, 0], [5, 7]], vec![[1, 1], [2, 2], [3, 3]]])));
            all.push(piece(k, (i % 12) as u8, ix, iy, TileGeom::Polygons(vec![vec![vec![[0, 0], [9, 0], [9, 9], [0, 0]], vec![[1, 1], [2, 1], [2, 2], [1, 1]]]])));
        }
    }
    s.add(all.clone()).unwrap();
    let buckets = s.finish().unwrap();
    let mut back = vec![];
    let mut seen_tiles = std::collections::HashSet::new();
    for b in buckets.iter() {
        let ps = b.read().unwrap();
        let tiles: std::collections::HashSet<_> = ps.iter().map(|p| p.0).collect();
        for t in tiles {
            assert!(seen_tiles.insert(t), "tile {t:?} in two buckets");
        }
        back.extend(ps);
    }
    assert_eq!(back.len(), all.len());
    let fmt = |v: &Vec<((u8, u8, u32, u32), TileFeature)>| {
        let mut s: Vec<String> = v.iter().map(|p| format!("{p:?}")).collect();
        s.sort();
        s
    };
    assert_eq!(fmt(&back), fmt(&all));
}

#[test]
fn scratch_files_of_dead_runs_are_swept() {
    let dir = tempfile::tempdir().unwrap();
    // PID 999999999 is above any PID the kernel hands out; our own PID is alive.
    std::fs::write(dir.path().join("nodes-999999999-0.bin"), b"x").unwrap();
    std::fs::write(dir.path().join("members-999999999-0.bin"), b"x").unwrap();
    std::fs::write(dir.path().join("coasts-999999999-0.bin"), b"x").unwrap();
    std::fs::create_dir(dir.path().join("pieces-999999999-0")).unwrap();
    std::fs::write(dir.path().join("face3-999999999.tiles"), b"x").unwrap();
    std::fs::write(dir.path().join(format!("nodes-{}-0.bin", std::process::id())), b"x").unwrap();
    std::fs::write(dir.path().join("unrelated.txt"), b"x").unwrap();
    assert_eq!(cosmotiler::spill::sweep(dir.path()).unwrap(), 5);
    let mut left: Vec<String> = std::fs::read_dir(dir.path()).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into()).collect();
    left.sort();
    assert_eq!(left, vec![format!("nodes-{}-0.bin", std::process::id()), "unrelated.txt".to_string()]);
}

/// Two runs may share a cache, and not every system has /proc to look for the other in.
#[test]
fn scratch_files_of_another_live_run_are_kept() {
    let dir = tempfile::tempdir().unwrap();
    let mut other = std::process::Command::new("sleep").arg("60").spawn().unwrap();
    let pieces = dir.path().join(format!("pieces-{}-0", other.id()));
    std::fs::create_dir(&pieces).unwrap();
    let live = cosmotiler::spill::sweep(dir.path()).unwrap();
    other.kill().unwrap();
    other.wait().unwrap();
    assert!(live == 0 && pieces.exists());
    assert_eq!(cosmotiler::spill::sweep(dir.path()).unwrap(), 1);
}

#[test]
fn multiple_add_calls_and_boundary_coords_roundtrip() {
    let dir = tempfile::tempdir().unwrap();
    let mut s = Spill::create(dir.path()).unwrap();
    assert_eq!(s.block_bits(), DEFAULT_BLOCK_BITS);
    assert_eq!(DEFAULT_BLOCK_BITS, 5);
    let edge = (1u32 << s.block_bits()) - 1;
    let next = 1u32 << s.block_bits();
    let batch1 = vec![
        piece(12, 1, 0, 0, TileGeom::Point([0, 4096])),
        piece(12, 1, edge, edge, TileGeom::Lines(vec![vec![[0, 0], [4096, 4096], [2048, 0]]])),
    ];
    let batch2 = vec![
        piece(12, 1, 0, 0, TileGeom::Polygons(vec![vec![vec![[0, 0], [4096, 0], [4096, 4096], [0, 4096], [0, 0]]]])),
        piece(12, 1, next, 0, TileGeom::Point([123, 456])),
    ];
    s.add(batch1.clone()).unwrap();
    s.add(batch2.clone()).unwrap();
    let buckets = s.finish().unwrap();
    assert_eq!(
        buckets.len(),
        2,
        "tiles (0,0)/({edge},{edge}) share bucket 0, ({next},0) is bucket 1"
    );

    let mut got: Vec<_> = buckets.iter().flat_map(|b| b.read().unwrap()).collect();
    let mut exp = [batch1, batch2].concat();
    let fmt = |v: &Vec<((u8, u8, u32, u32), TileFeature)>| {
        let mut out: Vec<String> = v.iter().map(|p| format!("{p:?}")).collect();
        out.sort();
        out
    };
    got.sort_by_key(|p| p.0);
    exp.sort_by_key(|p| p.0);
    assert_eq!(fmt(&got), fmt(&exp));
}

#[test]
fn runtime_block_bits_controls_bucket_granularity_and_roundtrips() {
    for bits in [0u8, 4, 5, 6, 8] {
        let dir = tempfile::tempdir().unwrap();
        let mut s = Spill::create(dir.path()).unwrap().with_block_bits(bits).unwrap();
        assert_eq!(s.block_bits(), bits);
        let edge = (1u32 << bits) - 1;
        let next = 1u32 << bits;
        let batch = vec![
            piece(12, 2, 0, 0, TileGeom::Point([1, 2])),
            piece(12, 2, edge, edge, TileGeom::Point([3, 4])),
            piece(12, 2, next, 0, TileGeom::Point([5, 6])),
        ];
        s.add(batch.clone()).unwrap();
        let buckets = s.finish().unwrap();
        assert_eq!(buckets.len(), 2, "bits={bits}: (0,0) and ({edge},{edge}) in bucket 0, ({next},0) in bucket 1");
        let mut got: Vec<_> = buckets.iter().flat_map(|b| b.read().unwrap()).collect();
        got.sort_by_key(|p| p.0);
        let mut exp = batch;
        exp.sort_by_key(|p| p.0);
        assert_eq!(format!("{got:?}"), format!("{exp:?}"), "roundtrip mismatch for bits={bits}");
    }

    let dir = tempfile::tempdir().unwrap();
    assert!(Spill::create(dir.path()).unwrap().with_block_bits(9).is_err());
}
