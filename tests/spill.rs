use equaltiles_builder_rs::spill::Spill;
use equaltiles_builder_rs::tiler::{TileFeature, TileGeom};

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
