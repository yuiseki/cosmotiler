//! Archives, PMTiles and `.equat`, read back by the letter of their layout: every tile put in is
//! found under its number, by the rule that readers go by, and nothing else is. For that no entry
//! may reach into the next (LeanGeodesy, `Tiles/Directory.lean`, `find_iff`): the PMTiles
//! specification does not say so, and a directory where one does loses tiles (`overlap_lost`).

use std::collections::{BTreeMap, BTreeSet};
use std::io::Read;

use cosmotiler::core::body::Grs80;
use cosmotiler::core::bundle::{BundleSpec, FaceWriters, gzip};
use cosmotiler::core::projection::{HealpixAuthalic, WebMercator};
use proptest::prelude::*;
use proptest::test_runner::RngSeed;

type Tile = (u8, u8, u32, u32);

#[derive(Debug, Clone, Copy)]
struct Entry {
    id: u64,
    run: u64,
    len: u64,
    offset: u64,
}

/// An archive: its header, the entries of its tiles in order, and what they hold.
struct Archive {
    bytes: Vec<u8>,
    entries: Vec<Entry>,
    leaves: usize,
}

impl Archive {
    /// PMTiles and `.equat` have the same header, up to a few fields, and the same directories.
    fn read(bytes: Vec<u8>) -> Self {
        let mut a = Self { bytes, entries: vec![], leaves: 0 };
        let root = a.directory(a.number(8), a.number(16));
        a.follow(root);
        a
    }

    fn number(&self, at: usize) -> u64 {
        u64::from_le_bytes(self.bytes[at..at + 8].try_into().unwrap())
    }

    fn follow(&mut self, entries: Vec<Entry>) {
        for e in entries {
            if e.run == 0 {
                self.leaves += 1;
                let leaf = self.directory(self.number(40) + e.offset, e.len);
                assert_eq!(leaf[0].id, e.id, "a leaf starts where its entry says");
                self.follow(leaf);
            } else {
                self.entries.push(e);
            }
        }
    }

    fn directory(&self, at: u64, len: u64) -> Vec<Entry> {
        let mut raw = vec![];
        flate2::read::GzDecoder::new(&self.bytes[at as usize..(at + len) as usize]).read_to_end(&mut raw).unwrap();
        let mut at = 0;
        let mut next = || {
            let (mut v, mut shift) = (0u64, 0);
            loop {
                let b = raw[at];
                at += 1;
                v |= u64::from(b & 127) << shift;
                shift += 7;
                if b < 128 {
                    return v;
                }
            }
        };
        let n = next() as usize;
        let mut id = 0;
        let ids: Vec<u64> = (0..n)
            .map(|_| {
                id += next();
                id
            })
            .collect();
        let runs: Vec<u64> = (0..n).map(|_| next()).collect();
        let lens: Vec<u64> = (0..n).map(|_| next()).collect();
        let mut end = 0;
        let mut out = vec![];
        for i in 0..n {
            let offset = match next() {
                0 => end,
                v => v - 1,
            };
            end = offset + lens[i];
            out.push(Entry { id: ids[i], run: runs[i], len: lens[i], offset });
        }
        assert_eq!(at, raw.len());
        out
    }

    /// As a reader finds a tile: in the last entry that does not start after it.
    fn find(&self, id: u64) -> Option<&[u8]> {
        let e = self.entries[..self.entries.partition_point(|e| e.id <= id)].last()?;
        (id < e.id + e.run).then(|| self.content(e))
    }

    fn content(&self, e: &Entry) -> &[u8] {
        let at = (self.number(56) + e.offset) as usize;
        &self.bytes[at..at + e.len as usize]
    }

