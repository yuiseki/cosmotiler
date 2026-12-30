//! Inverse-projection raster tiler (HEALPix or Web Mercator XYZ) with 2x2 pyramid downsampling
//! for Imagery and DEM.

use std::borrow::Cow;
use std::collections::{BTreeMap, HashMap};
use std::path::Path;
use std::sync::{Arc, Mutex};

use anyhow::{Result, ensure};
use rayon::prelude::*;

use crate::core::bundle::{BundleSpec, DemEncoding, DemFormat, FaceSummary, FaceWriters, ImageFormat};
use crate::core::projection::{Healpix, TileProjection};
use crate::raster::encode::{ImageryEncodeOptions, encode_dem_with_format, encode_imagery_with};
use crate::core::equaltiles::{self, Spec};
use crate::raster::hpxd;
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
    /// Optional explicit `(lon, lat, optional_zoom)` override for XYZ PMTiles headers.
    pub center: Option<(f64, f64, Option<u8>)>,
    /// Quality 1..=100 for lossy WebP and JPEG imagery tiles.
    pub quality: u8,
    /// When true, encode WebP imagery tiles losslessly (DEM tiles are always lossless).
    pub lossless: bool,
    /// libwebp compression method `0..=6` for lossy WebP imagery tiles (default `4`).
    pub webp_method: u8,
    /// The revision of the EqualTiles SPEC a bundle's metadata follows.
    pub equaltiles: &'static Spec,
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
            center: None,
            quality: 85,
            lossless: false,
            webp_method: 4,
            equaltiles: equaltiles::latest(),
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

/// Discover all `(face, ix, iy)` tiles at `order` whose footprint may intersect `bounds` in HEALPix.
pub fn tiles_for_bounds(order: u8, bounds: LonLatBounds) -> Vec<(u8, u32, u32)> {
    tiles_for_bounds_in(&Healpix, order, bounds)
}

