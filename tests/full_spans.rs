//! Tiles wholly inside an area are one record from the cutter to the archive, not a square each:
//! the pieces, the tiles and the bytes have to be those of a square written out for every tile.

use cosmotiler::spill::Spill;
use cosmotiler::tiler::{self, FaceFeature, FaceGeom, Piece, TileFeature, TileGeom, TileKey, cut_simplified};
use std::collections::{BTreeMap, HashMap, HashSet};

const K: u8 = 8;

/// An area of about 150 x 120 tiles with a slanted edge and a hole.
fn area() -> FaceFeature {
    let o = vec![[0.101, 0.2], [0.69, 0.2], [0.72, 0.66], [0.101, 0.67], [0.101, 0.2]];
    let h = vec![[0.3, 0.3], [0.3, 0.41], [0.42, 0.41], [0.42, 0.3], [0.3, 0.3]];
    FaceFeature { face: 0, layer: 2, props: 7, min: K, max: K, geom: FaceGeom::Polygons(vec![(o, vec![h])]) }
}

fn cut(f: &FaceFeature, buffer_px: f64) -> Vec<Piece> {
    let mut out = vec![];
    tiler::pieces_of_buffered_into(f, K, K, None, |_| buffer_px, |_| 0.1, &mut vec![], &mut out);
    out
}

fn is_full(p: &Piece) -> bool {
    matches!(p.1.geom, TileGeom::Full { .. })
}

fn by_tile(pieces: impl IntoIterator<Item = Piece>) -> BTreeMap<TileKey, Vec<(u8, u32, TileGeom)>> {
    let mut m: BTreeMap<_, Vec<_>> = BTreeMap::new();
    for (key, f) in pieces {
        m.entry(key).or_default().push((f.layer, f.props, f.geom));
    }
    m
}

#[test]
fn the_inside_of_an_area_is_a_few_spans_that_stand_for_the_same_squares() {
    for px in [0.0, 4.0, 8.0] {
        let f = area();
        let pieces = cut(&f, px);
        let spans = pieces.iter().filter(|p| is_full(p)).count();
        let want: BTreeMap<_, _> = cut_simplified(&f, K, tiler::MIN_AREA_PX, None, px * 16.0, 1.6).into_iter().map(|(k, g)| (k, vec![(2, 7, g)])).collect();
        let covered: usize = pieces.iter().filter(|p| is_full(p)).map(|p| tiler::unfold(p.clone()).count()).sum();
        assert!(covered > 10_000 && spans * 20 < covered, "{spans} spans for {covered} tiles");
        assert_eq!(by_tile(pieces.into_iter().flat_map(tiler::unfold)), want);
    }
}

fn full(k: u8, ix: u32, iy: u32, nx: u32, ny: u32, m: i32, props: u32) -> Piece {
    ((k, 0, ix, iy), TileFeature { layer: 1, props, geom: TileGeom::Full { nx, ny, m } })
}

fn point(k: u8, ix: u32, iy: u32, props: u32) -> Piece {
    ((k, 0, ix, iy), TileFeature { layer: 0, props, geom: TileGeom::Point([1, 2]) })
}

fn sample() -> Vec<Piece> {
    let mut v =
        vec![full(9, 20, 3, 100, 70, 64, 5), point(9, 33, 40, 1), full(9, 30, 30, 8, 9, 0, 6), full(9, 31, 31, 3, 3, 64, 5), point(9, 21, 4, 2), full(3, 0, 1, 8, 7, 128, 9)];
    v.extend(cut(&area(), 4.0));
    v.push(full(9, 60, 60, 1, 1, 64, 11));
    v
}

#[test]
fn a_span_over_many_buckets_reads_back_as_its_squares() {
    let dir = tempfile::tempdir().unwrap();
    for (bits, memory) in [(5, 0), (0, 0), (3, 1 << 30), (8, 0)] {
        let mut s = if memory > 0 { Spill::in_memory(dir.path(), memory).unwrap() } else { Spill::create(dir.path()).unwrap() }.with_block_bits(bits).unwrap();
        s.add(sample()).unwrap();
        let want = by_tile(sample().into_iter().flat_map(tiler::unfold));
        assert_eq!(s.pieces as usize, want.values().map(Vec::len).sum::<usize>());
        let buckets = s.finish().unwrap();
        let back: Vec<Piece> = buckets.iter().flat_map(|b| b.read().unwrap()).collect();
        assert!(!back.iter().any(is_full));
        assert_eq!(by_tile(back), want);
    }
}

/// `read_folded` leaves out tiles that are the same as another: with those put back, each tile has
/// the pieces it had, in their order, and first come the same properties first.
#[test]
fn folded_buckets_are_the_same_tiles() {
    let dir = tempfile::tempdir().unwrap();
    let mut s = Spill::create(dir.path()).unwrap();
    s.add(sample()).unwrap();
    let buckets = s.finish().unwrap();
    let keep = |k: TileKey| k.2 != 35 && k.3 != 41;
    let (mut all, mut made) = (0, 0);
    for b in buckets.iter() {
        let whole: Vec<Piece> = b.read().unwrap().into_iter().filter(|p| keep(p.0)).collect();
        let order = |ps: &[Piece]| {
            let mut seen = HashSet::new();
            ps.iter().map(|p| p.1.props).filter(|p| seen.insert(*p)).collect::<Vec<_>>()
        };
        let folded = b.read_folded(keep, usize::MAX).unwrap();
        assert_eq!(order(&folded.pieces), order(&whole));
        let want = by_tile(whole.clone());
        let mut got = by_tile(folded.pieces);
        made += got.len();
        let copies: HashMap<_, _> = folded.same;
        for (of, tiles) in copies {
            for t in tiles {
                assert!(got.insert(t, got[&of].clone()).is_none(), "{t:?} twice");
            }
        }
        assert_eq!(got, want);
        all += got.len();
        // Over the limit, nothing is folded.
        let flat = b.read_folded(keep, whole.len().saturating_sub(1)).unwrap();
        assert!(flat.same.is_empty());
        assert_eq!(format!("{:?}", flat.pieces), format!("{whole:?}"));
    }
    assert!(made * 5 < all, "{made} of {all} tiles made");
}

#[test]
fn a_tile_told_to_be_the_same_is_the_tile_added_again() {
    use cosmotiler::archive::{BundleSpec, FaceWriters};
    let dir = tempfile::tempdir().unwrap();
    let write = |sub: &str, told: bool| {
        std::fs::create_dir(dir.path().join(sub)).unwrap();
        let path = dir.path().join(sub).join("t.pmtiles");
        let mut w = FaceWriters::xyz(&path, dir.path(), BundleSpec::vector_mlt(0, 3, "Test")).unwrap();
        assert!(w.add_same(0, [1]).is_err(), "nothing to repeat yet");
        w.add(0, 0, 0, 0, b"land").unwrap();
        w.add(0, 3, 5, 2, b"sea").unwrap();
        if told {
            w.add_same(0, (0..8).map(|x| FaceWriters::tile_id(3, x, 7).unwrap())).unwrap();
        } else {
            (0..8).for_each(|x| w.add(0, 3, x, 7, b"sea").unwrap());
        }
        assert_eq!(w.scratch_dedup_hits(), 8);
        w.finish().unwrap();
        std::fs::read(path).unwrap()
    };
    assert!(write("told", true) == write("added", false));
}
