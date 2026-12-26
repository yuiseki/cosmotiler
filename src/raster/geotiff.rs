//! Pure-Rust GeoTIFF reader for geographic and projected Equirectangular Imagery and DEM rasters
//! on any [`ReferenceBody`](crate::core::body::ReferenceBody).

use std::collections::{BTreeMap, HashMap};
use std::fs::File;
use std::io::BufReader;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex};

use anyhow::{Context, Result, bail};
use tiff::ColorType;
use tiff::decoder::{Decoder, DecodingResult, Limits};
use tiff::tags::Tag;

use crate::core::body::{self, CustomBody, ReferenceBody};
use crate::core::projection::{TileProjection, WebMercator};
use crate::raster::grid::{
    DemGrid, GeoTransform, GridCrs, ImagerySource, LonLatBounds, Resampling, RgbaGrid,
    WEB_MERCATOR_HALF_WORLD, lon_lat_to_mercator_m, mercator_m_to_lon_lat, precompute_mercator_col_row,
};

/// Read raw affine transform in the file's native CRS units (degrees or metres).
fn read_raw_geotransform<R: std::io::Read + std::io::Seek>(dec: &mut Decoder<R>) -> Result<GeoTransform> {
    if let Ok(scale) = dec.get_tag_f64_vec(Tag::ModelPixelScaleTag) {
        if let Ok(tie) = dec.get_tag_f64_vec(Tag::ModelTiepointTag) {
            if scale.len() >= 2 && tie.len() >= 6 && scale[0] != 0.0 && scale[1] != 0.0 {
                let (i, j, x, y) = (tie[0], tie[1], tie[3], tie[4]);
                let pixel_lon = scale[0];
                let pixel_lat = -scale[1];
                let origin_lon = x - i * pixel_lon;
                let origin_lat = y - j * pixel_lat;
                return Ok(GeoTransform { origin_lon, origin_lat, pixel_lon, pixel_lat });
            }
        }
    }
    if let Ok(m) = dec.get_tag_f64_vec(Tag::ModelTransformationTag) {
        if m.len() >= 16 && m[0] != 0.0 && m[5] != 0.0 {
            return Ok(GeoTransform {
                origin_lon: m[3],
                origin_lat: m[7],
                pixel_lon: m[0],
                pixel_lat: m[5],
            });
        }
    }
    bail!("GeoTIFF is missing ModelPixelScale/ModelTiepoint (33550/33922) or ModelTransformation (34264)")
}

/// Convert a raw GeoTIFF affine transform into geographic/planetographic `(lon, lat)` degrees.
/// Supports:
/// - Geographic / planetographic CRS (degrees)
/// - Projected Equirectangular / Equidistant Cylindrical (`ProjCoordTransGeoKey = 17`),
///   building a [`CustomBody`] from embedded GeoKeys (`GeogSemiMajorAxisGeoKey = 2057`,
///   `GeogSemiMinorAxisGeoKey = 2058`, `GeogInvFlatteningGeoKey = 2059`) or falling back to
///   `fallback_body`.
/// Also normalizes `[180..360]` eastern-hemisphere tiles (common in PDS planetary mosaics) into
/// `[-180..0]`.
fn read_geotransform<R: std::io::Read + std::io::Seek>(
    dec: &mut Decoder<R>,
    width: usize,
    height: usize,
    fallback_body: &dyn ReferenceBody,
) -> Result<(GeoTransform, GridCrs)> {
    let mut tf = read_raw_geotransform(dec)?;
    let mut crs = GridCrs::Geographic;

    if let Ok(keys) = dec.get_tag_u16_vec(Tag::GeoKeyDirectoryTag) {
        let doubles = dec.get_tag_f64_vec(Tag::GeoDoubleParamsTag).unwrap_or_default();
        let mut model_type: Option<u16> = None;
        let mut projected_cs: Option<u16> = None;
        let mut coord_trans: Option<u16> = None;
        let mut semi_major: Option<f64> = None;
        let mut semi_minor: Option<f64> = None;
        let mut inv_flattening: Option<f64> = None;
        let mut std_parallel_1_deg: f64 = 0.0;
        let mut center_lon_deg: f64 = 0.0;
        let mut false_easting: f64 = 0.0;
        let mut false_northing: f64 = 0.0;

        if keys.len() >= 4 {
            let nkeys = keys[3] as usize;
            let get_double = |loc: u16, offset: u16| -> Option<f64> {
                if loc == 34736 {
                    doubles.get(offset as usize).copied()
                } else {
                    None
                }
            };
            for k in 0..nkeys {
                let base = 4 + k * 4;
                if base + 3 >= keys.len() {
                    break;
                }
                let (key_id, loc, _cnt, val) = (keys[base], keys[base + 1], keys[base + 2], keys[base + 3]);
                match key_id {
                    1024 if loc == 0 => model_type = Some(val),   // GTModelTypeGeoKey
                    3072 if loc == 0 => projected_cs = Some(val), // ProjectedCSTypeGeoKey
                    3075 if loc == 0 => coord_trans = Some(val),  // ProjCoordTransGeoKey
                    2057 => if let Some(v) = get_double(loc, val) { semi_major = Some(v); }, // GeogSemiMajorAxisGeoKey
                    2058 => if let Some(v) = get_double(loc, val) { semi_minor = Some(v); }, // GeogSemiMinorAxisGeoKey
                    2059 => if let Some(v) = get_double(loc, val) { inv_flattening = Some(v); }, // GeogInvFlatteningGeoKey
                    3078 => if let Some(v) = get_double(loc, val) { std_parallel_1_deg = v; }, // ProjStdParallel1GeoKey
                    3080 | 3088 => if let Some(v) = get_double(loc, val) { center_lon_deg = v; }, // ProjNatOriginLong / ProjCenterLong
                    3082 => if let Some(v) = get_double(loc, val) { false_easting = v; }, // ProjFalseEastingGeoKey
                    3083 => if let Some(v) = get_double(loc, val) { false_northing = v; }, // ProjFalseNorthingGeoKey
                    _ => {}
                }
            }
        }

        // GTModelTypeGeoKey == 1 (ModelTypeProjected)
        if model_type == Some(1) {
            if matches!(projected_cs, Some(3857 | 3785)) || coord_trans == Some(7) {
                crs = GridCrs::WebMercator3857;
            } else {
                match coord_trans {
                    // 17 = CT_Equirectangular (Equidistant Cylindrical)
                    Some(17) => {
                        let embedded = semi_major.map(|a| {
                            if let Some(b) = semi_minor {
                                CustomBody { name: "geotiff".into(), semi_major: a, semi_minor: b }
                            } else if let Some(inv_f) = inv_flattening {
                                CustomBody::from_inv_flattening("geotiff", a, inv_f)
                            } else {
                                CustomBody::sphere("geotiff", a)
                            }
                        });
                        let ref_body: &dyn ReferenceBody = match embedded.as_ref() {
                            Some(b) => b,
                            None => fallback_body,
                        };
                        let r = ref_body.semi_major_axis();
                        let cos_phi1 = std_parallel_1_deg.to_radians().cos();
                        if r <= 0.0 || cos_phi1.abs() < 1e-12 {
                            bail!("invalid Equirectangular projection parameters (R={r}, phi1={std_parallel_1_deg})");
                        }
                        let (origin_lon, origin_lat) = ref_body.equirectangular_to_lon_lat(
                            tf.origin_lon,
                            tf.origin_lat,
                            std_parallel_1_deg,
                            center_lon_deg,
                            false_easting,
                            false_northing,
                        );
                        let (lon1, lat1) = ref_body.equirectangular_to_lon_lat(
                            tf.origin_lon + tf.pixel_lon,
                            tf.origin_lat + tf.pixel_lat,
                            std_parallel_1_deg,
                            center_lon_deg,
                            false_easting,
                            false_northing,
                        );
                        tf = GeoTransform {
                            origin_lon,
                            origin_lat,
                            pixel_lon: lon1 - origin_lon,
                            pixel_lat: lat1 - origin_lat,
                        };
                    }
                    Some(other) => {
                        bail!("unsupported projected GeoTIFF coordinate transform code {other} (supported: geographic, EPSG:3857, or CT_Equirectangular=17)");
                    }
                    None => {}
                }
            }
        }
    }

    // Normalize [180..360] planetocentric eastern tiles into [-180..0] (geographic only).
    if crs == GridCrs::Geographic {
        let b = tf.bounds(width, height);
        if b.west >= 180.0 - 1e-6 && b.east > 180.0 {
            tf.origin_lon -= 360.0;
        }
    }

    Ok((tf, crs))
}