/// Discover all `(face, ix, iy)` tiles at `order` whose footprint may intersect `bounds` in `proj`.
pub fn tiles_for_bounds_in(proj: &dyn TileProjection, order: u8, bounds: LonLatBounds) -> Vec<(u8, u32, u32)> {
    let nfaces = proj.faces();
    let mut current: Vec<(u8, u32, u32)> = (0..nfaces).map(|f| (f, 0, 0)).collect();
    if bounds.is_global_lon() && bounds.south <= -85.0 && bounds.north >= 85.0 {
        let n = 1u32 << order;
        let mut all = Vec::with_capacity((nfaces as usize) * (n as usize) * (n as usize));
        for f in 0..nfaces {
            for iy in 0..n {
                for ix in 0..n {
                    all.push((f, ix, iy));
                }
            }
        }
        return all;
    }
    for z in 0..=order {
        current.retain(|&(face, ix, iy)| tile_may_overlap_in(proj, face, z, ix, iy, bounds));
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

fn tile_may_overlap_in(proj: &dyn TileProjection, face: u8, z: u8, ix: u32, iy: u32, b: LonLatBounds) -> bool {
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
        let (lon, lat) = proj.to_lon_lat(face, fx, fy);
        if b.contains(lon, lat) {
            return true;
        }
        min_lat = min_lat.min(lat);
        max_lat = max_lat.max(lat);
        lons[idx] = lon;
    }
    // Pad latitude slightly for curved cell edges at low orders.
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
    // Bounds may go beyond 180 degrees, where a raster crosses that meridian.
    [0.0, 360.0, -360.0].iter().any(|d| max_lon + lon_pad >= b.west + d && min_lon - lon_pad <= b.east + d)
}

/// Render a HEALPix Imagery bundle (PNG/JPEG/WebP) from `src` into `out_dir`.
pub fn build_imagery(
    src: &dyn ImagerySource,
    format: ImageFormat,
    opts: &RasterOptions,
    out_dir: &Path,
    cache_dir: &Path,
) -> Result<RasterStats> {
    build_imagery_with(&Healpix, false, src, format, opts, out_dir, cache_dir)
}

/// Render Imagery tiles in `proj` (single XYZ `.pmtiles` when `xyz` is true, else a multi-face
/// bundle in `out` with `index.json`).
pub fn build_imagery_with(
    proj: &dyn TileProjection,
    xyz: bool,
    src: &dyn ImagerySource,
    format: ImageFormat,
    opts: &RasterOptions,
    out: &Path,
    cache_dir: &Path,
) -> Result<RasterStats> {
    let b = src.bounds();
    let mut spec = BundleSpec::imagery(format, opts.tile_size, opts.min_order, opts.max_order, &opts.attribution).with_projection(proj).with_equaltiles(opts.equaltiles);
    if xyz {
        spec = spec.with_bounds([b.west, b.south, b.east, b.north]);
        if let Some((lon, lat, cz)) = opts.center {
            spec = spec.with_center(lon, lat, cz);
        }
    }
    let mut writers = if xyz {
        FaceWriters::xyz(out, cache_dir, spec.clone())?
    } else {
        FaceWriters::with_spec(out, cache_dir, spec.clone())?
    };
    let size = opts.tile_size;
    let max_z = opts.max_order;
    let min_z = opts.min_order;
    let enc_opts = ImageryEncodeOptions { quality: opts.quality, lossless: opts.lossless, webp_method: opts.webp_method };
    let global = b.is_global_lon() && b.south <= -85.0 && b.north >= 85.0;
    let uniform_cache: Mutex<HashMap<[u8; 4], Arc<[u8]>>> = Mutex::new(HashMap::new());

    let mut total_tiles = 0u64;
    let roots = tiles_for_bounds_in(proj, min_z, b);
    for (face, ix, iy) in roots {
        let _ = process_imagery_subtree(
            proj,
            xyz,
            src,
            b,
            global,
            format,
            enc_opts,
            min_z,
            max_z,
            size,
            opts.resampling,
            &uniform_cache,
            &mut writers,
            &mut total_tiles,
            face,
            min_z,
            ix,
            iy,
        )?;
        src.check_error()?;
    }

    let faces = writers.finish()?;
    let bytes = faces.iter().map(|f| f.bytes).sum();
    if !xyz {
        crate::core::bundle::write_index_with_spec(out, &faces, &spec, &opts.source)?;
    }
    Ok(RasterStats { tiles: total_tiles, bytes, faces })
}

/// Depth of each parallel leaf subtree (`2^3 x 2^3 = 64` max RGBA tiles in RAM at once, ~16 MiB at 256px).
const IMAGERY_SUBTREE_DEPTH: u8 = 3;

enum EncodedTile {
    Owned(Vec<u8>),
    Shared(Arc<[u8]>),
}

/// Returns `Some(px)` if every pixel in `rgba` is identical to `px` (fast early exit on first mismatch).
#[inline]
fn uniform_pixel(rgba: &[u8]) -> Option<[u8; 4]> {
    if rgba.len() < 4 {
        return None;
    }
    let first: [u8; 4] = [rgba[0], rgba[1], rgba[2], rgba[3]];
    let first_u32 = u32::from_ne_bytes(first);
    for chunk in rgba.chunks_exact(4) {
        if u32::from_ne_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]) != first_u32 {
            return None;
        }
    }
    Some(first)
}

/// The rows of a tile, which are drawn from the north, as the archive has them: an XYZ tile's as
/// they are, an EqualTiles tile's from the south, along iy (SPEC section 5).
fn stored_rows<T: Clone>(tile: &[T], size: u32, xyz: bool) -> Cow<'_, [T]> {
    if xyz || tile.is_empty() {
        return Cow::Borrowed(tile);
    }
    Cow::Owned(tile.chunks_exact(tile.len() / size as usize).rev().flatten().cloned().collect())
}

/// A tile drawn from the north, encoded as the archive has it.
fn encode_imagery_cached(
    rgba: &[u8],
    xyz: bool,
    size: u32,
    format: ImageFormat,
    enc_opts: ImageryEncodeOptions,
    uniform_cache: &Mutex<HashMap<[u8; 4], Arc<[u8]>>>,
) -> Result<EncodedTile> {
    if let Some(px) = uniform_pixel(rgba) {
        if let Some(hit) = uniform_cache.lock().unwrap().get(&px) {
            return Ok(EncodedTile::Shared(Arc::clone(hit)));
        }
        let encoded = encode_imagery_with(rgba, size, format, enc_opts)?;
        let arc: Arc<[u8]> = Arc::from(encoded);
        let mut guard = uniform_cache.lock().unwrap();
        if guard.len() < 4096 {
            guard.insert(px, Arc::clone(&arc));
        }
        return Ok(EncodedTile::Shared(arc));
    }
    Ok(EncodedTile::Owned(encode_imagery_with(&stored_rows(rgba, size, xyz), size, format, enc_opts)?))
}