    /// What holds of every archive, and the numbers of tiles, entries and contents in its header.
    fn check(&self) {
        assert!(self.entries.windows(2).all(|w| w[0].id + w[0].run <= w[1].id), "an entry reaches into the next");
        let held: BTreeSet<(u64, u64)> = self.entries.iter().map(|e| (e.offset, e.len)).collect();
        assert_eq!(
            [self.number(72), self.number(80), self.number(88)],
            [self.entries.iter().map(|e| e.run).sum(), self.entries.len() as u64, held.len() as u64],
            "tiles, entries, contents"
        );
        assert_eq!(self.number(64), held.iter().map(|(_, l)| l).sum::<u64>(), "contents lie side by side");
        assert_eq!(self.number(56) + self.number(64), self.bytes.len() as u64);
        // Clustered: contents come in the order of their first tiles.
        let mut end = 0;
        for e in &self.entries {
            assert!(e.offset <= end);
            end = end.max(e.offset + e.len);
        }
        // The parts follow one another and do not overlap.
        let mut parts: Vec<(u64, u64)> = [8, 24, 40, 56].map(|at| (self.number(at), self.number(at + 8))).into_iter().filter(|(_, l)| *l > 0).collect();
        parts.sort_unstable();
        assert!(parts.windows(2).all(|w| w[0].0 + w[0].1 <= w[1].0), "{parts:?}");
        // A directory that fits is one: no leaves then, and they are said to start at the end.
        if self.entries.len() < 1_000 {
            assert_eq!((self.leaves, self.number(48)), (0, 0));
        }
        assert!(self.number(40) >= 127 && self.number(40) <= self.bytes.len() as u64, "leaves at {}", self.number(40));
    }
}

/// Along the curve of Morton, faces one after another, all tiles of an order before those of the next.
fn equat_id((face, z, x, y): Tile) -> u64 {
    let before: u64 = (0..z).map(|z| 12u64 << (2 * z)).sum();
    let along: u64 = (0..u32::from(z)).map(|b| (u64::from(x >> b & 1) | u64::from(y >> b & 1) << 1) << (2 * b)).sum();
    before + (u64::from(face) << (2 * z)) + along
}

fn content(kind: u8) -> Vec<u8> {
    match kind {
        // Too large to be looked up by its bytes as it comes.
        0 => vec![7; 9_000],
        1 => vec![8; 8_192],
        k => format!("tile {k}").into_bytes(),
    }
}

/// Tiles, each once, and how each is put in: by its place, its number, or as one shared.
fn tiles(faces: u8) -> impl Strategy<Value = Vec<(Tile, u8, u8)>> {
    let place = move |_| (0..faces, 0..5u8).prop_flat_map(|(f, z)| (Just(f), Just(z), 0..1u32 << z, 0..1u32 << z));
    let few = prop::sample::select(vec![0u8, 1, 2, 2, 2, 2, 3, 4, 5]);
    prop::collection::vec((Just(()).prop_flat_map(place), few, 0..4u8), 1..300).prop_map(|v| {
        let mut seen = BTreeSet::new();
        v.into_iter().filter(|(t, ..)| seen.insert(*t)).collect()
    })
}

fn put(w: &mut FaceWriters, tiles: &[(Tile, u8, u8)]) -> u64 {
    let shared: Vec<Vec<u8>> = (0..6).map(content).collect();
    // How many came as one that was there before, on the same face.
    let mut again = 0;
    let mut there = BTreeSet::new();
    let mut by_pointer = BTreeSet::new();
    for &((face, z, x, y), kind, how) in tiles {
        let (id, data) = (FaceWriters::tile_id(z, x, y).unwrap(), &shared[usize::from(kind)]);
        match how {
            0 => w.add(face, z, x, y, data).unwrap(),
            1 => w.add_with_id(face, id, z, x, y, data).unwrap(),
            _ => w.add_shared(face, id, z, x, y, data.as_ptr() as usize, data).unwrap(),
        }
        let small = data.len() <= 8_192;
        if (small && there.contains(&(face, kind))) || (how > 1 && by_pointer.contains(&(face, kind))) {
            again += 1;
        }
        there.insert((face, kind));
        if how > 1 && small {
            by_pointer.insert((face, kind));
        }
    }
    again
}

fn config() -> ProptestConfig {
    let var = |name: &str| std::env::var(name).ok().and_then(|s| s.parse().ok());
    ProptestConfig {
        cases: var("PROPTEST_CASES").unwrap_or(400),
        rng_seed: RngSeed::Fixed(u64::from(var("LAWS_SEED").unwrap_or(1))),
        failure_persistence: None,
        ..Default::default()
    }
}

fn equat(dir: &std::path::Path, max: u8) -> FaceWriters {
    FaceWriters::with_spec(dir, dir, BundleSpec::vector_mlt(0, max, "test").with_projection(&HealpixAuthalic::new(&Grs80))).unwrap()
}