fn read_nodata<R: std::io::Read + std::io::Seek>(dec: &mut Decoder<R>) -> Option<f32> {
    dec.get_tag_ascii_string(Tag::GdalNodata)
        .ok()
        .and_then(|s| s.trim().trim_end_matches('\0').parse::<f32>().ok())
}

/// Read an imagery raster file using the default reference body as fallback when GeoKeys omit one.
pub fn read_imagery_file(path: &Path) -> Result<RgbaGrid> {
    read_imagery_file_on(path, body::default_body())
}

/// The semi-major axis a GeoTIFF names in its GeoKeys (`GeogSemiMajorAxisGeoKey`, 2057), if any:
/// which body it maps, when the file says. None for other files and when it cannot be read.
pub fn geotiff_semi_major_axis(path: &Path) -> Option<f64> {
    let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
    if !matches!(ext.as_str(), "tif" | "tiff") {
        return None;
    }
    let mut dec = Decoder::new(std::io::BufReader::new(std::fs::File::open(path).ok()?)).ok()?;
    let keys = dec.get_tag_u16_vec(Tag::GeoKeyDirectoryTag).ok()?;
    let doubles = dec.get_tag_f64_vec(Tag::GeoDoubleParamsTag).unwrap_or_default();
    let n = *keys.get(3)? as usize;
    (0..n).filter_map(|k| keys.get(4 + k * 4..8 + k * 4)).find(|e| e[0] == 2057 && e[1] == 34736).and_then(|e| doubles.get(e[3] as usize).copied())
}

/// Read an imagery raster file on `fallback_body`: GeoTIFF (`.tif`/`.tiff`) with embedded
/// georeferencing, or a global equirectangular image (`.jpg`/`.jpeg`/`.png`/`.webp`).
pub fn read_imagery_file_on(path: &Path, fallback_body: &dyn ReferenceBody) -> Result<RgbaGrid> {
    let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
    if matches!(ext.as_str(), "tif" | "tiff") {
        return read_imagery_geotiff_on(path, fallback_body);
    }
    let img = image::open(path).with_context(|| format!("opening image {}", path.display()))?.to_rgba8();
    let (w, h) = img.dimensions();
    if w == 0 || h == 0 {
        bail!("empty image: {}", path.display());
    }
    let transform = GeoTransform {
        origin_lon: -180.0,
        origin_lat: 90.0,
        pixel_lon: 360.0 / w as f64,
        pixel_lat: -180.0 / h as f64,
    };
    Ok(RgbaGrid::new(w as usize, h as usize, transform, img.into_raw()))
}

/// Read a geographic or projected Equirectangular GeoTIFF as an RGBA8 imagery grid.
pub fn read_imagery_geotiff(path: &Path) -> Result<RgbaGrid> {
    read_imagery_geotiff_on(path, body::default_body())
}

