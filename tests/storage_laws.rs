//! Compare the compact representations of vector and elevation tiles with direct models.
//! Override LAWS_SEED and PROPTEST_CASES to sample another run.
use std::collections::BTreeMap;

use cosmotiler::spill::Spill;
use cosmotiler::tiler::{Piece, TileFeature, TileGeom, TileKey};
use proptest::prelude::*;
use proptest::test_runner::RngSeed;

fn config(cases: u32) -> ProptestConfig {
    let var = |name: &str| std::env::var(name).ok().and_then(|s| s.parse().ok());
    ProptestConfig {
        cases: var("PROPTEST_CASES").unwrap_or(cases),
        rng_seed: RngSeed::Fixed(u64::from(var("LAWS_SEED").unwrap_or(1))),
        failure_persistence: None,
        ..Default::default()
    }
}

type Tiles = BTreeMap<TileKey, Vec<(u8, u32, TileGeom)>>;

fn tiles(pieces: impl IntoIterator<Item = Piece>) -> Tiles {
    let mut map = Tiles::new();
    for (key, f) in pieces {
        map.entry(key).or_default().push((f.layer, f.props, f.geom));
    }
    map
}

proptest! {
    #![proptest_config(config(512))]
    #[test]
    fn only_orders_from_first_in_steps(first in 0u8..=16, step in 0u8..=18, face in 0u8..12) {
        let dir = tempfile::tempdir().unwrap();
        let mut s = Spill::in_memory(dir.path(), 1 << 20).unwrap().with_order_step(first, step);
        let piece = |k| {
            (
                (k, face, 0, 0),
                TileFeature {
                    layer: 0,
                    props: u32::from(k),
                    geom: TileGeom::Point([1, 2]),
                },
            )
        };
        s.add((0..=16).rev().map(piece).collect()).unwrap();
        let expected = tiles((first..=16).step_by(usize::from(step.max(1))).map(piece));
        let buckets = s.finish().unwrap();
        prop_assert_eq!(tiles(buckets.iter().flat_map(|b| b.read().unwrap())), expected);
    }
}

fn coordinate() -> impl Strategy<Value = i32> {
    prop_oneof![any::<i32>(), -512..=4608, prop::sample::select(vec![-32769, -32768, 32767, 32768])]
}

fn piece() -> impl Strategy<Value = Piece> {
    (0u8..=16, 0u8..12, any::<u16>(), any::<u16>(), any::<u8>(), any::<u32>(), 0..4, coordinate(), coordinate()).prop_map(|(k, face, x, y, layer, props, kind, a, b)| {
        let side = 1u32 << k;
        let geom = match kind {
            0 => TileGeom::Point([a, b]),
            1 => TileGeom::Points(vec![[a, b], [b, a]]),
            2 => TileGeom::Lines(vec![vec![[0, 1], [a, b]], vec![[a, b], [9, 7]]]),
            _ => TileGeom::Polygons(vec![vec![vec![[0, 0], [a, 0], [0, b], [0, 0]]]]),
        };
        ((k, face, u32::from(x) % side, u32::from(y) % side), TileFeature { layer, props, geom })
    })
}

proptest! {
    #![proptest_config(config(256))]
    #[test]
    fn storage_and_batching_preserve_each_tile(
        mut input in prop::collection::vec(piece(), 0..18), bits in 0..=8u8, batch in 1..9usize, budget in 0..512usize
    ) {
        let dir = tempfile::tempdir().unwrap();
        // Revisit buckets after a possible flush, with repeated features and differing attributes.
        let mut more = input.clone();
        for (_, f) in &mut more {
            f.props ^= 1;
        }
        input.extend(more);
        input.extend_from_within(..);
        let want = tiles(input.clone());
        for memory in [None, Some(budget), Some(1 << 20)] {
            let mut s = match memory {
                None => Spill::create(dir.path()),
                Some(n) => Spill::in_memory(dir.path(), n),
            }
            .unwrap()
            .with_block_bits(bits)
            .unwrap();
            for chunk in input.chunks(batch) {
                s.add(chunk.to_vec()).unwrap();
            }
            prop_assert_eq!(s.pieces, input.len() as u64);
            let bytes = s.bytes;
            let buckets = s.finish().unwrap();
            prop_assert_eq!(buckets.iter().map(|b| b.bytes()).sum::<u64>(), bytes);
            if memory.is_none() {
                prop_assert_eq!(buckets.in_memory(), 0);
            }
            if let Some(n) = memory {
                prop_assert!(buckets.in_memory() <= n as u64);
            }
            let got = tiles(buckets.iter().flat_map(|b| b.read().unwrap()));
            prop_assert_eq!(&got, &want);
        }
    }
}

fn span() -> impl Strategy<Value = Piece> {
    (1u8..=16, 0u8..12, any::<u16>(), any::<u16>(), 1..=12u32, 1..=12u32, 0..=512i32, any::<u32>()).prop_map(|(k, face, x, y, nx, ny, m, props)| {
        let side = 1 << k;
        let (x, y) = (u32::from(x) % side, u32::from(y) % side);
        ((k, face, x, y), TileFeature { layer: 7, props, geom: TileGeom::Full { nx: nx.min(side - x), ny: ny.min(side - y), m } })
    })
}

// Model the closed square independently of full_square and unfold.
fn explicit(p: &Piece) -> Vec<Piece> {
    let &((k, face, x, y), ref f) = p;
    let TileGeom::Full { nx, ny, m } = f.geom else { return vec![p.clone()] };
    let hi = 4096 + m;
    let square = TileGeom::Polygons(vec![vec![vec![[-m, -m], [hi, -m], [hi, hi], [-m, hi], [-m, -m]]]]);
    let mut all = vec![];
    for j in y..y + ny {
        for i in x..x + nx {
            all.push(((k, face, i, j), TileFeature { layer: f.layer, props: f.props, geom: square.clone() }));
        }
    }
    all
}