proptest! {
    #![proptest_config(config())]

    #[test]
    fn a_square_archive_has_its_tiles(given in tiles(1)) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.pmtiles");
        let mut w = FaceWriters::xyz(&path, dir.path(), BundleSpec::vector_mlt(0, 9, "test").with_projection(&WebMercator)).unwrap();
        let again = put(&mut w, &given);
        prop_assert_eq!(w.scratch_dedup_hits(), again);
        w.finish().unwrap();
        let a = Archive::read(std::fs::read(&path).unwrap());
        a.check();
        let want: BTreeMap<u64, Vec<u8>> = given.iter().map(|((_, z, x, y), kind, _)| (FaceWriters::tile_id(*z, *x, *y).unwrap(), content(*kind))).collect();
        // All there may be, up to zoom 5, and those there are.
        for id in 0..1_365 {
            prop_assert_eq!(a.find(id), want.get(&id).map(|v| &v[..]), "tile {}", id);
        }
        let zooms: Vec<u8> = given.iter().map(|((_, z, ..), ..)| *z).collect();
        let (first, last) = (*zooms.iter().min().unwrap(), *zooms.iter().max().unwrap());
        prop_assert_eq!(&a.bytes[100..102], &[first, last]);
        // The last entry is of the last zoom, as `go-pmtiles verify` wants it.
        let start = FaceWriters::tile_id(last, 0, 0).unwrap();
        prop_assert!(a.entries.last().unwrap().id >= start);
        // Contents are held once, but for that of a last zoom that is one with what is before it.
        let contents: BTreeSet<&Vec<u8>> = want.values().collect();
        let of_last: BTreeSet<&Vec<u8>> = want.range(start..).map(|(_, v)| v).collect();
        prop_assert!(a.number(88) as usize == contents.len() || (of_last.len() == 1 && first < last && a.number(88) as usize == contents.len() + 1));
    }

    #[test]
    fn an_equat_archive_has_its_tiles(given in tiles(12)) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.equat");
        let mut w = equat(dir.path(), 4);
        put(&mut w, &given);
        let size = w.finish_equat(&path, "test").unwrap();
        let a = Archive::read(std::fs::read(&path).unwrap());
        prop_assert_eq!(size, a.bytes.len() as u64);
        a.check();
        let want: BTreeMap<u64, Vec<u8>> = given.iter().map(|(t, kind, _)| (equat_id(*t), content(*kind))).collect();
        for id in 0..equat_id((0, 5, 0, 0)) {
            prop_assert_eq!(a.find(id), want.get(&id).map(|v| &v[..]), "tile {}", id);
        }
        let zooms: Vec<u8> = given.iter().map(|((_, z, ..), ..)| *z).collect();
        prop_assert_eq!(&a.bytes[96..102], &[1, 2, 2, 6, *zooms.iter().min().unwrap(), *zooms.iter().max().unwrap()]);
        let faces = given.iter().fold(0u16, |m, ((f, ..), ..)| m | 1 << f);
        prop_assert_eq!(&a.bytes[127..129], &faces.to_le_bytes());
        let bounds = [-180i32, -90, 180, 90].map(|v| v * 10_000_000);
        prop_assert!((0..4).all(|i| a.bytes[102 + i * 4..106 + i * 4] == bounds[i].to_le_bytes()));
        // Runs are as long as they can be, so that no two entries could be one.
        prop_assert!(a.entries.windows(2).all(|w| w[0].id + w[0].run < w[1].id || (w[0].offset, w[0].len) != (w[1].offset, w[1].len)));
        prop_assert!(!dir.path().read_dir().unwrap().any(|e| e.unwrap().path() != path), "nothing is left behind");
    }
}

