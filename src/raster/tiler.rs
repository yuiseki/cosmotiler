//! Inverse-projection HEALPix raster tiler with 2x2 pyramid downsampling for Imagery and DEM.

use std::collections::BTreeMap;
use std::path::Path;

use anyhow::Result;
use rayon::prelude::*;

use crate::core::bundle::{BundleSpec, DemEncoding, FaceSummary, FaceWriters, ImageFormat};
use crate::core::hpx::to_lon_lat;
use crate::raster::encode::{encode_dem, encode_imagery};
use crate::raster::grid::{DemSource, ImagerySource, LonLatBounds, Resampling};

/// Options for raster tiling (shared between Imagery and DEM).
#[derive(Debug, Clone)]
pub struct RasterOptions {
    pub min_order: u8,
    pub max_order: u8,
    pub tile_size: u32,
    pub resampling: Resampling,
    pub attribution: String,
    pub source: String,
}

impl Default for RasterOptions {
    fn default() -> Self {
        Self {
            min_order: 0,
            max_order: 4,
            tile_size: 256,
            resampling: Resampling::Bilinear,
            attribution: String::new(),
            source: String::new(),
        }
    }
}

/// Statistics returned by a raster build.
#[derive(Debug, Default)]
pub struct RasterStats {
    pub tiles: u64,
    pub bytes: u64,
    pub faces: Vec<FaceSummary>,
}

/// Discover all `(face, ix, iy)` tiles at `order` whose footprint may intersect `bounds`.
/// Uses top-down quadtree pruning from Norder 0 across all 12 HEALPix faces.
pub fn tiles_for_bounds(order: u8, bounds: LonLatBounds) -> Vec<(u8, u32, u32)> {
    let mut current: Vec<(u8, u32, u32)> = (0..12u8).map(|f| (f, 0, 0)).collect();
    if bounds.is_global_lon() && bounds.south <= -89.5 && bounds.north >= 89.5 {
        let n = 1u32 << order;
        let mut all = Vec::with_capacity(12 * (n as usize) * (n as usize));
        for f in 0..12u8 {
            for iy in 0..n {
                for ix in 0..n {
                    all.push((f, ix, iy));
                }
            }
        }
        return all;
    }
    for z in 0..=order {
        current.retain(|&(face, ix, iy)| tile_may_overlap(face, z, ix, iy, bounds));
        if z < order {
            let mut next = Vec::with_capacity(current.len() * 4);
            for (face, ix, iy) in current {
                next.push((face, ix * 2, iy * 2));
                next.push((face, ix * 2 + 1, iy * 2));
                next.push((face, ix * 2, iy * 2 + 1));
                next.push((face, ix * 2 + 1, iy * 2 + 1));
            }
            current = next;
        }
    }
    current
}

fn tile_may_overlap(face: u8, z: u8, ix: u32, iy: u32, b: LonLatBounds) -> bool {
    let n = (1u64 << z) as f64;
    let eps = 1e-9;
    let x0 = (ix as f64 / n).clamp(0.0, 1.0 - eps);
    let y0 = (iy as f64 / n).clamp(0.0, 1.0 - eps);
    let x1 = ((ix + 1) as f64 / n).clamp(0.0, 1.0 - eps);
    let y1 = ((iy + 1) as f64 / n).clamp(0.0, 1.0 - eps);
    let xm = (x0 + x1) * 0.5;
    let ym = (y0 + y1) * 0.5;
    let pts = [
        (x0, y0), (xm, y0), (x1, y0),
        (x0, ym), (xm, ym), (x1, ym),
        (x0, y1), (xm, y1), (x1, y1),
    ];
    let (mut min_lat, mut max_lat) = (90.0f64, -90.0f64);
    let mut lons = [0.0f64; 9];
    for (idx, (fx, fy)) in pts.into_iter().enumerate() {
        let (lon, lat) = to_lon_lat(face, fx, fy);
        if b.contains(lon, lat) {
            return true;
        }
        min_lat = min_lat.min(lat);
        max_lat = max_lat.max(lat);
        lons[idx] = lon;
    }
    // Pad latitude slightly for curved HEALPix cell edges at low orders.
    let lat_pad = 180.0 / (n * 4.0);
    if max_lat + lat_pad < b.south || min_lat - lat_pad > b.north {
        return false;
    }
    if b.is_global_lon() {
        return true;
    }
    let min_lon = lons.iter().copied().fold(f64::INFINITY, f64::min);
    let max_lon = lons.iter().copied().fold(f64::NEG_INFINITY, f64::max);
    // If the tile crosses the antimeridian or a pole, keep it conservatively.
    if max_lon - min_lon > 180.0 || max_lat > 85.0 || min_lat < -85.0 {
        return true;
    }
    let lon_pad = 360.0 / (n * 4.0);
    !(max_lon + lon_pad < b.west || min_lon - lon_pad > b.east)
}

