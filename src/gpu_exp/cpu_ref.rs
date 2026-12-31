//! Existing `cosmotiler` CPU reference runner for Web Mercator z14 line tiling.
//! Uses `WebMercator::project_line` + `tiler::cut_simplified` directly so parity and
//! speed comparisons measure the actual production CPU geometry pipeline.

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use rayon::prelude::*;

use crate::core::projection::{TileProjection, WebMercator};
use crate::vector::geom::Pt;
use crate::vector::project::TOL;
use crate::vector::tiler::{self, FaceFeature, FaceGeom, TileGeom};

use super::soa::SoaLines;

pub const ZOOM_Z14: u8 = 14;

/// Tile key packed identically on CPU and GPU:
/// `lo = (tx << 16) | ty`, `hi = z` => `u64 = (hi << 32) | lo`.
#[inline]
pub fn pack_tile_key(z: u8, tx: u32, ty: u32) -> u64 {
    ((z as u64) << 32) | ((tx as u64) << 16) | (ty as u64)
}

#[inline]
pub fn unpack_tile_key(key: u64) -> (u8, u32, u32) {
    let z = (key >> 32) as u8;
    let tx = ((key >> 16) & 0xFFFF) as u32;
    let ty = (key & 0xFFFF) as u32;
    (z, tx, ty)
}

/// Output of the CPU reference pipeline, grouped by `(tile_key, line_id)` -> polylines.
#[derive(Debug)]
pub struct CpuRunResult {
    pub elapsed: Duration,
    pub total_tile_pieces: usize,
    pub total_output_vertices: usize,
    /// Optional detailed geometry map (populated only when `collect_output == true` for parity tests).
    pub tiles: BTreeMap<u64, BTreeMap<u32, Vec<Vec<[i16; 2]>>>>,
}

/// Run the existing `cosmotiler` CPU Web Mercator z14 line projection + clipping + quantization
/// pipeline on `soa` using `num_threads` Rayon threads (`None` = all logical cores).
///
/// `tolerance_px`: `0.0` for exact parity with the unsimplified GPU Monoid-Scan PoC, or
/// `tiler::SIMPLIFY_PX` (0.5) to measure production simplification overhead.
pub fn run_cpu_reference(
    soa: &SoaLines,
    num_threads: Option<usize>,
    tolerance_px: f64,
    collect_output: bool,
) -> CpuRunResult {
    let exec = || {
        let t0 = Instant::now();
        let n_lines = soa.num_lines();
        let wm = WebMercator;

        if collect_output {
            let per_line: Vec<(u32, Vec<(u64, Vec<Vec<[i16; 2]>>)>)> = (0..n_lines)
                .into_par_iter()
                .map(|l| {
                    let s = soa.line_offsets[l] as usize;
                    let e = soa.line_offsets[l + 1] as usize;
                    let line_id = soa.line_ids[l];
                    let pts: Vec<Pt> = (s..e)
                        .map(|i| [soa.coords_x[i] as f64 * 1e-7, soa.coords_y[i] as f64 * 1e-7])
                        .collect();
                    let projected: Vec<Vec<Pt>> = wm
                        .project_line(&pts, TOL)
                        .into_iter()
                        .map(|(_, p)| p)
                        .collect();
                    if projected.is_empty() {
                        return (line_id, Vec::new());
                    }
                    let ff = FaceFeature {
                        face: 0,
                        layer: 0,
                        props: line_id,
                        min: ZOOM_Z14,
                        max: ZOOM_Z14,
                        geom: FaceGeom::Lines(projected),
                    };
                    let pieces = tiler::cut_simplified(&ff, ZOOM_Z14, 0.0, Some(0.0), 0.0, tolerance_px);
                    let mut out = Vec::with_capacity(pieces.len());
                    for ((z, _face, ix, iy), geom) in pieces {
                        if let TileGeom::Lines(ls) = geom {
                            let converted: Vec<Vec<[i16; 2]>> = ls
                                .into_iter()
                                .map(|poly| poly.into_iter().map(|[x, y]| [x as i16, y as i16]).collect())
                                .collect();
                            out.push((pack_tile_key(z, ix, iy), converted));
                        }
                    }
                    (line_id, out)
                })
                .collect();

            let elapsed = t0.elapsed();
            let mut tiles: BTreeMap<u64, BTreeMap<u32, Vec<Vec<[i16; 2]>>>> = BTreeMap::new();
            let mut total_tile_pieces = 0usize;
            let mut total_output_vertices = 0usize;
            for (line_id, line_pieces) in per_line {
                for (tk, ls) in line_pieces {
                    total_tile_pieces += ls.len();
                    for poly in &ls {
                        total_output_vertices += poly.len();
                    }
                    tiles.entry(tk).or_default().entry(line_id).or_default().extend(ls);
                }
            }
            CpuRunResult {
                elapsed,
                total_tile_pieces,
                total_output_vertices,
                tiles,
            }
        } else {
            // Benchmark mode: avoid BTreeMap aggregation overhead, measure pure projection + clip + quantize.
            let (total_tile_pieces, total_output_vertices): (usize, usize) = (0..n_lines)
                .into_par_iter()
                .map_init(
                    || Vec::<Pt>::with_capacity(64),
                    |pts, l| {
                        let s = soa.line_offsets[l] as usize;
                        let e = soa.line_offsets[l + 1] as usize;
                        let line_id = soa.line_ids[l];
                        pts.clear();
                        for i in s..e {
                            pts.push([soa.coords_x[i] as f64 * 1e-7, soa.coords_y[i] as f64 * 1e-7]);
                        }
                        let projected: Vec<Vec<Pt>> = wm
                            .project_line(pts, TOL)
                            .into_iter()
                            .map(|(_, p)| p)
                            .collect();
                        if projected.is_empty() {
                            return (0usize, 0usize);
                        }
                        let ff = FaceFeature {
                            face: 0,
                            layer: 0,
                            props: line_id,
                            min: ZOOM_Z14,
                            max: ZOOM_Z14,
                            geom: FaceGeom::Lines(projected),
                        };
                        let pieces = tiler::cut_simplified(&ff, ZOOM_Z14, 0.0, Some(0.0), 0.0, tolerance_px);
                        let mut p_cnt = 0usize;
                        let mut v_cnt = 0usize;
                        for (_, geom) in pieces {
                            if let TileGeom::Lines(ls) = geom {
                                p_cnt += ls.len();
                                for poly in ls {
                                    v_cnt += poly.len();
                                }
                            }
                        }
                        (p_cnt, v_cnt)
                    },
                )
                .reduce(|| (0, 0), |a, b| (a.0 + b.0, a.1 + b.1));

            let elapsed = t0.elapsed();
            CpuRunResult {
                elapsed,
                total_tile_pieces,
                total_output_vertices,
                tiles: BTreeMap::new(),
            }
        }
    };

    match num_threads {
        Some(n) => {
            let pool = rayon::ThreadPoolBuilder::new()
                .num_threads(n)
                .build()
                .expect("failed to build rayon pool");
            pool.install(exec)
        }
        None => exec(),
    }
}