/// Inspect a GeoTIFF's dimensions `(width, height)` without decoding pixel data.
/// Returns `None` for non-GeoTIFF files or unreadable headers.
pub fn geotiff_dimensions(path: &Path) -> Option<(usize, usize)> {
    let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
    if !matches!(ext.as_str(), "tif" | "tiff") {
        return None;
    }
    let mut dec = Decoder::new(BufReader::new(File::open(path).ok()?)).ok()?;
    let (w, h) = dec.dimensions().ok()?;
    Some((w as usize, h as usize))
}

/// Target ground resolution for selecting an internal COG overview IFD.
#[derive(Debug, Clone, Copy)]
pub struct OverviewTarget {
    /// Degrees per output pixel at the requested maximum zoom (used for `GridCrs::Geographic`).
    pub deg_per_px: f64,
    /// Web Mercator metres per output pixel at the requested maximum zoom (used for `GridCrs::WebMercator3857`).
    pub m_per_px: f64,
}

impl OverviewTarget {
    /// Target resolution at Web Mercator zoom `max_zoom` with `tile_size`-pixel tiles.
    pub fn for_zoom(max_zoom: u8, tile_size: u32) -> Self {
        let total_px = (1u64 << max_zoom) as f64 * tile_size.max(1) as f64;
        Self {
            deg_per_px: 360.0 / total_px,
            m_per_px: (2.0 * WEB_MERCATOR_HALF_WORLD) / total_px,
        }
    }
}

/// Select the coarsest internal COG overview IFD whose ground resolution is still finer than or
/// equal to `target` (so output quality is preserved while avoiding unnecessary full-res decoding).
/// Leaves `dec` positioned on the selected IFD and returns `(ifd_index, width, height, transform)`.
fn select_overview_ifd<R: std::io::Read + std::io::Seek>(
    dec: &mut Decoder<R>,
    base_w: usize,
    base_h: usize,
    base_tf: GeoTransform,
    crs: GridCrs,
    target: Option<OverviewTarget>,
) -> Result<(usize, usize, usize, GeoTransform)> {
    let Some(t) = target else {
        return Ok((0, base_w, base_h, base_tf));
    };
    let target_px = match crs {
        GridCrs::Geographic => t.deg_per_px,
        GridCrs::WebMercator3857 => t.m_per_px,
    };
    let base_px = base_tf.pixel_lon.abs().min(base_tf.pixel_lat.abs());
    if base_px <= 0.0 || target_px <= base_px * 1.5 || !dec.more_images() {
        return Ok((0, base_w, base_h, base_tf));
    }

    let base_aspect = base_w as f64 / base_h.max(1) as f64;
    let mut best_ifd = 0usize;
    let mut best_w = base_w;
    let mut best_h = base_h;
    let mut best_px = base_px;
    let mut idx = 0usize;

    while dec.more_images() {
        if dec.next_image().is_err() {
            break;
        }
        idx += 1;
        // Skip transparency mask IFDs (NewSubfileType bit 2 = 4).
        if let Ok(subfile) = dec.get_tag_u32(Tag::NewSubfileType) {
            if (subfile & 4) != 0 {
                continue;
            }
        }
        let Ok((ow, oh)) = dec.dimensions() else { continue };
        let (ow, oh) = (ow as usize, oh as usize);
        if ow == 0 || oh == 0 || ow >= base_w || oh >= base_h {
            continue;
        }
        let aspect = ow as f64 / oh as f64;
        if (aspect - base_aspect).abs() / base_aspect.max(1e-9) > 0.05 {
            continue;
        }
        let scale_x = base_w as f64 / ow as f64;
        let scale_y = base_h as f64 / oh as f64;
        let ov_px = (base_tf.pixel_lon.abs() * scale_x).min(base_tf.pixel_lat.abs() * scale_y);
        if ov_px <= target_px && ov_px > best_px {
            best_ifd = idx;
            best_w = ow;
            best_h = oh;
            best_px = ov_px;
        }
    }

    dec.seek_to_image(best_ifd)?;
    if best_ifd == 0 {
        return Ok((0, base_w, base_h, base_tf));
    }
    let scaled_tf = GeoTransform {
        origin_lon: base_tf.origin_lon,
        origin_lat: base_tf.origin_lat,
        pixel_lon: base_tf.pixel_lon * (base_w as f64 / best_w as f64),
        pixel_lat: base_tf.pixel_lat * (base_h as f64 / best_h as f64),
    };
    Ok((best_ifd, best_w, best_h, scaled_tf))
}