/// Render an Imagery bundle (PNG/JPEG/WebP) from `src` into `out_dir`.
pub fn build_imagery(
    src: &dyn ImagerySource,
    format: ImageFormat,
    opts: &RasterOptions,
    out_dir: &Path,
    cache_dir: &Path,
) -> Result<RasterStats> {
    let spec = BundleSpec::imagery(format, opts.tile_size, opts.min_order, opts.max_order, &opts.attribution);
    let mut writers = FaceWriters::with_spec(out_dir, cache_dir, spec.clone())?;
    let size = opts.tile_size;
    let max_z = opts.max_order;
    let min_z = opts.min_order;

    let coords = tiles_for_bounds(max_z, src.bounds());
    let rendered: Vec<((u8, u32, u32), Vec<u8>)> = coords
        .into_par_iter()
        .filter_map(|(face, ix, iy)| {
            let rgba = render_imagery_tile(src, face, max_z, ix, iy, size, opts.resampling)?;
            Some(((face, ix, iy), rgba))
        })
        .collect();

    let mut level: BTreeMap<(u8, u32, u32), Vec<u8>> = rendered.into_iter().collect();
    let mut total_tiles = 0u64;

    for z in (min_z..=max_z).rev() {
        let encoded: Vec<((u8, u32, u32), Vec<u8>)> = level
            .par_iter()
            .map(|(&k, rgba)| Ok((k, encode_imagery(rgba, size, format)?)))
            .collect::<Result<_>>()?;
        for ((face, ix, iy), bytes) in encoded {
            writers.add(face, z, ix, iy, &bytes)?;
            total_tiles += 1;
        }
        if z > min_z {
            level = downsample_imagery_level(&level, size);
        }
    }

    let faces = writers.finish()?;
    let bytes = faces.iter().map(|f| f.bytes).sum();
    crate::core::bundle::write_index_with_spec(out_dir, &faces, &spec, &opts.source)?;
    Ok(RasterStats { tiles: total_tiles, bytes, faces })
}

fn render_imagery_tile(
    src: &dyn ImagerySource,
    face: u8,
    z: u8,
    ix: u32,
    iy: u32,
    size: u32,
    mode: Resampling,
) -> Option<Vec<u8>> {
    let n = (1u64 << z) as f64;
    let s = size as f64;
    let mut rgba = vec![0u8; (size * size * 4) as usize];
    let mut any = false;
    for row in 0..size {
        // tileY is "up": row 0 is the top edge (largest fy in this tile).
        let fy = (iy as f64 + ((size - 1 - row) as f64 + 0.5) / s) / n;
        for col in 0..size {
            let fx = (ix as f64 + (col as f64 + 0.5) / s) / n;
            let (lon, lat) = to_lon_lat(face, fx, fy);
            if let Some(p) = src.sample(lon, lat, mode) {
                if p[3] > 0 {
                    any = true;
                }
                let off = ((row * size + col) * 4) as usize;
                rgba[off..off + 4].copy_from_slice(&p);
            }
        }
    }
    if any { Some(rgba) } else { None }
}

fn downsample_imagery_level(children: &BTreeMap<(u8, u32, u32), Vec<u8>>, size: u32) -> BTreeMap<(u8, u32, u32), Vec<u8>> {
    let mut parents: Vec<(u8, u32, u32)> = children.keys().map(|&(f, ix, iy)| (f, ix >> 1, iy >> 1)).collect();
    parents.sort_unstable();
    parents.dedup();
    let half = size / 2;
    parents
        .into_par_iter()
        .map(|(f, px, py)| {
            // tileY is "up": top half of parent comes from iy = 2*py + 1, bottom half from 2*py.
            let q = [
                (children.get(&(f, px * 2, py * 2 + 1)), 0u32, 0u32),
                (children.get(&(f, px * 2 + 1, py * 2 + 1)), half, 0u32),
                (children.get(&(f, px * 2, py * 2)), 0u32, half),
                (children.get(&(f, px * 2 + 1, py * 2)), half, half),
            ];
            let mut out = vec![0u8; (size * size * 4) as usize];
            for (child_opt, ox, oy) in q {
                let Some(child) = child_opt else { continue };
                for r in 0..half {
                    for c in 0..half {
                        let (mut ra, mut ga, mut ba, mut aa, mut w_rgb) = (0u32, 0u32, 0u32, 0u32, 0u32);
                        for dr in 0..2 {
                            for dc in 0..2 {
                                let idx = (((r * 2 + dr) * size + (c * 2 + dc)) * 4) as usize;
                                let a = child[idx + 3] as u32;
                                aa += a;
                                w_rgb += a;
                                ra += child[idx] as u32 * a;
                                ga += child[idx + 1] as u32 * a;
                                ba += child[idx + 2] as u32 * a;
                            }
                        }
                        let dst = (((oy + r) * size + (ox + c)) * 4) as usize;
                        if w_rgb > 0 {
                            out[dst] = ((ra + w_rgb / 2) / w_rgb) as u8;
                            out[dst + 1] = ((ga + w_rgb / 2) / w_rgb) as u8;
                            out[dst + 2] = ((ba + w_rgb / 2) / w_rgb) as u8;
                            out[dst + 3] = ((aa + 2) / 4) as u8;
                        }
                    }
                }
            }
            ((f, px, py), out)
        })
        .collect()
}