proptest! {
    #![proptest_config(config(1000))]
    #[test]
    fn every_cell_gets_one_buffered_square(p in span()) {
        let want = tiles(explicit(&p));
        prop_assert_eq!(tiles(cosmotiler::tiler::unfold(p)), want);
    }

    #[test]
    fn overlapping_spans_survive_filtering_and_folding(p in span(), bits in 0u8..=8, modulus in 2..6u32) {
        let mut q = p.clone();
        q.1.props ^= 1;
        if let TileGeom::Full { nx, ny, .. } = &mut q.1.geom {
            (q.0).2 += *nx / 2;
            *nx -= *nx / 2;
            *ny -= *ny / 2;
        }
        let point = (
            p.0,
            TileFeature {
                layer: 1,
                props: 0,
                geom: TileGeom::Point([0, 0]),
            },
        );
        let input = vec![p.clone(), point, q, p];
        let keep = |(_, _, x, y): TileKey| !(x + 2 * y).is_multiple_of(modulus);
        let all = input.iter().flat_map(explicit).collect::<Vec<_>>();
        let dir = tempfile::tempdir().unwrap();
        let mut s = Spill::in_memory(dir.path(), 1 << 20).unwrap().with_block_bits(bits).unwrap();
        s.add(input).unwrap();
        prop_assert_eq!(s.pieces, all.len() as u64);
        let want = tiles(all.into_iter().filter(|p| keep(p.0)));
        let buckets = s.finish().unwrap();
        for limit in [0, usize::MAX] {
            let mut got = Tiles::new();
            for b in buckets.iter() {
                let folded = b.read_folded(keep, limit).unwrap();
                if limit == 0 {
                    prop_assert!(folded.same.is_empty());
                }
                let mut group = tiles(folded.pieces);
                for (of, others) in folded.same {
                    for key in others {
                        prop_assert!(group.insert(key, group[&of].clone()).is_none());
                    }
                }
                for (key, fs) in group {
                    prop_assert!(got.insert(key, fs).is_none());
                }
            }
            prop_assert_eq!(&got, &want);
        }
    }
}

#[path = "storage_laws/hpxd.rs"]
mod hpxd;

proptest! {
    #![proptest_config(config(128))]
    #[test]
    fn budget_is_inclusive_and_block_size_is_fixed_after_the_first_piece(
        p in piece(), bits in 0..=8u8, invalid in 9..=255u8
    ) {
        let dir = tempfile::tempdir().unwrap();
        let new = |budget| Spill::in_memory(dir.path(), budget).unwrap();
        prop_assert!(new(0).with_block_bits(invalid).is_err());
        let mut probe = new(usize::MAX).with_block_bits(bits).unwrap();
        probe.add(vec![p.clone()]).unwrap();
        let size = probe.bytes as usize;
        prop_assert!(probe.with_block_bits((bits + 1) % 9).is_err());
        for budget in [size - 1, size, size + 1] {
            let mut s = new(budget).with_block_bits(bits).unwrap();
            s.add(vec![p.clone()]).unwrap();
            let buckets = s.finish().unwrap();
            prop_assert_eq!(buckets.in_memory(), if budget < size { 0 } else { size as u64 });
            prop_assert_eq!(buckets.len(), 1);
            let bucket = buckets.iter().next().unwrap();
            prop_assert_eq!(bucket.block_bits(), bits);
            prop_assert_eq!(tiles(bucket.read().unwrap()), tiles([p.clone()]));
        }
    }

    #[test]
    fn splitting_a_span_at_the_byte_boundary_preserves_coverage(
        face in 0u8..12, start in prop_oneof![Just(0u32), 0u32..=255], length in 256u32..=257, vertical in any::<bool>(), m in 0i32..=256
    ) {
        let (x, y, nx, ny) = if vertical {
            (255, start, 1, length)
        } else {
            (start, 255, length, 1)
        };
        let p = (
            (9, face, x, y),
            TileFeature {
                layer: 0,
                props: 9,
                geom: TileGeom::Full { nx, ny, m },
            },
        );
        let dir = tempfile::tempdir().unwrap();
        let mut s = Spill::create(dir.path()).unwrap().with_block_bits(8).unwrap();
        let want = tiles(explicit(&p));
        s.add(vec![p]).unwrap();
        let buckets = s.finish().unwrap();
        prop_assert_eq!(buckets.len(), if start + length > 256 { 2 } else { 1 });
        prop_assert_eq!(tiles(buckets.iter().flat_map(|b| b.read().unwrap())), want);
    }

    #[test]
    fn order_filter_applies_to_whole_blocks(first in 1u8..=12, step in 1u8..=5, face in 0u8..12) {
        let dir = tempfile::tempdir().unwrap();
        let mut s = Spill::in_memory(dir.path(), 1 << 20).unwrap().with_order_step(first, step);
        let block = |k| {
            (
                (k, face, 0, 0),
                TileFeature {
                    layer: 2,
                    props: 1,
                    geom: TileGeom::Full { nx: 2, ny: 2, m: 0 },
                },
            )
        };
        s.add((1..=16).map(block).collect()).unwrap();
        let want = tiles((first..=16).step_by(usize::from(step)).flat_map(|k| explicit(&block(k))));
        let buckets = s.finish().unwrap();
        prop_assert_eq!(tiles(buckets.iter().flat_map(|b| b.read().unwrap())), want);
    }
}