/// Convert a decoded TIFF buffer (`n` pixels) into RGBA8 bytes, applying optional nodata masking.
fn decoding_result_to_rgba(
    color: ColorType,
    img: DecodingResult,
    n: usize,
    nodata_u8: Option<u8>,
    nodata_f32: Option<f32>,
    f32_scale_override: Option<f32>,
) -> Result<Vec<u8>> {
    let mut rgba = Vec::with_capacity(n * 4);
    let is_f32_nodata = |x: f32| -> bool {
        !x.is_finite() || nodata_f32.is_some_and(|nd| (x - nd).abs() <= nd.abs().max(1.0) * 1e-5)
    };
    let f32_scale = |vals: &[f32]| -> f32 {
        if let Some(s) = f32_scale_override {
            return s;
        }
        let mut max_v = 0.0f32;
        for &x in vals {
            if !is_f32_nodata(x) && x > max_v {
                max_v = x;
            }
        }
        if max_v <= 2.0 { 255.0 } else { 1.0 }
    };
    let f32_to_u8 = |x: f32, scale: f32| -> u8 { (x * scale).clamp(0.0, 255.0).round() as u8 };
    let to_u8 = |v: u16| (v >> 8) as u8;
    match (color, img) {
        (ColorType::RGBA(8), DecodingResult::U8(v)) => rgba = v,
        (ColorType::RGB(8), DecodingResult::U8(v)) => {
            if let Some(nd) = nodata_u8 {
                for c in v.chunks_exact(3) {
                    let a = if c[0] == nd && c[1] == nd && c[2] == nd { 0 } else { 255 };
                    rgba.extend_from_slice(&[c[0], c[1], c[2], a]);
                }
            } else {
                for c in v.chunks_exact(3) {
                    rgba.extend_from_slice(&[c[0], c[1], c[2], 255]);
                }
            }
        }
        (ColorType::Gray(8), DecodingResult::U8(v)) => {
            if let Some(nd) = nodata_u8 {
                for g in v {
                    let a = if g == nd { 0 } else { 255 };
                    rgba.extend_from_slice(&[g, g, g, a]);
                }
            } else {
                for g in v {
                    rgba.extend_from_slice(&[g, g, g, 255]);
                }
            }
        }
        (ColorType::GrayA(8), DecodingResult::U8(v)) => {
            for c in v.chunks_exact(2) {
                rgba.extend_from_slice(&[c[0], c[0], c[0], c[1]]);
            }
        }
        (ColorType::RGBA(16), DecodingResult::U16(v)) => {
            for c in v.chunks_exact(4) {
                rgba.extend_from_slice(&[to_u8(c[0]), to_u8(c[1]), to_u8(c[2]), to_u8(c[3])]);
            }
        }
        (ColorType::RGB(16), DecodingResult::U16(v)) => {
            for c in v.chunks_exact(3) {
                rgba.extend_from_slice(&[to_u8(c[0]), to_u8(c[1]), to_u8(c[2]), 255]);
            }
        }
        (ColorType::Gray(16), DecodingResult::U16(v)) => {
            for g in v {
                let b = to_u8(g);
                rgba.extend_from_slice(&[b, b, b, 255]);
            }
        }
        (_, DecodingResult::F32(v)) if v.len() == n * 3 => {
            let scale = f32_scale(&v);
            for c in v.chunks_exact(3) {
                if is_f32_nodata(c[0]) || is_f32_nodata(c[1]) || is_f32_nodata(c[2]) {
                    rgba.extend_from_slice(&[0, 0, 0, 0]);
                } else {
                    rgba.extend_from_slice(&[
                        f32_to_u8(c[0], scale),
                        f32_to_u8(c[1], scale),
                        f32_to_u8(c[2], scale),
                        255,
                    ]);
                }
            }
        }
        (_, DecodingResult::F32(v)) if v.len() == n * 4 => {
            let scale = f32_scale(&v);
            for c in v.chunks_exact(4) {
                if is_f32_nodata(c[0]) || is_f32_nodata(c[1]) || is_f32_nodata(c[2]) || is_f32_nodata(c[3]) {
                    rgba.extend_from_slice(&[0, 0, 0, 0]);
                } else {
                    rgba.extend_from_slice(&[
                        f32_to_u8(c[0], scale),
                        f32_to_u8(c[1], scale),
                        f32_to_u8(c[2], scale),
                        f32_to_u8(c[3], scale),
                    ]);
                }
            }
        }
        (_, DecodingResult::F32(v)) if v.len() == n => {
            let scale = f32_scale(&v);
            for g in v {
                if is_f32_nodata(g) {
                    rgba.extend_from_slice(&[0, 0, 0, 0]);
                } else {
                    let b = f32_to_u8(g, scale);
                    rgba.extend_from_slice(&[b, b, b, 255]);
                }
            }
        }
        (ct, _) => bail!("unsupported imagery GeoTIFF color type: {ct:?}"),
    }
    if rgba.len() != n * 4 {
        bail!("imagery GeoTIFF pixel count mismatch: got {} bytes for {n} RGBA pixels", rgba.len());
    }
    Ok(rgba)
}

/// Read an imagery raster file on `fallback_body`, optionally selecting a matching local COG overview IFD.
pub fn read_imagery_file_for_zoom_on(
    path: &Path,
    fallback_body: &dyn ReferenceBody,
    target: Option<OverviewTarget>,
) -> Result<RgbaGrid> {
    let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
    if matches!(ext.as_str(), "tif" | "tiff") {
        return read_imagery_geotiff_for_zoom_on(path, fallback_body, target);
    }
    read_imagery_file_on(path, fallback_body)
}

/// Read a geographic or projected Equirectangular GeoTIFF as an RGBA8 imagery grid, using
/// `fallback_body` if projected GeoKeys do not embed an ellipsoid.
pub fn read_imagery_geotiff_on(path: &Path, fallback_body: &dyn ReferenceBody) -> Result<RgbaGrid> {
    read_imagery_geotiff_for_zoom_on(path, fallback_body, None)
}

/// Read a GeoTIFF as an RGBA8 imagery grid, optionally selecting a local COG overview IFD for `target`.
pub fn read_imagery_geotiff_for_zoom_on(
    path: &Path,
    fallback_body: &dyn ReferenceBody,
    target: Option<OverviewTarget>,
) -> Result<RgbaGrid> {
    let f = File::open(path).with_context(|| format!("opening {}", path.display()))?;
    let mut dec = Decoder::new(BufReader::new(f))?.with_limits(Limits::unlimited());
    let (base_w, base_h) = dec.dimensions()?;
    let (base_tf, crs) = read_geotransform(&mut dec, base_w as usize, base_h as usize, fallback_body)?;
    let nodata_f32 = read_nodata(&mut dec);
    let nodata_u8 = nodata_f32.and_then(|v| {
        if v.is_finite() && (0.0..=255.0).contains(&v) && v.fract() == 0.0 {
            Some(v as u8)
        } else {
            None
        }
    });
    let (_ifd, w, h, transform) = select_overview_ifd(&mut dec, base_w as usize, base_h as usize, base_tf, crs, target)?;
    let color = dec.colortype()?;
    let img = dec.read_image()?;
    let n = w * h;
    let rgba = decoding_result_to_rgba(color, img, n, nodata_u8, nodata_f32, None)?;
    Ok(RgbaGrid::new_with_crs(w, h, transform, crs, rgba))
}

