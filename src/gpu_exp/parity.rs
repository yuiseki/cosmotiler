//! Step 3.1: Parity comparison between existing `cosmotiler` CPU output and GPU Monoid-Scan output.

use std::collections::{BTreeMap, BTreeSet};

use super::cpu_ref::CpuRunResult;
use super::pipeline::OutVert;

#[derive(Debug, Clone)]
pub struct ParityReport {
    pub cpu_tiles: usize,
    pub gpu_tiles: usize,
    pub common_tiles: usize,
    pub tile_jaccard_pct: f64,
    pub cpu_only_tiles: usize,
    pub gpu_only_tiles: usize,
    pub cpu_total_verts: usize,
    pub gpu_total_verts: usize,
    pub compared_pairs: usize,
    pub exact_match_pairs: usize,
    pub within_1px_pairs: usize,
    pub vertex_count_mismatch_pairs: usize,
    pub max_abs_dx: i32,
    pub max_abs_dy: i32,
    pub compared_verts: usize,
    pub exact_match_verts: usize,
    pub within_1px_verts: usize,
}

/// Group flat compacted GPU vertices into `(tile_key -> line_id -> Vec<Vec<[i16; 2]>>)`.
/// Consecutive vertices with the same `(tile_key, line_id)` form one polyline run;
/// runs with fewer than 2 vertices are dropped (matching `tiler.rs`'s `if q.len() >= 2`).
pub fn group_gpu_verts(verts: &[OutVert]) -> BTreeMap<u64, BTreeMap<u32, Vec<Vec<[i16; 2]>>>> {
    let mut tiles: BTreeMap<u64, BTreeMap<u32, Vec<Vec<[i16; 2]>>>> = BTreeMap::new();
    let mut cur_tk: u64 = u64::MAX;
    let mut cur_lid: u32 = u32::MAX;
    let mut cur_poly: Vec<[i16; 2]> = Vec::new();

    let flush = |tiles: &mut BTreeMap<u64, BTreeMap<u32, Vec<Vec<[i16; 2]>>>>,
                 tk: u64,
                 lid: u32,
                 poly: &mut Vec<[i16; 2]>| {
        if poly.len() >= 2 {
            tiles.entry(tk).or_default().entry(lid).or_default().push(std::mem::take(poly));
        } else {
            poly.clear();
        }
    };

    for v in verts {
        let tk = v.tile_key();
        let lid = v.line_id;
        let pt = v.xy();
        if tk != cur_tk || lid != cur_lid {
            if !cur_poly.is_empty() {
                flush(&mut tiles, cur_tk, cur_lid, &mut cur_poly);
            }
            cur_tk = tk;
            cur_lid = lid;
        }
        if cur_poly.last() != Some(&pt) {
            cur_poly.push(pt);
        }
    }
    if !cur_poly.is_empty() {
        flush(&mut tiles, cur_tk, cur_lid, &mut cur_poly);
    }

    tiles
}

pub fn compare_cpu_gpu(cpu: &CpuRunResult, gpu_verts: &[OutVert]) -> ParityReport {
    let gpu_tiles_map = group_gpu_verts(gpu_verts);

    let cpu_keys: BTreeSet<u64> = cpu.tiles.keys().copied().collect();
    let gpu_keys: BTreeSet<u64> = gpu_tiles_map.keys().copied().collect();
    let common_keys: BTreeSet<u64> = cpu_keys.intersection(&gpu_keys).copied().collect();
    let union_len = cpu_keys.union(&gpu_keys).count();

    let tile_jaccard_pct = if union_len == 0 {
        100.0
    } else {
        100.0 * (common_keys.len() as f64) / (union_len as f64)
    };

    let cpu_total_verts: usize = cpu
        .tiles
        .values()
        .flat_map(|m| m.values())
        .flat_map(|ps| ps.iter())
        .map(|p| p.len())
        .sum();
    let gpu_total_verts: usize = gpu_tiles_map
        .values()
        .flat_map(|m| m.values())
        .flat_map(|ps| ps.iter())
        .map(|p| p.len())
        .sum();

    let mut compared_pairs = 0usize;
    let mut exact_match_pairs = 0usize;
    let mut within_1px_pairs = 0usize;
    let mut vertex_count_mismatch_pairs = 0usize;
    let mut max_abs_dx = 0i32;
    let mut max_abs_dy = 0i32;
    let mut compared_verts = 0usize;
    let mut exact_match_verts = 0usize;
    let mut within_1px_verts = 0usize;

    for &tk in &common_keys {
        let cm = &cpu.tiles[&tk];
        let gm = &gpu_tiles_map[&tk];
        for (&lid, c_polys) in cm {
            let Some(g_polys) = gm.get(&lid) else {
                vertex_count_mismatch_pairs += 1;
                continue;
            };
            compared_pairs += 1;
            let c_flat: Vec<[i16; 2]> = c_polys.iter().flatten().copied().collect();
            let g_flat: Vec<[i16; 2]> = g_polys.iter().flatten().copied().collect();
            if c_flat.len() != g_flat.len() {
                vertex_count_mismatch_pairs += 1;
                continue;
            }
            let mut pair_exact = true;
            let mut pair_1px = true;
            for (&cp, &gp) in c_flat.iter().zip(g_flat.iter()) {
                let dx = (cp[0] as i32 - gp[0] as i32).abs();
                let dy = (cp[1] as i32 - gp[1] as i32).abs();
                max_abs_dx = max_abs_dx.max(dx);
                max_abs_dy = max_abs_dy.max(dy);
                compared_verts += 1;
                if dx == 0 && dy == 0 {
                    exact_match_verts += 1;
                    within_1px_verts += 1;
                } else if dx <= 1 && dy <= 1 {
                    pair_exact = false;
                    within_1px_verts += 1;
                } else {
                    pair_exact = false;
                    pair_1px = false;
                }
            }
            if pair_exact {
                exact_match_pairs += 1;
            }
            if pair_1px {
                within_1px_pairs += 1;
            }
        }
    }

    ParityReport {
        cpu_tiles: cpu_keys.len(),
        gpu_tiles: gpu_keys.len(),
        common_tiles: common_keys.len(),
        tile_jaccard_pct,
        cpu_only_tiles: cpu_keys.difference(&gpu_keys).count(),
        gpu_only_tiles: gpu_keys.difference(&cpu_keys).count(),
        cpu_total_verts,
        gpu_total_verts,
        compared_pairs,
        exact_match_pairs,
        within_1px_pairs,
        vertex_count_mismatch_pairs,
        max_abs_dx,
        max_abs_dy,
        compared_verts,
        exact_match_verts,
        within_1px_verts,
    }
}