/// More tiles than one chunk of the index holds, put in from the last to the first: they are
/// sorted together, and mostly alike.
#[test]
fn a_million_tiles_out_of_order() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("a.pmtiles");
    let mut w = FaceWriters::xyz(&path, dir.path(), BundleSpec::vector_mlt(0, 10, "test").with_projection(&WebMercator)).unwrap();
    let end = FaceWriters::tile_id(11, 0, 0).unwrap();
    // The contents change every 100,000 tiles, but for one tile of its own in each.
    let kind = |id: u64| if id % 100_000 == 777 { 10 + id / 100_000 } else { id / 100_000 % 3 };
    let mut id = end;
    while id > 0 {
        id -= 1;
        let (z, x, y) = (0, 0, 0);
        w.add_with_id(0, id, z, x, y, &content(kind(id) as u8 + 2)).unwrap();
        // As many before it as are the same.
        let same = (0..id).rev().take_while(|i| kind(*i) == kind(id)).count() as u64;
        w.add_same(0, (id - same..id).rev()).unwrap();
        id -= same;
    }
    assert!(end > 1 << 20);
    // All but the first of each content came as one that was there.
    let first = (0..end).filter(|&id| id + 1 == end || kind(id) != kind(id + 1)).map(kind);
    let (mut seen, mut new) = (BTreeSet::new(), 0);
    first.for_each(|k| new += u64::from(seen.insert(k)));
    assert_eq!(w.scratch_dedup_hits(), end - new);
    assert_eq!(w.finish().unwrap()[0].tiles, end);
    let a = Archive::read(std::fs::read(&path).unwrap());
    a.check();
    assert_eq!(a.number(72), end);
    let mut at = 0;
    for e in &a.entries {
        assert_eq!(e.id, at, "no tile is missing");
        for id in [e.id, e.id + e.run / 2, e.id + e.run - 1] {
            assert_eq!(a.content(e), content(kind(id) as u8 + 2), "{id}");
        }
        at += e.run;
    }
    assert_eq!(at, end);
}

/// A last zoom of one content may run on from the zoom before it: its first tile then starts an
/// entry of its own, for `go-pmtiles verify` takes the highest zoom from the last entry. Any other
/// last zoom is left as it comes. (The tiles after that first one share the content held before.)
#[test]
fn the_last_zoom_has_an_entry_of_its_own() {
    let entries = |of: &dyn Fn(u64) -> u8, zooms: std::ops::Range<u8>| -> Vec<(u64, u64)> {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.pmtiles");
        let mut w = FaceWriters::xyz(&path, dir.path(), BundleSpec::vector_mlt(0, 9, "test").with_projection(&WebMercator)).unwrap();
        for id in FaceWriters::tile_id(zooms.start, 0, 0).unwrap()..FaceWriters::tile_id(zooms.end, 0, 0).unwrap() {
            // Large ones are not found by their bytes as they come: they lie there more than once.
            w.add_with_id(0, id, 0, 0, 0, &content(of(id))).unwrap();
        }
        w.finish().unwrap();
        let a = Archive::read(std::fs::read(&path).unwrap());
        a.check();
        assert_eq!(a.bytes[98], 2, "tiles are said to be gzipped");
        a.entries.iter().map(|e| (e.id, e.run)).collect()
    };
    // Zooms 0, 1 and 2 start with tiles 0, 1 and 5, and 3 with 21.
    for same in [0, 3] {
        assert_eq!(entries(&|_| same, 0..4), [(0, 21), (21, 1), (22, 63)]);
        assert_eq!(entries(&|_| same, 2..4), [(5, 16), (21, 1), (22, 63)]);
        assert_eq!(entries(&|_| same, 3..4), [(21, 64)], "one zoom alone runs through");
        assert_eq!(entries(&|id| if id < 5 { 4 } else { same }, 0..4), [(0, 5), (5, 16), (21, 1), (22, 63)]);
        // Some of the last zoom is something else: it has an entry anyway.
        assert_eq!(entries(&|id| if id == 84 { 4 } else { same }, 0..4), [(0, 84), (84, 1)]);
        assert_eq!(entries(&|id| if id == 21 { 4 } else { same }, 0..4), [(0, 21), (21, 1), (22, 63)]);
    }
}

/// Enough entries for directories below the root, and below those.
#[test]
fn directories_of_many_entries() {
    // All of order 7 on the first face, in no order; no two next to each other alike.
    let n = 1u32 << 7;
    for faces in [1u8, 12] {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.equat");
        let mut w = equat(dir.path(), 7);
        let mut want = BTreeMap::new();
        for face in 0..faces {
            for i in 0..n * n {
                let i = (i * 9_973 + 5) % (n * n);
                let (x, y) = (i % n, i / n);
                let data = gzip(format!("{face} {x} {y}").as_bytes()).unwrap();
                w.add(face, 7, x, y, &data).unwrap();
                want.insert(equat_id((face, 7, x, y)), data);
            }
        }
        w.finish_equat(&path, "test").unwrap();
        let a = Archive::read(std::fs::read(&path).unwrap());
        a.check();
        assert_eq!((a.entries.len(), a.leaves), (want.len(), want.len() / 2_048));
        assert!(a.number(16) <= 16_384 - 144);
        assert!(want.iter().all(|(id, data)| a.find(*id) == Some(data)));
        assert_eq!((a.find(equat_id((0, 7, 0, 0)) - 1), a.find(equat_id((faces - 1, 7, n - 1, n - 1)) + 1)), (None, None));
    }
}