struct CachedChunk {
    width: usize,
    data: Arc<[u8]>,
}

struct ChunkLru {
    entries: HashMap<u32, (u64, Arc<CachedChunk>)>,
    order: BTreeMap<u64, u32>,
    tick: u64,
    bytes: usize,
    max_bytes: usize,
}

impl ChunkLru {
    fn new(max_bytes: usize) -> Self {
        Self {
            entries: HashMap::new(),
            order: BTreeMap::new(),
            tick: 0,
            bytes: 0,
            max_bytes: max_bytes.max(1 << 20),
        }
    }

    fn get(&mut self, idx: u32) -> Option<Arc<CachedChunk>> {
        let (old_tick, chunk) = self.entries.get_mut(&idx)?;
        self.order.remove(old_tick);
        self.tick += 1;
        *old_tick = self.tick;
        self.order.insert(self.tick, idx);
        Some(Arc::clone(chunk))
    }

    fn insert(&mut self, idx: u32, chunk: Arc<CachedChunk>) {
        if let Some((old_tick, old)) = self.entries.remove(&idx) {
            self.order.remove(&old_tick);
            self.bytes = self.bytes.saturating_sub(old.data.len());
        }
        let sz = chunk.data.len();
        while self.bytes + sz > self.max_bytes && !self.order.is_empty() {
            if let Some((&oldest_tick, &oldest_idx)) = self.order.iter().next() {
                self.order.remove(&oldest_tick);
                if let Some((_, evicted)) = self.entries.remove(&oldest_idx) {
                    self.bytes = self.bytes.saturating_sub(evicted.data.len());
                }
            }
        }
        self.tick += 1;
        self.bytes += sz;
        self.order.insert(self.tick, idx);
        self.entries.insert(idx, (self.tick, chunk));
    }
}

/// On-demand, bounded-memory GeoTIFF imagery source reading tiles/strips through an LRU cache,
/// with single-flight chunk deduplication, per-tile lock-free chunk fetching, file-wide Float32
/// scaling, and optional local COG overview IFD selection.
pub struct TiledGeoTiff {
    path: PathBuf,
    ifd_index: usize,
    pub width: usize,
    pub height: usize,
    chunk_w: usize,
    chunk_h: usize,
    chunks_x: usize,
    chunks_y: usize,
    pub transform: GeoTransform,
    pub crs: GridCrs,
    color: ColorType,
    nodata_u8: Option<u8>,
    nodata_f32: Option<f32>,
    f32_scale: Option<f32>,
    cache: Mutex<ChunkLru>,
    inflight: Mutex<HashMap<u32, Arc<(Mutex<bool>, Condvar)>>>,
    decoders: Mutex<Vec<Decoder<BufReader<File>>>>,
    error: Mutex<Option<String>>,
}

impl TiledGeoTiff {
    /// Open a GeoTIFF for on-demand chunk decoding with an LRU cache capped at `cache_bytes`.
    pub fn open_on(path: &Path, fallback_body: &dyn ReferenceBody, cache_bytes: usize) -> Result<Self> {
        Self::open_for_zoom_on(path, fallback_body, cache_bytes, None)
    }

    /// Open a GeoTIFF for on-demand chunk decoding, optionally selecting a local COG overview IFD
    /// matching `target`.
    pub fn open_for_zoom_on(
        path: &Path,
        fallback_body: &dyn ReferenceBody,
        cache_bytes: usize,
        target: Option<OverviewTarget>,
    ) -> Result<Self> {
        let f = File::open(path).with_context(|| format!("opening {}", path.display()))?;
        let mut dec = Decoder::new(BufReader::new(f))?.with_limits(Limits::unlimited());
        let (base_w, base_h) = dec.dimensions()?;
        let (base_tf, crs) = read_geotransform(&mut dec, base_w as usize, base_h as usize, fallback_body)?;
        let nodata_f32 = read_nodata(&mut dec);
        let nodata_u8 = nodata_f32.and_then(|v| {
            if v.is_finite() && (0.0..=255.0).contains(&v) && v.fract() == 0.0 {
                Some(v as u8)
            } else {
                None
            }
        });
        let (ifd_index, w, h, transform) = select_overview_ifd(&mut dec, base_w as usize, base_h as usize, base_tf, crs, target)?;
        let color = dec.colortype()?;
        let (cw, ch) = dec.chunk_dimensions();
        let chunk_w = (cw as usize).max(1);
        let chunk_h = (ch as usize).max(1);
        let chunks_x = w.div_ceil(chunk_w);
        let chunks_y = h.div_ceil(chunk_h);

        // Determine a single consistent Float32 scale across the whole file so dark chunks of a
        // 0..255 Float32 image are never scaled differently from bright chunks.
        let is_float = matches!(
            color,
            ColorType::Gray(32) | ColorType::RGB(32) | ColorType::RGBA(32) | ColorType::GrayA(32)
        );
        let mut f32_scale = None;
        if is_float {
            let total_chunks = (chunks_x * chunks_y) as u32;
            let sample_step = (total_chunks / 8).max(1);
            let mut max_v = 0.0f32;
            let mut any_valid = false;
            let is_f32_nodata = |x: f32| -> bool {
                !x.is_finite() || nodata_f32.is_some_and(|nd| (x - nd).abs() <= nd.abs().max(1.0) * 1e-5)
            };
            let mut ci = 0u32;
            while ci < total_chunks {
                if let Ok(DecodingResult::F32(vals)) = dec.read_chunk(ci) {
                    for &x in &vals {
                        if !is_f32_nodata(x) {
                            any_valid = true;
                            if x > max_v {
                                max_v = x;
                            }
                        }
                    }
                    if max_v > 2.0 {
                        break;
                    }
                }
                ci = ci.saturating_add(sample_step);
            }
            if any_valid {
                f32_scale = Some(if max_v <= 2.0 { 255.0 } else { 1.0 });
            }
        }

        Ok(Self {
            path: path.to_path_buf(),
            ifd_index,
            width: w,
            height: h,
            chunk_w,
            chunk_h,
            chunks_x,
            chunks_y,
            transform,
            crs,
            color,
            nodata_u8,
            nodata_f32,
            f32_scale,
            cache: Mutex::new(ChunkLru::new(cache_bytes)),
            inflight: Mutex::new(HashMap::new()),
            decoders: Mutex::new(vec![dec]),
            error: Mutex::new(None),
        })
    }