fn write_encoded_tile(writers: &mut FaceWriters, face: u8, z: u8, x: u32, y: u32, tile: &EncodedTile) -> Result<()> {
    match tile {
        EncodedTile::Owned(bytes) => writers.add(face, z, x, y, bytes),
        EncodedTile::Shared(arc) => {
            let id = FaceWriters::tile_id(z, x, y)?;
            writers.add_shared(face, id, z, x, y, arc.as_ptr() as usize, arc.as_ref())
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn process_imagery_subtree(
    proj: &dyn TileProjection,
    xyz: bool,
    src: &dyn ImagerySource,
    b: LonLatBounds,
    global: bool,
    format: ImageFormat,
    enc_opts: ImageryEncodeOptions,
    min_z: u8,
    max_z: u8,
    size: u32,
    resampling: Resampling,
    uniform_cache: &Mutex<HashMap<[u8; 4], Arc<[u8]>>>,
    writers: &mut FaceWriters,
    total_tiles: &mut u64,
    face: u8,
    z: u8,
    ix: u32,
    iy: u32,
) -> Result<Option<Vec<u8>>> {
    if !global && !tile_may_overlap_in(proj, face, z, ix, iy, b) {
        return Ok(None);
    }
    if max_z - z <= IMAGERY_SUBTREE_DEPTH {
        let mut coords = vec![(face, ix, iy)];
        for cur_z in z..max_z {
            let mut next = Vec::with_capacity(coords.len() * 4);
            for (f, cx, cy) in coords {
                for (nx, ny) in [(cx * 2, cy * 2), (cx * 2 + 1, cy * 2), (cx * 2, cy * 2 + 1), (cx * 2 + 1, cy * 2 + 1)] {
                    if global || tile_may_overlap_in(proj, f, cur_z + 1, nx, ny, b) {
                        next.push((f, nx, ny));
                    }
                }
            }
            coords = next;
            if coords.is_empty() {
                return Ok(None);
            }
        }
        let rendered: Vec<((u8, u32, u32), Vec<u8>)> = coords
            .into_par_iter()
            .filter_map(|(f, cx, cy)| {
                let rgba = render_imagery_tile_in(proj, xyz, src, f, max_z, cx, cy, size, resampling)?;
                Some(((f, cx, cy), rgba))
            })
            .collect();
        src.check_error()?;
        if rendered.is_empty() {
            return Ok(None);
        }
        let mut level: BTreeMap<(u8, u32, u32), Vec<u8>> = rendered.into_iter().collect();
        for cur_z in (z..=max_z).rev() {
            if cur_z >= min_z {
                let encoded: Vec<((u8, u32, u32), EncodedTile)> = level
                    .par_iter()
                    .map(|(&k, rgba)| Ok((k, encode_imagery_cached(rgba, xyz, size, format, enc_opts, uniform_cache)?)))
                    .collect::<Result<_>>()?;
                let y_max = (1u32 << cur_z) - 1;
                for ((f, cx, cy), tile) in encoded {
                    let y = if xyz { y_max - cy } else { cy };
                    write_encoded_tile(writers, f, cur_z, cx, y, &tile)?;
                    *total_tiles += 1;
                }
            }
            if cur_z > z {
                level = downsample_imagery_level(&level, size);
            }
        }
        return Ok(if z > min_z { level.remove(&(face, ix, iy)) } else { None });
    }

    // Recurse depth-first post-order so at most 4 child RGBA tiles live at each level.
    let tl = process_imagery_subtree(proj, xyz, src, b, global, format, enc_opts, min_z, max_z, size, resampling, uniform_cache, writers, total_tiles, face, z + 1, ix * 2, iy * 2 + 1)?;
    let tr = process_imagery_subtree(proj, xyz, src, b, global, format, enc_opts, min_z, max_z, size, resampling, uniform_cache, writers, total_tiles, face, z + 1, ix * 2 + 1, iy * 2 + 1)?;
    let bl = process_imagery_subtree(proj, xyz, src, b, global, format, enc_opts, min_z, max_z, size, resampling, uniform_cache, writers, total_tiles, face, z + 1, ix * 2, iy * 2)?;
    let br = process_imagery_subtree(proj, xyz, src, b, global, format, enc_opts, min_z, max_z, size, resampling, uniform_cache, writers, total_tiles, face, z + 1, ix * 2 + 1, iy * 2)?;
    if tl.is_none() && tr.is_none() && bl.is_none() && br.is_none() {
        return Ok(None);
    }
    let out = downsample_imagery_quad([tl.as_deref(), tr.as_deref(), bl.as_deref(), br.as_deref()], size);
    drop((tl, tr, bl, br));
    if z >= min_z {
        let tile = encode_imagery_cached(&out, xyz, size, format, enc_opts, uniform_cache)?;
        let y_max = (1u32 << z) - 1;
        let y = if xyz { y_max - iy } else { iy };
        write_encoded_tile(writers, face, z, ix, y, &tile)?;
        *total_tiles += 1;
    }
    Ok(if z > min_z { Some(out) } else { None })
}

fn downsample_imagery_quad(quads: [Option<&[u8]>; 4], size: u32) -> Vec<u8> {
    let half = size / 2;
    let q = [
        (quads[0], 0u32, 0u32),
        (quads[1], half, 0u32),
        (quads[2], 0u32, half),
        (quads[3], half, half),
    ];
    let mut out = vec![0u8; (size * size * 4) as usize];
    let sz = size as usize;
    let hf = half as usize;
    for (child_opt, ox, oy) in q {
        let Some(child) = child_opt else { continue };
        let opaque = child.chunks_exact(4).all(|p| p[3] == 255);
        if opaque {
            // Fast shift-only 2x2 box filter for fully opaque tiles (exact match with alpha-weighted average).
            for r in 0..hf {
                let row0 = (r * 2) * sz * 4;
                let row1 = (r * 2 + 1) * sz * 4;
                let dst_row = (oy as usize + r) * sz * 4 + ox as usize * 4;
                for c in 0..hf {
                    let i00 = row0 + c * 8;
                    let i01 = i00 + 4;
                    let i10 = row1 + c * 8;
                    let i11 = i10 + 4;
                    let dst = dst_row + c * 4;
                    out[dst] = ((child[i00] as u32 + child[i01] as u32 + child[i10] as u32 + child[i11] as u32 + 2) >> 2) as u8;
                    out[dst + 1] = ((child[i00 + 1] as u32 + child[i01 + 1] as u32 + child[i10 + 1] as u32 + child[i11 + 1] as u32 + 2) >> 2) as u8;
                    out[dst + 2] = ((child[i00 + 2] as u32 + child[i01 + 2] as u32 + child[i10 + 2] as u32 + child[i11 + 2] as u32 + 2) >> 2) as u8;
                    out[dst + 3] = 255;
                }
            }
        } else {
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
    }
    out
}

fn render_imagery_tile_in(
    proj: &dyn TileProjection,
    mercator: bool,
    src: &dyn ImagerySource,
    face: u8,
    z: u8,
    ix: u32,
    iy: u32,
    size: u32,
    mode: Resampling,
) -> Option<Vec<u8>> {
    if mercator {
        return src.render_tile_mercator(z, ix, iy, size, mode);
    }
    let n = (1u64 << z) as f64;
    let s = size as f64;
    let sz = size as usize;
    let mut lon_lats = Vec::with_capacity(sz * sz);
    let (mut west, mut east, mut south, mut north) = (f64::INFINITY, f64::NEG_INFINITY, f64::INFINITY, f64::NEG_INFINITY);
    for row in 0..size {
        // North-up face coordinates: row 0 is the top edge (largest fy in this tile).
        let fy = (iy as f64 + ((size - 1 - row) as f64 + 0.5) / s) / n;
        for col in 0..size {
            let fx = (ix as f64 + (col as f64 + 0.5) / s) / n;
            let (lon, lat) = proj.to_lon_lat(face, fx, fy);
            if lon < west { west = lon; }
            if lon > east { east = lon; }
            if lat < south { south = lat; }
            if lat > north { north = lat; }
            lon_lats.push((lon, lat));
        }
    }
    // Conservative padding for bilinear boundary samples and antimeridian-spanning HEALPix tiles.
    let (west, east) = if east - west > 180.0 {
        (-180.0, 180.0)
    } else {
        ((west - 0.1).max(-180.0), (east + 0.1).min(180.0))
    };
    let tb = LonLatBounds {
        west,
        south: (south - 0.1).max(-90.0),
        east,
        north: (north + 0.1).min(90.0),
    };
    src.render_tile_lon_lats(&lon_lats, tb, size, mode)
}

fn downsample_imagery_level(children: &BTreeMap<(u8, u32, u32), Vec<u8>>, size: u32) -> BTreeMap<(u8, u32, u32), Vec<u8>> {
    let mut parents: Vec<(u8, u32, u32)> = children.keys().map(|&(f, ix, iy)| (f, ix >> 1, iy >> 1)).collect();
    parents.sort_unstable();
    parents.dedup();
    parents
        .into_par_iter()
        .map(|(f, px, py)| {
            // tileY is "up": top half of parent comes from iy = 2*py + 1, bottom half from 2*py.
            let out = downsample_imagery_quad(
                [
                    children.get(&(f, px * 2, py * 2 + 1)).map(Vec::as_slice),
                    children.get(&(f, px * 2 + 1, py * 2 + 1)).map(Vec::as_slice),
                    children.get(&(f, px * 2, py * 2)).map(Vec::as_slice),
                    children.get(&(f, px * 2 + 1, py * 2)).map(Vec::as_slice),
                ],
                size,
            );
            ((f, px, py), out)
        })
        .collect()
}

/// Render a HEALPix DEM bundle (Mapterhorn lossless WebP by default) from `src` into `out_dir`.
pub fn build_dem(
    src: &dyn DemSource,
    encoding: DemEncoding,
    opts: &RasterOptions,
    out_dir: &Path,
    cache_dir: &Path,
) -> Result<RasterStats> {
    build_dem_with(&Healpix, false, src, encoding, DemFormat::Webp, opts, out_dir, cache_dir)
}

/// Render DEM tiles in `proj` (single XYZ `.pmtiles` when `xyz` is true, else a multi-face bundle
/// in `out` with `index.json`).
pub fn build_dem_with(
    proj: &dyn TileProjection,
    xyz: bool,
    src: &dyn DemSource,
    encoding: DemEncoding,
    format: DemFormat,
    opts: &RasterOptions,
    out: &Path,
    cache_dir: &Path,
) -> Result<RasterStats> {
    let b = src.bounds();
    let mut spec = BundleSpec::dem(encoding, format, opts.tile_size, opts.min_order, opts.max_order, &opts.attribution).with_projection(proj).with_equaltiles(opts.equaltiles);
    if xyz {
        spec = spec.with_bounds([b.west, b.south, b.east, b.north]);
        if let Some((lon, lat, cz)) = opts.center {
            spec = spec.with_center(lon, lat, cz);
        }
    }
    let mut writers = if xyz {
        FaceWriters::xyz(out, cache_dir, spec.clone())?
    } else {
        FaceWriters::with_spec(out, cache_dir, spec.clone())?
    };
    let size = opts.tile_size;
    let max_z = opts.max_order;
    let min_z = opts.min_order;

    let coords = tiles_for_bounds_in(proj, max_z, b);
    let rendered: Vec<((u8, u32, u32), Vec<Option<f32>>)> = coords
        .into_par_iter()
        .filter_map(|(face, ix, iy)| {
            let elevs = render_dem_tile_in(proj, xyz, src, face, max_z, ix, iy, size, opts.resampling)?;
            Some(((face, ix, iy), elevs))
        })
        .collect();

    let mut level: BTreeMap<(u8, u32, u32), Vec<Option<f32>>> = rendered.into_iter().collect();
    let mut total_tiles = 0u64;

    for z in (min_z..=max_z).rev() {
        let encoded: Vec<((u8, u32, u32), Vec<u8>)> = level
            .par_iter()
            .map(|(&k, elevs)| Ok((k, encode_dem_with_format(&stored_rows(elevs, size, xyz), size, encoding, format)?)))
            .collect::<Result<_>>()?;
        let y_max = (1u32 << z) - 1;
        for ((face, ix, iy), bytes) in encoded {
            let y = if xyz { y_max - iy } else { iy };
            writers.add(face, z, ix, y, &bytes)?;
            total_tiles += 1;
        }
        if z > min_z {
            level = downsample_dem_level(&level, size);
        }
    }

    let faces = writers.finish()?;
    let bytes = faces.iter().map(|f| f.bytes).sum();
    if !xyz {
        crate::core::bundle::write_index_with_spec(out, &faces, &spec, &opts.source)?;
    }
    Ok(RasterStats { tiles: total_tiles, bytes, faces })
}

/// The heights of the tiles of an order, as `hpxd` has them.
type Heights = BTreeMap<(u8, u32, u32), Vec<f32>>;

/// Render an EqualTiles bundle of `hpxd` elevation tiles in `out`, with `index.json`: the orders from
/// `min_order` up, `gap` apart, each predicted from the one before as a reader decodes it.
pub fn build_hpxd(proj: &dyn TileProjection, src: &dyn DemSource, hpxd: &hpxd::Options, opts: &RasterOptions, out: &Path, cache_dir: &Path) -> Result<RasterStats> {
    let (size, min_z, max_z, gap) = (opts.tile_size, opts.min_order, opts.max_order, hpxd.gap);
    hpxd.check(size)?;
    ensure!(min_z <= max_z && (max_z - min_z) % gap == 0, "hpxd: orders {gap} apart do not lead from {min_z} to {max_z}");
    let spec = BundleSpec::hpxd(*hpxd, size, min_z, max_z, &opts.attribution).with_projection(proj).with_equaltiles(opts.equaltiles);
    let mut writers = FaceWriters::with_spec(out, cache_dir, spec.clone())?;

    // Finer orders are averaged into coarser ones, but coarser tiles come first in the prediction:
    // the orders kept wait here, from the finest.
    let mut level: BTreeMap<(u8, u32, u32), Vec<Option<f32>>> = tiles_for_bounds_in(proj, max_z, src.bounds())
        .into_par_iter()
        .filter_map(|(face, ix, iy)| Some(((face, ix, iy), render_dem_tile_in(proj, false, src, face, max_z, ix, iy, size, opts.resampling)?)))
        .collect::<Vec<_>>()
        .into_iter()
        .collect();
    let mut kept: Vec<(u8, Heights)> = vec![];
    for z in (min_z..=max_z).rev() {
        let coarser = if z > min_z { downsample_dem_level(&level, size) } else { BTreeMap::new() };
        let level = std::mem::replace(&mut level, coarser);
        if (z - min_z) % gap == 0 {
            let heights = |t: Vec<Option<f32>>| stored_rows(&t, size, false).iter().map(|h| h.filter(|h| h.is_finite()).unwrap_or(f32::NAN)).collect();
            kept.push((z, level.into_par_iter().map(|(k, t)| (k, heights(t))).collect()));
        }
    }

    let mut decoded = Heights::new();
    let mut total_tiles = 0;
    while let Some((z, tiles)) = kept.pop() {
        let encoded = tiles
            .into_par_iter()
            .map(|((face, ix, iy), heights)| {
                let prediction = decoded.get(&(face, ix >> gap, iy >> gap)).map(|ancestor| {
                    let sub = (0..gap).fold(0, |s, i| s | (ix >> i & 1 | (iy >> i & 1) << 1) << (2 * i));
                    hpxd::predict(ancestor, sub, gap, size, hpxd.step_m())
                });
                let Some((payload, heights)) = hpxd::encode(&heights, prediction.as_deref(), size, hpxd)? else { return Ok(None) };
                Ok(Some(((face, ix, iy), hpxd::deflate(&payload)?, heights)))
            })
            .collect::<Result<Vec<_>>>()?;
        decoded.clear();
        for ((face, ix, iy), bytes, heights) in encoded.into_iter().flatten() {
            writers.add(face, z, ix, iy, &bytes)?;
            total_tiles += 1;
            decoded.insert((face, ix, iy), heights);
        }
    }

    let faces = writers.finish()?;
    let bytes = faces.iter().map(|f| f.bytes).sum();
    crate::core::bundle::write_index_with_spec(out, &faces, &spec, &opts.source)?;
    Ok(RasterStats { tiles: total_tiles, bytes, faces })
}

fn render_dem_tile_in(
    proj: &dyn TileProjection,
    mercator: bool,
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
            let sample = if mercator {
                src.sample_mercator(fx, fy, mode)
            } else {
                let (lon, lat) = proj.to_lon_lat(face, fx, fy);
                src.sample(lon, lat, mode)
            };
            if let Some(v) = sample {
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