/// Where a map opens: in the middle of what there is, near enough to see all of it.
#[test]
fn an_archive_says_where_it_lies() {
    let open = |bounds: Option<[f64; 4]>, center: Option<(f64, f64, Option<u8>)>| -> ([i32; 4], u8, [i32; 2]) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.pmtiles");
        let mut spec = BundleSpec::vector_mlt(2, 12, "test").with_projection(&WebMercator);
        spec.bounds = bounds;
        spec.center = center;
        let mut w = FaceWriters::xyz(&path, dir.path(), spec).unwrap();
        w.add(0, 2, 0, 0, b"a").unwrap();
        w.add(0, 12, 0, 0, b"b").unwrap();
        w.finish().unwrap();
        let b = std::fs::read(&path).unwrap();
        let at = |i: usize| i32::from_le_bytes(b[i..i + 4].try_into().unwrap());
        ([at(102), at(106), at(110), at(114)], b[118], [at(119), at(123)])
    };
    let e7 = |v: f64| (v * 1e7).round() as i32;
    let top = e7(85.051_128_78);
    for (bounds, held, zoom, middle) in [
        // The world is seen at zoom 0, but there is nothing below 2.
        ([-180.0, -90.0, 180.0, 90.0], [e7(-180.0), -top, e7(180.0), top], 2, [0, 0]),
        // 1 degree wide: 360 / 2^8 is 1.4.
        ([139.0, 35.0, 140.0, 35.5], [e7(139.0), e7(35.0), e7(140.0), e7(35.5)], 8, [e7(139.5), e7(35.25)]),
        // Higher than wide.
        ([10.0, -20.0, 11.0, 24.0], [e7(10.0), e7(-20.0), e7(11.0), e7(24.0)], 3, [e7(10.5), e7(2.0)]),
        ([7.0, 43.0, 7.0, 43.0], [e7(7.0), e7(43.0), e7(7.0), e7(43.0)], 12, [e7(7.0), e7(43.0)]),
    ] {
        assert_eq!(open(Some(bounds), None), (held, zoom, middle), "{bounds:?}");
        assert_eq!(open(Some(bounds), Some((1.0, 2.0, None))), (held, zoom, [e7(1.0), e7(2.0)]));
        assert_eq!(open(Some(bounds), Some((1.0, 88.0, Some(5)))), (held, 5, [e7(1.0), top]));
    }
}

/// A sphere has no flattening to divide by.
#[test]
fn an_ellipsoid_says_its_flattening() {
    use cosmotiler::core::body::{CustomBody, Moon, Wgs84};
    use cosmotiler::core::bundle::Ellipsoid;
    let of = |b: &dyn cosmotiler::core::body::ReferenceBody| Ellipsoid::of(b).inverse_flattening;
    assert!((of(&Wgs84) - 298.257_223_563).abs() < 1e-6);
    assert_eq!((of(&Moon), of(&CustomBody::sphere("a", 5.0))), (0.0, 0.0));
}

/// What cannot be: nothing to repeat, and nothing at all.
#[test]
fn an_archive_of_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let mut w = equat(dir.path(), 3);
    assert!(w.add_same(0, [1, 2]).is_err());
    assert_eq!(w.scratch_dedup_hits(), 0);
    assert!(w.finish_equat(&dir.path().join("a.equat"), "test").is_err());
    // A tile beyond the orders asked for is not left out in silence.
    let mut w = equat(dir.path(), 3);
    w.add(0, 5, 0, 0, b"a").unwrap();
    w.add(0, 1, 0, 0, b"a").unwrap();
    assert!(w.finish_equat(&dir.path().join("a.equat"), "test").unwrap_err().to_string().contains("order range"));
}