    /// Selected IFD index (`0` = full resolution, `> 0` = internal COG overview).
    pub fn ifd_index(&self) -> usize {
        self.ifd_index
    }

    fn record_error(&self, msg: String) {
        let mut guard = self.error.lock().unwrap();
        if guard.is_none() {
            *guard = Some(msg);
        }
    }

    fn get_chunk(&self, chunk_idx: u32) -> Option<Arc<CachedChunk>> {
        loop {
            if let Some(hit) = self.cache.lock().unwrap().get(chunk_idx) {
                return Some(hit);
            }
            // Single-flight deduplication: if another thread is already decoding this chunk,
            // wait for it to finish instead of decoding the same chunk twice.
            let wait_pair = {
                let mut inflight = self.inflight.lock().unwrap();
                if let Some(existing) = inflight.get(&chunk_idx) {
                    Some(Arc::clone(existing))
                } else {
                    let pair = Arc::new((Mutex::new(false), Condvar::new()));
                    inflight.insert(chunk_idx, pair);
                    None
                }
            };
            if let Some(pair) = wait_pair {
                let (lock, cvar) = &*pair;
                let mut done = lock.lock().unwrap();
                while !*done {
                    done = cvar.wait(done).unwrap();
                }
                if self.error.lock().unwrap().is_some() {
                    return None;
                }
                continue;
            }

            let res = self.decode_chunk_uncached(chunk_idx);
            let out = match res {
                Ok(chunk) => {
                    self.cache.lock().unwrap().insert(chunk_idx, Arc::clone(&chunk));
                    Some(chunk)
                }
                Err(e) => {
                    self.record_error(format!("{}: chunk {chunk_idx}: {e:#}", self.path.display()));
                    None
                }
            };
            let pair = self.inflight.lock().unwrap().remove(&chunk_idx);
            if let Some(pair) = pair {
                let (lock, cvar) = &*pair;
                *lock.lock().unwrap() = true;
                cvar.notify_all();
            }
            return out;
        }
    }

    fn decode_chunk_uncached(&self, chunk_idx: u32) -> Result<Arc<CachedChunk>> {
        let mut dec = match self.decoders.lock().unwrap().pop() {
            Some(d) => d,
            None => {
                let f = File::open(&self.path).with_context(|| format!("opening {}", self.path.display()))?;
                let mut d = Decoder::new(BufReader::new(f))?.with_limits(Limits::unlimited());
                if self.ifd_index > 0 {
                    d.seek_to_image(self.ifd_index)?;
                }
                d
            }
        };
        let (dw, dh) = dec.chunk_data_dimensions(chunk_idx);
        let decoded = dec.read_chunk(chunk_idx);
        self.decoders.lock().unwrap().push(dec);
        let decoded = decoded.with_context(|| format!("decoding chunk {chunk_idx}"))?;
        let n = (dw as usize) * (dh as usize);
        let rgba = decoding_result_to_rgba(self.color, decoded, n, self.nodata_u8, self.nodata_f32, self.f32_scale)?;
        Ok(Arc::new(CachedChunk {
            width: dw as usize,
            data: Arc::from(rgba),
        }))
    }

    fn pixel(&self, c: isize, r: isize, wrap_x: bool) -> Option<[u8; 4]> {
        if r < 0 || r >= self.height as isize {
            return None;
        }
        let col = if wrap_x {
            c.rem_euclid(self.width as isize) as usize
        } else if c < 0 || c >= self.width as isize {
            return None;
        } else {
            c as usize
        };
        let row = r as usize;
        let cx = col / self.chunk_w;
        let cy = row / self.chunk_h;
        let chunk_idx = (cy * self.chunks_x + cx) as u32;
        let chunk = self.get_chunk(chunk_idx)?;
        let lx = col - cx * self.chunk_w;
        let ly = row - cy * self.chunk_h;
        let idx = (ly * chunk.width + lx) * 4;
        if idx + 4 > chunk.data.len() {
            return None;
        }
        Some([chunk.data[idx], chunk.data[idx + 1], chunk.data[idx + 2], chunk.data[idx + 3]])
    }

    fn sample_pixel(&self, col: f64, row: f64, wrap_x: bool, mode: Resampling) -> Option<[u8; 4]> {
        match mode {
            Resampling::Nearest => self.pixel(col.round() as isize, row.round() as isize, wrap_x),
            Resampling::Bilinear => {
                let c0 = col.floor() as isize;
                let r0 = row.floor() as isize;
                let fx = col - c0 as f64;
                let fy = row - r0 as f64;
                let samples = [
                    (self.pixel(c0, r0, wrap_x), (1.0 - fx) * (1.0 - fy)),
                    (self.pixel(c0 + 1, r0, wrap_x), fx * (1.0 - fy)),
                    (self.pixel(c0, r0 + 1, wrap_x), (1.0 - fx) * fy),
                    (self.pixel(c0 + 1, r0 + 1, wrap_x), fx * fy),
                ];
                let (mut r_acc, mut g_acc, mut b_acc, mut a_acc, mut w_rgb, mut w_all) = (0.0, 0.0, 0.0, 0.0, 0.0, 0.0);
                for (px, w) in samples {
                    let Some(p) = px else { continue };
                    let a = p[3] as f64 / 255.0;
                    w_all += w;
                    a_acc += w * a;
                    let wa = w * a;
                    w_rgb += wa;
                    r_acc += wa * p[0] as f64;
                    g_acc += wa * p[1] as f64;
                    b_acc += wa * p[2] as f64;
                }
                if w_all == 0.0 {
                    return None;
                }
                if w_rgb == 0.0 {
                    return Some([0, 0, 0, 0]);
                }
                Some([
                    (r_acc / w_rgb).round().clamp(0.0, 255.0) as u8,
                    (g_acc / w_rgb).round().clamp(0.0, 255.0) as u8,
                    (b_acc / w_rgb).round().clamp(0.0, 255.0) as u8,
                    ((a_acc / w_all) * 255.0).round().clamp(0.0, 255.0) as u8,
                ])
            }
        }
    }
}

