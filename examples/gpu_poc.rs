//! Step 1-3 PoC CLI: GPU Monoid-Scan (Web Mercator z14 lines) parity & scaling benchmark.
//!
//! Usage:
//!   cargo run --release --features gpu-exp --example gpu_poc -- \
//!     [--pbf /path/to/kanto.osm.pbf] [--iters 3]

use std::path::PathBuf;
use std::time::Instant;

use anyhow::Result;

use cosmotiler::gpu_exp::cpu_ref::run_cpu_reference;
use cosmotiler::gpu_exp::parity::compare_cpu_gpu;
use cosmotiler::gpu_exp::pipeline::{GpuMonoidPipeline, GpuTimings};
use cosmotiler::gpu_exp::soa::SoaLines;

fn median_ms(mut xs: Vec<f64>) -> f64 {
    xs.sort_by(|a, b| a.total_cmp(b));
    xs[xs.len() / 2]
}

fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().collect();
    let mut pbf_path: Option<PathBuf> = None;
    let mut iters: usize = 3;
    let mut i = 1;
    while i < args.len() {
        match args[i].as_str() {
            "--pbf" => {
                i += 1;
                pbf_path = Some(PathBuf::from(&args[i]));
            }
            "--iters" => {
                i += 1;
                iters = args[i].parse()?;
            }
            other => {
                eprintln!("Unknown arg: {other}");
                std::process::exit(1);
            }
        }
        i += 1;
    }

    let gpu = GpuMonoidPipeline::new()?;
    println!("=== GPU Adapter ===");
    println!(
        "Name: {} | Backend: {:?} | Type: {:?}",
        gpu.adapter_info.name, gpu.adapter_info.backend, gpu.adapter_info.device_type
    );

    // Load base real dataset (or synthetic fallback)
    let base_soa = if let Some(ref pbf) = pbf_path {
        let t0 = Instant::now();
        println!("\nExtracting real line ways from {} ...", pbf.display());
        let soa = SoaLines::from_osm_pbf(pbf, Some(10_500_000))?;
        println!(
            "Extracted {} lines, {} vertices ({} edges) in {:.2?}",
            soa.num_lines(),
            soa.num_vertices(),
            soa.num_edges(),
            t0.elapsed()
        );
        soa
    } else {
        println!("\nGenerating synthetic Tokyo line dataset ...");
        SoaLines::synthetic_tokyo(1_000_000)
    };

    // Warmup GPU shaders once on a tiny slice
    let warmup_soa = base_soa.scale_to_vertices(10_000);
    let _ = gpu.run(&warmup_soa, true)?;

    // --- Step 3.1: Parity Test (100K vertices) ---
    println!("\n=== Step 3.1: Parity Verification (100K vertices, z14 Web Mercator, tol=0.0) ===");
    let parity_soa = base_soa.scale_to_vertices(100_000);
    let cpu_parity = run_cpu_reference(&parity_soa, None, 0.0, true);
    let gpu_parity = gpu.run(&parity_soa, true)?;
    let report = compare_cpu_gpu(&cpu_parity, &gpu_parity.verts);
    println!("Input: {} lines, {} vertices", parity_soa.num_lines(), parity_soa.num_vertices());
    println!(
        "Tiles: CPU={}, GPU={}, Common={}, Jaccard={:.4}% (CPU-only={}, GPU-only={})",
        report.cpu_tiles,
        report.gpu_tiles,
        report.common_tiles,
        report.tile_jaccard_pct,
        report.cpu_only_tiles,
        report.gpu_only_tiles
    );
    println!(
        "Output vertices: CPU={}, GPU={} (raw_before_compact={}, compacted={})",
        report.cpu_total_verts,
        report.gpu_total_verts,
        gpu_parity.total_raw_verts,
        gpu_parity.total_compacted_verts
    );
    let exact_v_pct = 100.0 * report.exact_match_verts as f64 / report.compared_verts.max(1) as f64;
    let w1_v_pct = 100.0 * report.within_1px_verts as f64 / report.compared_verts.max(1) as f64;
    println!(
        "Compared (tile, line) pairs: {} | exact={} | within +-1px={} | vert-count-mismatch={}",
        report.compared_pairs,
        report.exact_match_pairs,
        report.within_1px_pairs,
        report.vertex_count_mismatch_pairs
    );
    println!(
        "Compared vertices: {} | exact={:.4}% | within +-1px={:.4}% | max |dx|={}, max |dy|={}",
        report.compared_verts, exact_v_pct, w1_v_pct, report.max_abs_dx, report.max_abs_dy
    );

    // --- Step 3.2: Scaling Benchmark (100K / 1M / 10M vertices) ---
    let scales = [("100K", 100_000usize), ("1M", 1_000_000usize), ("10M", 10_000_000usize)];
    let all_cores = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(14);

    println!("\n=== Step 3.2: Scaling Benchmark (median of {iters} runs, tol=0.0, Web Mercator z14) ===");
    println!(
        "| Scale | Vertices | Lines | CPU 1T (ms) | CPU 8T (ms) | CPU {all_cores}T (ms) | GPU Pure (ms) | GPU Total (ms) | CPU {all_cores}T (M v/s) | GPU Pure (M v/s) | GPU Total (M v/s) | Speedup (Pure vs {all_cores}T) | Speedup (Total vs {all_cores}T) |"
    );
    println!("|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|");

    let mut gpu_breakdowns: Vec<(&str, usize, GpuTimings, u32, u32)> = Vec::new();

    for (label, target) in scales {
        let soa = base_soa.scale_to_vertices(target);
        let n_verts = soa.num_vertices();
        let n_lines = soa.num_lines();

        let mut cpu1 = Vec::with_capacity(iters);
        let mut cpu8 = Vec::with_capacity(iters);
        let mut cpu_all = Vec::with_capacity(iters);
        let mut gpu_pure = Vec::with_capacity(iters);
        let mut gpu_total = Vec::with_capacity(iters);
        let mut last_gpu_timings = None;
        let mut last_raw = 0u32;
        let mut last_compacted = 0u32;

        for _ in 0..iters {
            cpu1.push(run_cpu_reference(&soa, Some(1), 0.0, false).elapsed.as_secs_f64() * 1000.0);
            cpu8.push(run_cpu_reference(&soa, Some(8), 0.0, false).elapsed.as_secs_f64() * 1000.0);
            cpu_all.push(run_cpu_reference(&soa, None, 0.0, false).elapsed.as_secs_f64() * 1000.0);

            let gr = gpu.run(&soa, true)?;
            gpu_pure.push(gr.timings.pure_compute().as_secs_f64() * 1000.0);
            gpu_total.push(gr.timings.total.as_secs_f64() * 1000.0);
            last_raw = gr.total_raw_verts;
            last_compacted = gr.total_compacted_verts;
            last_gpu_timings = Some(gr.timings);
        }

        let m_cpu1 = median_ms(cpu1);
        let m_cpu8 = median_ms(cpu8);
        let m_cpu_all = median_ms(cpu_all);
        let m_gpu_pure = median_ms(gpu_pure);
        let m_gpu_total = median_ms(gpu_total);

        let mv = n_verts as f64 / 1e6;
        let tput_cpu_all = mv / (m_cpu_all / 1000.0);
        let tput_gpu_pure = mv / (m_gpu_pure / 1000.0);
        let tput_gpu_total = mv / (m_gpu_total / 1000.0);

        println!(
            "| {label} | {n_verts} | {n_lines} | {m_cpu1:.2} | {m_cpu8:.2} | {m_cpu_all:.2} | {m_gpu_pure:.2} | {m_gpu_total:.2} | {tput_cpu_all:.1} | {tput_gpu_pure:.1} | {tput_gpu_total:.1} | {:.2}x | {:.2}x |",
            m_cpu_all / m_gpu_pure,
            m_cpu_all / m_gpu_total
        );

        if let Some(gt) = last_gpu_timings {
            gpu_breakdowns.push((label, n_verts, gt, last_raw, last_compacted));
        }
    }

    println!("\n=== GPU Timing Breakdown (last iteration) ===");
    println!("| Scale | Vertices | Upload+Alloc12 (ms) | Stage1+2 Compute (ms) | Alloc34 (ms) | Stage3+4 Compute (ms) | Readback (ms) | Pure Compute (ms) | Total (ms) | Raw -> Compacted Verts |");
    println!("|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|");
    for (label, n_verts, gt, raw, comp) in gpu_breakdowns {
        println!(
            "| {label} | {n_verts} | {:.2} | {:.2} | {:.2} | {:.2} | {:.2} | {:.2} | {:.2} | {raw} -> {comp} |",
            gt.upload_and_alloc.as_secs_f64() * 1000.0,
            gt.stage12_compute.as_secs_f64() * 1000.0,
            gt.stage34_alloc.as_secs_f64() * 1000.0,
            gt.stage34_compute.as_secs_f64() * 1000.0,
            gt.readback.as_secs_f64() * 1000.0,
            gt.pure_compute().as_secs_f64() * 1000.0,
            gt.total.as_secs_f64() * 1000.0,
        );
    }

    Ok(())
}
