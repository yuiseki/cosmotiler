// Pieces kept in memory up to a budget: nothing on disk when they fit, the rest on disk when not,
// every piece back once either way.

use equaltiles_builder_rs::spill::{Spill, parse_size};
use equaltiles_builder_rs::tiler::{Piece, TileFeature, TileGeom};

fn pieces(n: u32) -> Vec<Piece> {
    let mut all = vec![];
    for k in [4u8, 9, 12] {
        let side = 1u32 << k;
        for i in 0..n {
            let (ix, iy) = ((i * 37) % side, (i * 101) % side);
            let f = |geom| ((k, (i % 12) as u8, ix, iy), TileFeature { layer: 2, props: i, geom });
            all.push(f(TileGeom::Point([i as i32, -(i as i32)])));
            all.push(f(TileGeom::Lines(vec![vec![[0, 0], [5, 7]], vec![[1, 1], [70000, 2]]])));
            all.push(f(TileGeom::Polygons(vec![vec![vec![[0, 0], [9, 0], [9, 9], [0, 0]]]])));
        }
    }
    all
}

fn sorted(v: &[Piece]) -> Vec<String> {
    let mut s: Vec<String> = v.iter().map(|p| format!("{p:?}")).collect();
    s.sort();
    s
}

fn files_under(dir: &std::path::Path) -> usize {
    walk(dir)
}

fn walk(p: &std::path::Path) -> usize {
    std::fs::read_dir(p).map(|rd| rd.map(|e| e.unwrap().path()).map(|q| if q.is_dir() { walk(&q) } else { 1 }).sum()).unwrap_or(0)
}

#[test]
fn pieces_that_fit_never_touch_the_disk() {
    let dir = tempfile::tempdir().unwrap();
    let mut s = Spill::in_memory(dir.path(), 1 << 30).unwrap();
    let all = pieces(200);
    for chunk in all.chunks(97) {
        s.add(chunk.to_vec()).unwrap();
    }
    let total = s.bytes;
    let buckets = s.finish().unwrap();
    assert_eq!(files_under(dir.path()), 0);
    assert_eq!(buckets.iter().map(|b| b.bytes()).sum::<u64>(), total);
    let back: Vec<Piece> = buckets.iter().flat_map(|b| b.read().unwrap()).collect();
    assert_eq!(sorted(&back), sorted(&all));
}

#[test]
fn over_the_budget_the_rest_goes_to_disk_and_every_piece_comes_back() {
    let dir = tempfile::tempdir().unwrap();
    let mut s = Spill::in_memory(dir.path(), 4000).unwrap();
    let all = pieces(300);
    for chunk in all.chunks(50) {
        s.add(chunk.to_vec()).unwrap();
    }
    let total = s.bytes;
    let buckets = s.finish().unwrap();
    assert!(files_under(dir.path()) > 0, "nothing went to disk");
    assert_eq!(buckets.iter().map(|b| b.bytes()).sum::<u64>(), total);
    let mut seen = std::collections::HashSet::new();
    let mut back = vec![];
    for b in buckets.iter() {
        let ps = b.read().unwrap();
        for t in ps.iter().map(|p| p.0).collect::<std::collections::HashSet<_>>() {
            assert!(seen.insert(t), "tile {t:?} in two buckets");
        }
        back.extend(ps);
    }
    assert_eq!(sorted(&back), sorted(&all));
    drop(buckets);
    assert_eq!(files_under(dir.path()), 0, "scratch left behind");
}

#[test]
fn sizes_are_read_with_their_unit() {
    assert_eq!(parse_size("0").unwrap(), 0);
    assert_eq!(parse_size("1500").unwrap(), 1500);
    assert_eq!(parse_size("512M").unwrap(), 512 << 20);
    assert_eq!(parse_size("40G").unwrap(), 40 << 30);
    assert_eq!(parse_size("2g").unwrap(), 2 << 30);
    assert!(parse_size("lots").is_err());
}