impl ImagerySource for TiledGeoTiff {
    fn bounds(&self) -> LonLatBounds {
        let raw = self.transform.bounds(self.width, self.height);
        match self.crs {
            GridCrs::Geographic => raw,
            GridCrs::WebMercator3857 => {
                let (west, south) = mercator_m_to_lon_lat(raw.west, raw.south);
                let (east, north) = mercator_m_to_lon_lat(raw.east, raw.north);
                LonLatBounds { west, south, east, north }
            }
        }
    }

    fn sample(&self, lon: f64, lat: f64, mode: Resampling) -> Option<[u8; 4]> {
        match self.crs {
            GridCrs::Geographic => {
                let b = self.transform.bounds(self.width, self.height);
                let wrap_x = b.is_global_lon();
                let lon = if wrap_x {
                    let mut l = lon;
                    while l < b.west {
                        l += 360.0;
                    }
                    while l >= b.east {
                        l -= 360.0;
                    }
                    l
                } else {
                    lon
                };
                let (col, row) = self.transform.lon_lat_to_pixel(lon, lat);
                self.sample_pixel(col, row, wrap_x, mode)
            }
            GridCrs::WebMercator3857 => {
                let (mx, my) = lon_lat_to_mercator_m(lon, lat);
                let raw = self.transform.bounds(self.width, self.height);
                let wrap_x = (raw.east - raw.west) >= (2.0 * WEB_MERCATOR_HALF_WORLD - 1e3);
                let (col, row) = self.transform.lon_lat_to_pixel(mx, my);
                self.sample_pixel(col, row, wrap_x, mode)
            }
        }
    }

    fn sample_mercator(&self, fx: f64, fy: f64, mode: Resampling) -> Option<[u8; 4]> {
        match self.crs {
            GridCrs::Geographic => {
                let (lon, lat) = WebMercator.to_lon_lat(0, fx, fy);
                self.sample(lon, lat, mode)
            }
            GridCrs::WebMercator3857 => {
                let mx = (fx * 2.0 - 1.0) * WEB_MERCATOR_HALF_WORLD;
                let my = (fy * 2.0 - 1.0) * WEB_MERCATOR_HALF_WORLD;
                let raw = self.transform.bounds(self.width, self.height);
                let wrap_x = (raw.east - raw.west) >= (2.0 * WEB_MERCATOR_HALF_WORLD - 1e3);
                let (col, row) = self.transform.lon_lat_to_pixel(mx, my);
                self.sample_pixel(col, row, wrap_x, mode)
            }
        }
    }

