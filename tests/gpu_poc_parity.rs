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
    assert!(
        within_1px_pct >= 99.9,
        "Expected >= 99.9% vertices within +-1 px, got {:.4}% (max_dx={}, max_dy={})",
        within_1px_pct,
        report.max_abs_dx,
        report.max_abs_dy
    );
    assert!(
        report.max_abs_dx <= 1 && report.max_abs_dy <= 1,
        "Expected max coord diff <= 1 px, got dx={}, dy={}",
        report.max_abs_dx,
        report.max_abs_dy
    );
}