/// Render a DEM bundle (Terrarium or Mapbox Terrain-RGB PNG) from `src` into `out_dir`.
pub fn build_dem(
    src: &dyn DemSource,
    encoding: DemEncoding,
    opts: &RasterOptions,
    out_dir: &Path,
    cache_dir: &Path,
) -> Result<RasterStats> {
    let spec = BundleSpec::dem(encoding, opts.tile_size, opts.min_order, opts.max_order, &opts.attribution);
    let mut writers = FaceWriters::with_spec(out_dir, cache_dir, spec.clone())?;
    let size = opts.tile_size;
    let max_z = opts.max_order;
    let min_z = opts.min_order;

    let coords = tiles_for_bounds(max_z, src.bounds());
    let rendered: Vec<((u8, u32, u32), Vec<Option<f32>>)> = coords
        .into_par_iter()
        .filter_map(|(face, ix, iy)| {
            let elevs = render_dem_tile(src, face, max_z, ix, iy, size, opts.resampling)?;
            Some(((face, ix, iy), elevs))
        })
        .collect();

    let mut level: BTreeMap<(u8, u32, u32), Vec<Option<f32>>> = rendered.into_iter().collect();
    let mut total_tiles = 0u64;

    for z in (min_z..=max_z).rev() {
        let encoded: Vec<((u8, u32, u32), Vec<u8>)> = level
            .par_iter()
            .map(|(&k, elevs)| Ok((k, encode_dem(elevs, size, encoding)?)))
            .collect::<Result<_>>()?;
        for ((face, ix, iy), bytes) in encoded {
            writers.add(face, z, ix, iy, &bytes)?;
            total_tiles += 1;
        }
        if z > min_z {
            level = downsample_dem_level(&level, size);
        }
    }

    let faces = writers.finish()?;
    let bytes = faces.iter().map(|f| f.bytes).sum();
    crate::core::bundle::write_index_with_spec(out_dir, &faces, &spec, &opts.source)?;
    Ok(RasterStats { tiles: total_tiles, bytes, faces })
}

fn render_dem_tile(
    src: &dyn DemSource,
    face: u8,
    z: u8,
    ix: u32,
    iy: u32,
    size: u32,
    mode: Resampling,
) -> Option<Vec<Option<f32>>> {
    let n = (1u64 << z) as f64;
    let s = size as f64;
    let mut elevs = vec![None; (size * size) as usize];
    let mut any = false;
    for row in 0..size {
        let fy = (iy as f64 + ((size - 1 - row) as f64 + 0.5) / s) / n;
        for col in 0..size {
            let fx = (ix as f64 + (col as f64 + 0.5) / s) / n;
            let (lon, lat) = to_lon_lat(face, fx, fy);
            if let Some(v) = src.sample(lon, lat, mode) {
                any = true;
                elevs[(row * size + col) as usize] = Some(v);
            }
        }
    }
    if any { Some(elevs) } else { None }
}

fn downsample_dem_level(
    children: &BTreeMap<(u8, u32, u32), Vec<Option<f32>>>,
    size: u32,
) -> BTreeMap<(u8, u32, u32), Vec<Option<f32>>> {
    let mut parents: Vec<(u8, u32, u32)> = children.keys().map(|&(f, ix, iy)| (f, ix >> 1, iy >> 1)).collect();
    parents.sort_unstable();
    parents.dedup();
    let half = size / 2;
    parents
        .into_par_iter()
        .map(|(f, px, py)| {
            let q = [
                (children.get(&(f, px * 2, py * 2 + 1)), 0u32, 0u32),
                (children.get(&(f, px * 2 + 1, py * 2 + 1)), half, 0u32),
                (children.get(&(f, px * 2, py * 2)), 0u32, half),
                (children.get(&(f, px * 2 + 1, py * 2)), half, half),
            ];
            let mut out = vec![None; (size * size) as usize];
            for (child_opt, ox, oy) in q {
                let Some(child) = child_opt else { continue };
                for r in 0..half {
                    for c in 0..half {
                        let (mut sum, mut cnt) = (0.0f64, 0u32);
                        for dr in 0..2 {
                            for dc in 0..2 {
                                let idx = ((r * 2 + dr) * size + (c * 2 + dc)) as usize;
                                if let Some(v) = child[idx] {
                                    sum += v as f64;
                                    cnt += 1;
                                }
                            }
                        }
                        if cnt > 0 {
                            out[((oy + r) * size + (ox + c)) as usize] = Some((sum / cnt as f64) as f32);
                        }
                    }
                }
            }
            ((f, px, py), out)
        })
        .collect()
}