    fn render_tile_mercator(&self, z: u8, ix: u32, iy: u32, size: u32, mode: Resampling) -> Option<Vec<u8>> {
        let (cols, rows, wrap_x) = precompute_mercator_col_row(z, ix, iy, size, &self.transform, self.crs, self.width, self.height);
        let h_isize = self.height as isize;
        let w_isize = self.width as isize;
        let r_min = rows.iter().copied().fold(f64::INFINITY, f64::min).floor() as isize;
        let r_max = rows.iter().copied().fold(f64::NEG_INFINITY, f64::max).floor() as isize + 1;
        if r_max < 0 || r_min >= h_isize {
            return None;
        }
        let c_min = cols.iter().copied().fold(f64::INFINITY, f64::min).floor() as isize;
        let c_max = cols.iter().copied().fold(f64::NEG_INFINITY, f64::max).floor() as isize + 1;
        if !wrap_x && (c_max < 0 || c_min >= w_isize) {
            return None;
        }

        // Collect all distinct chunk indices touched by this tile once (zero per-pixel locking!).
        let cy0 = (r_min.max(0) as usize) / self.chunk_h;
        let cy1 = ((r_max.min(h_isize - 1) as usize) / self.chunk_h).min(self.chunks_y - 1);
        let mut local_chunks: HashMap<u32, Arc<CachedChunk>> = HashMap::new();
        if wrap_x {
            // For global wrap-around tiles, enumerate touched chunk x-indices from the column array.
            let mut cx_seen = vec![false; self.chunks_x];
            for &col in &cols {
                let c0 = col.floor() as isize;
                for cc in [c0, c0 + 1] {
                    let u = cc.rem_euclid(w_isize) as usize;
                    cx_seen[u / self.chunk_w] = true;
                }
            }
            for cy in cy0..=cy1 {
                for (cx, &used) in cx_seen.iter().enumerate() {
                    if used {
                        let idx = (cy * self.chunks_x + cx) as u32;
                        let chunk = self.get_chunk(idx)?;
                        local_chunks.insert(idx, chunk);
                    }
                }
            }
        } else {
            let cx0 = (c_min.max(0) as usize) / self.chunk_w;
            let cx1 = ((c_max.min(w_isize - 1) as usize) / self.chunk_w).min(self.chunks_x - 1);
            for cy in cy0..=cy1 {
                for cx in cx0..=cx1 {
                    let idx = (cy * self.chunks_x + cx) as u32;
                    let chunk = self.get_chunk(idx)?;
                    local_chunks.insert(idx, chunk);
                }
            }
        }

        let pixel_local = |c: isize, r: isize| -> Option<[u8; 4]> {
            if r < 0 || r >= h_isize {
                return None;
            }
            let col = if wrap_x {
                c.rem_euclid(w_isize) as usize
            } else if c < 0 || c >= w_isize {
                return None;
            } else {
                c as usize
            };
            let row = r as usize;
            let cx = col / self.chunk_w;
            let cy = row / self.chunk_h;
            let chunk_idx = (cy * self.chunks_x + cx) as u32;
            let chunk = local_chunks.get(&chunk_idx)?;
            let lx = col - cx * self.chunk_w;
            let ly = row - cy * self.chunk_h;
            let idx = (ly * chunk.width + lx) * 4;
            if idx + 4 > chunk.data.len() {
                return None;
            }
            Some([chunk.data[idx], chunk.data[idx + 1], chunk.data[idx + 2], chunk.data[idx + 3]])
        };

        let sz = size as usize;
        let mut rgba = vec![0u8; sz * sz * 4];
        let mut any = false;
        match mode {
            Resampling::Nearest => {
                for r in 0..sz {
                    let rr = rows[r].round() as isize;
                    let row_off = r * sz * 4;
                    for c in 0..sz {
                        if let Some(p) = pixel_local(cols[c].round() as isize, rr) {
                            if p[3] > 0 {
                                any = true;
                            }
                            let off = row_off + c * 4;
                            rgba[off..off + 4].copy_from_slice(&p);
                        }
                    }
                }
            }
            Resampling::Bilinear => {
                for r in 0..sz {
                    let sr = rows[r];
                    let r0 = sr.floor() as isize;
                    let fy = sr - r0 as f64;
                    let row_off = r * sz * 4;
                    for c in 0..sz {
                        let sc = cols[c];
                        let c0 = sc.floor() as isize;
                        let fx = sc - c0 as f64;
                        let samples = [
                            (pixel_local(c0, r0), (1.0 - fx) * (1.0 - fy)),
                            (pixel_local(c0 + 1, r0), fx * (1.0 - fy)),
                            (pixel_local(c0, r0 + 1), (1.0 - fx) * fy),
                            (pixel_local(c0 + 1, r0 + 1), fx * fy),
                        ];
                        let (mut r_acc, mut g_acc, mut b_acc, mut a_acc, mut w_rgb, mut w_all) = (0.0, 0.0, 0.0, 0.0, 0.0, 0.0);
                        for (px, w) in samples {
                            let Some(p) = px else { continue };
                            let a = p[3] as f64 / 255.0;
                            w_all += w;
                            a_acc += w * a;
                            let wa = w * a;
                            w_rgb += wa;
                            r_acc += wa * p[0] as f64;
                            g_acc += wa * p[1] as f64;
                            b_acc += wa * p[2] as f64;
                        }
                        if w_all == 0.0 {
                            continue;
                        }
                        let off = row_off + c * 4;
                        if w_rgb == 0.0 {
                            rgba[off..off + 4].copy_from_slice(&[0, 0, 0, 0]);
                        } else {
                            let a_out = ((a_acc / w_all) * 255.0).round().clamp(0.0, 255.0) as u8;
                            if a_out > 0 {
                                any = true;
                            }
                            rgba[off] = (r_acc / w_rgb).round().clamp(0.0, 255.0) as u8;
                            rgba[off + 1] = (g_acc / w_rgb).round().clamp(0.0, 255.0) as u8;
                            rgba[off + 2] = (b_acc / w_rgb).round().clamp(0.0, 255.0) as u8;
                            rgba[off + 3] = a_out;
                        }
                    }
                }
            }
        }
        if any { Some(rgba) } else { None }
    }

    fn check_error(&self) -> Result<()> {
        if let Some(msg) = self.error.lock().unwrap().as_ref() {
            bail!("{msg}");
        }
        Ok(())
    }
}

/// Read a single-band geographic or projected Equirectangular GeoTIFF as an f32 DEM elevation grid (meters).
pub fn read_dem_geotiff(path: &Path) -> Result<DemGrid> {
    read_dem_geotiff_on(path, body::default_body())
}

/// Read a single-band geographic or projected Equirectangular GeoTIFF as an f32 DEM elevation grid
/// (meters), using `fallback_body` if projected GeoKeys do not embed an ellipsoid.
pub fn read_dem_geotiff_on(path: &Path, fallback_body: &dyn ReferenceBody) -> Result<DemGrid> {
    let f = File::open(path).with_context(|| format!("opening {}", path.display()))?;
    let mut dec = Decoder::new(BufReader::new(f))?.with_limits(Limits::unlimited());
    let (w, h) = dec.dimensions()?;
    let (transform, crs) = read_geotransform(&mut dec, w as usize, h as usize, fallback_body)?;
    let nodata = read_nodata(&mut dec);
    let img = dec.read_image()?;
    let n = (w as usize) * (h as usize);
    let data: Vec<f32> = match img {
        DecodingResult::F32(v) => v,
        DecodingResult::F64(v) => v.into_iter().map(|x| x as f32).collect(),
        DecodingResult::I16(v) => v.into_iter().map(|x| x as f32).collect(),
        DecodingResult::U16(v) => v.into_iter().map(|x| x as f32).collect(),
        DecodingResult::I32(v) => v.into_iter().map(|x| x as f32).collect(),
        DecodingResult::U32(v) => v.into_iter().map(|x| x as f32).collect(),
        DecodingResult::I8(v) => v.into_iter().map(|x| x as f32).collect(),
        DecodingResult::U8(v) => v.into_iter().map(|x| x as f32).collect(),
        other => bail!("unsupported DEM GeoTIFF sample format: {other:?}"),
    };
    if data.len() != n {
        bail!("DEM GeoTIFF must be single-band: got {} values for {w}x{h}", data.len());
    }
    Ok(DemGrid::new_with_crs(w as usize, h as usize, transform, crs, data, nodata))
}
