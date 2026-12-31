#![cfg(feature = "gpu-exp")]

use cosmotiler::gpu_exp::cpu_ref::run_cpu_reference;
use cosmotiler::gpu_exp::parity::compare_cpu_gpu;
use cosmotiler::gpu_exp::pipeline::GpuMonoidPipeline;
use cosmotiler::gpu_exp::soa::SoaLines;

#[test]
fn gpu_monoid_scan_matches_cpu_on_synthetic_tokyo_lines() {
    let gpu = GpuMonoidPipeline::new().expect("Metal/wgpu adapter required");
    let soa = SoaLines::synthetic_tokyo(20_000);

    let cpu = run_cpu_reference(&soa, None, 0.0, true);
    let gpu_res = gpu.run(&soa, true).expect("GPU run failed");
    let report = compare_cpu_gpu(&cpu, &gpu_res.verts);

    eprintln!("Parity report: {report:#?}");

    assert!(
        report.tile_jaccard_pct >= 99.9,
        "Expected >= 99.9% tile set agreement, got {:.4}% (cpu_only={}, gpu_only={})",
        report.tile_jaccard_pct,
        report.cpu_only_tiles,
        report.gpu_only_tiles
    );
    let within_1px_pct = 100.0 * report.within_1px_verts as f64 / report.compared_verts.max(1) as f64;
    assert!(within_1px_pct >= 99.9, "Expected >= 99.9% vertices within +-1 px, got {:.4}% (max_dx={}, max_dy={})", within_1px_pct, report.max_abs_dx, report.max_abs_dy);
    assert!(report.max_abs_dx <= 1 && report.max_abs_dy <= 1, "Expected max coord diff <= 1 px, got dx={}, dy={}", report.max_abs_dx, report.max_abs_dy);
}

mod random {
    use std::collections::{BTreeMap, BTreeSet};

    use super::*;
    use cosmotiler::gpu_exp::parity::group_gpu_verts;
    use proptest::prelude::*;
    use proptest::test_runner::{RngSeed, TestRunner};

    /// A line of steps of up to a few tiles of zoom 14, anywhere on the map but over the antimeridian,
    /// with points twice and on the edges of tiles; in 1e-7 degrees.
    fn line() -> impl Strategy<Value = Vec<[i32; 2]>> {
        // A tile of zoom 14 is 360 / 16384 degrees wide.
        const TILE: f64 = 360.0e7 / 16384.0;
        let start = (-1_790_000_000..1_790_000_000i32, -800_000_000..800_000_000i32, any::<bool>())
            .prop_map(|(x, y, on_edge)| if on_edge { [((f64::from(x) / TILE).round() * TILE) as i32, y] } else { [x, y] });
        let step = prop_oneof![1 => Just((0, 0)), 4 => (-9_000..9_000i32, -9_000..9_000i32), 2 => (-500_000..500_000i32, -500_000..500_000i32), 1 => (Just(0), -300_000..300_000i32), 1 => (-300_000..300_000i32, Just(0))];
        (start, prop::collection::vec(step, 1..24)).prop_map(|(mut at, steps)| {
            let mut l = vec![at];
            for (dx, dy) in steps {
                at = [at[0] + dx, at[1] + dy];
                l.push(at);
            }
            l
        })
    }

    /// The pipeline of flat arrays gives the tiles that the tiler gives, whatever the lines.
    #[test]
    fn gpu_matches_cpu_on_random_lines() {
        let gpu = GpuMonoidPipeline::new().expect("Metal/wgpu adapter required");
        let config = ProptestConfig { cases: 200, rng_seed: RngSeed::Fixed(1), failure_persistence: None, max_shrink_iters: 2_000, ..Default::default() };
        let lines = prop::collection::vec(line(), 1..40);
        TestRunner::new(config)
            .run(&lines, |lines| {
                let mut soa = SoaLines { coords_x: vec![], coords_y: vec![], line_offsets: vec![0], line_ids: vec![] };
                for (i, l) in lines.iter().enumerate() {
                    soa.coords_x.extend(l.iter().map(|p| p[0]));
                    soa.coords_y.extend(l.iter().map(|p| p[1]));
                    soa.line_offsets.push(soa.coords_x.len() as u32);
                    soa.line_ids.push(i as u32);
                }
                prop_assert_eq!((soa.num_lines(), soa.num_edges()), (lines.len(), lines.iter().map(|l| l.len() - 1).sum::<usize>()));
                let cpu = run_cpu_reference(&soa, Some(1), 0.0, true);
                let verts = gpu.run(&soa, true).unwrap().verts;
                let report = compare_cpu_gpu(&cpu, &verts);
                prop_assert!(report.max_abs_dx <= 1 && report.max_abs_dy <= 1, "{report:?}");
                // The parts of lines in tiles, but for those within a unit of the tile's edge all along:
                // the tiler gives them to the tiles on both sides, the pipeline to one.
                type Tiles = BTreeMap<u64, BTreeMap<u32, Vec<Vec<[i16; 2]>>>>;
                let parts = |tiles: &Tiles| -> BTreeSet<(u64, u32)> {
                    let along = |l: &Vec<[i16; 2]>| (0..2).any(|v| l.iter().all(|p| p[v] <= 1) || l.iter().all(|p| p[v] >= 4095));
                    tiles.iter().flat_map(|(t, ls)| ls.iter().filter(|(_, ls)| !ls.iter().all(along)).map(|(l, _)| (*t, *l))).collect()
                };
                prop_assert_eq!(parts(&cpu.tiles), parts(&group_gpu_verts(&verts)));
                Ok(())
            })
            .unwrap();
    }
}
