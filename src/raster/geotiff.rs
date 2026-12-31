//! Pure-Rust GeoTIFF reader for geographic and projected Equirectangular Imagery and DEM rasters
//! on any [`ReferenceBody`](crate::core::body::ReferenceBody).

use std::collections::{BTreeMap, HashMap};
use std::fs::File;
use std::io::BufReader;
use std::path::Path;
use std::sync::{Arc, Condvar, Mutex};

use anyhow::{Context, Result, bail};
use rayon::prelude::*;
use tiff::ColorType;
use tiff::decoder::{Decoder, DecodingResult};
use tiff::tags::Tag;

use crate::core::body::{self, CustomBody, ReferenceBody};
use crate::core::projection::{MAX_LAT, TileProjection, WebMercator};
use crate::raster::bands::{Bands, Tiff, TiffFile, limits, read_mask};
use crate::raster::crs::{Keys, Projection};
use crate::raster::grid::{
    DemGrid, GeoTransform, GridCrs, ImagerySource, LonLatBounds, Resampling, RgbaGrid, WEB_MERCATOR_HALF_WORLD, WORLD, lon_lat_to_mercator_m, mercator_lon_lats,
    mercator_m_to_lon_lat, mercator_tile_bounds, precompute_mercator_col_row,
};

/// Read raw affine transform in the file's native CRS units (degrees or metres).
fn read_raw_geotransform<R: std::io::Read + std::io::Seek>(dec: &mut Decoder<R>) -> Result<GeoTransform> {
    if let Ok(scale) = dec.get_tag_f64_vec(Tag::ModelPixelScaleTag)
        && let Ok(tie) = dec.get_tag_f64_vec(Tag::ModelTiepointTag)
        && scale.len() >= 2
        && tie.len() >= 6
        && scale[0] != 0.0
        && scale[1] != 0.0
    {
        let (i, j, x, y) = (tie[0], tie[1], tie[3], tie[4]);
        let pixel_lon = scale[0];
        let pixel_lat = -scale[1];
        let origin_lon = x - i * pixel_lon;
        let origin_lat = y - j * pixel_lat;
        return Ok(GeoTransform { origin_lon, origin_lat, pixel_lon, pixel_lat });
    }
    if let Ok(m) = dec.get_tag_f64_vec(Tag::ModelTransformationTag) {
        if m.len() >= 16 && (m[1] != 0.0 || m[4] != 0.0) {
            bail!("rotated or sheared GeoTIFFs are not supported: warp it to a north-up raster first (gdalwarp)");
        }
        if m.len() >= 16 && m[0] != 0.0 && m[5] != 0.0 {
            return Ok(GeoTransform { origin_lon: m[3], origin_lat: m[7], pixel_lon: m[0], pixel_lat: m[5] });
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
///
/// Also normalizes `[180..360]` eastern-hemisphere tiles (common in PDS planetary mosaics) into
/// `[-180..0]`.
fn read_geotransform<R: std::io::Read + std::io::Seek>(dec: &mut Decoder<R>, width: usize, height: usize, fallback_body: &dyn ReferenceBody) -> Result<(GeoTransform, GridCrs)> {
    let mut tf = read_raw_geotransform(dec)?;
    let mut crs = GridCrs::Geographic;

    if let Ok(keys) = dec.get_tag_u16_vec(Tag::GeoKeyDirectoryTag) {
        let doubles = dec.get_tag_f64_vec(Tag::GeoDoubleParamsTag).unwrap_or_default();
        let mut model_type: Option<u16> = None;
        let mut projected_cs: Option<u16> = None;
        let mut coord_trans: Option<u16> = None;
        let mut pixel_is_point = false;
        let mut semi_major: Option<f64> = None;
        let mut semi_minor: Option<f64> = None;
        let mut inv_flattening: Option<f64> = None;
        let mut std_parallel_1_deg: f64 = 0.0;
        let mut center_lon_deg: f64 = 0.0;
        let mut false_easting: f64 = 0.0;
        let mut false_northing: f64 = 0.0;
        let mut unit: Option<u16> = None;
        let mut shifted = false;
        let mut params = Keys::default();

        if keys.len() >= 4 {
            let nkeys = keys[3] as usize;
            let get_double = |loc: u16, offset: u16| -> Option<f64> { if loc == 34736 { doubles.get(offset as usize).copied() } else { None } };
            for k in 0..nkeys {
                let base = 4 + k * 4;
                if base + 3 >= keys.len() {
                    break;
                }
                let (key_id, loc, count, val) = (keys[base], keys[base + 1], keys[base + 2], keys[base + 3]);
                match key_id {
                    1024 if loc == 0 => model_type = Some(val),    // GTModelTypeGeoKey
                    1025 if loc == 0 => pixel_is_point = val == 2, // GTRasterTypeGeoKey
                    3072 if loc == 0 => projected_cs = Some(val),  // ProjectedCSTypeGeoKey
                    3075 if loc == 0 => coord_trans = Some(val),   // ProjCoordTransGeoKey
                    2057 => {
                        if let Some(v) = get_double(loc, val) {
                            semi_major = Some(v);
                        }
                    } // GeogSemiMajorAxisGeoKey
                    2058 => {
                        if let Some(v) = get_double(loc, val) {
                            semi_minor = Some(v);
                        }
                    } // GeogSemiMinorAxisGeoKey
                    2059 => {
                        if let Some(v) = get_double(loc, val) {
                            inv_flattening = Some(v);
                        }
                    } // GeogInvFlatteningGeoKey
                    2048 if loc == 0 => params.geographic = Some(val), // GeographicTypeGeoKey
                    2054 if loc == 0 => params.angular_unit = Some(val), // GeogAngularUnitsGeoKey
                    2062 if loc == 34736 => shifted = (0..count).any(|i| get_double(loc, val + i).is_some_and(|v| v != 0.0)), // GeogTOWGS84GeoKey
                    3074 if loc == 0 => params.projection = Some(val), // ProjectionGeoKey
                    3076 if loc == 0 => unit = Some(val),          // ProjLinearUnitsGeoKey
                    3081 => {
                        if let Some(v) = get_double(loc, val) {
                            params.origin_lat = v;
                        }
                    } // ProjNatOriginLatGeoKey
                    3092 => params.scale = get_double(loc, val),   // ProjScaleAtNatOriginGeoKey
                    3095 => params.pole_lon = get_double(loc, val), // ProjStraightVertPoleLongGeoKey
                    3078 => {
                        if let Some(v) = get_double(loc, val) {
                            std_parallel_1_deg = v;
                        }
                    } // ProjStdParallel1GeoKey
                    3080 | 3088 => {
                        if let Some(v) = get_double(loc, val) {
                            center_lon_deg = v;
                        }
                    } // ProjNatOriginLong / ProjCenterLong
                    3082 => {
                        if let Some(v) = get_double(loc, val) {
                            false_easting = v;
                        }
                    } // ProjFalseEastingGeoKey
                    3083 => {
                        if let Some(v) = get_double(loc, val) {
                            false_northing = v;
                        }
                    } // ProjFalseNorthingGeoKey
                    _ => {}
                }
            }
        }

        // RasterPixelIsPoint: the tie point is the centre of its pixel, not its corner.
        if pixel_is_point {
            tf.origin_lon -= tf.pixel_lon * 0.5;
            tf.origin_lat -= tf.pixel_lat * 0.5;
        }

        // GTModelTypeGeoKey == 1 (ModelTypeProjected)
        if model_type == Some(1) {
            if matches!(projected_cs, Some(3857 | 3785)) || coord_trans == Some(7) {
                crs = GridCrs::WebMercator3857;
            } else {
                match coord_trans {
                    // 17 = CT_Equirectangular (Equidistant Cylindrical)
                    Some(17) => {
                        let embedded = semi_major.map(|a| embedded_body(a, semi_minor, inv_flattening));
                        let ref_body: &dyn ReferenceBody = match embedded.as_ref() {
                            Some(b) => b,
                            None => fallback_body,
                        };
                        let r = ref_body.semi_major_axis();
                        let cos_phi1 = std_parallel_1_deg.to_radians().cos();
                        if r <= 0.0 || cos_phi1.abs() < 1e-12 {
                            bail!("invalid Equirectangular projection parameters (R={r}, phi1={std_parallel_1_deg})");
                        }
                        let (origin_lon, origin_lat) =
                            ref_body.equirectangular_to_lon_lat(tf.origin_lon, tf.origin_lat, std_parallel_1_deg, center_lon_deg, false_easting, false_northing);
                        let (lon1, lat1) = ref_body.equirectangular_to_lon_lat(
                            tf.origin_lon + tf.pixel_lon,
                            tf.origin_lat + tf.pixel_lat,
                            std_parallel_1_deg,
                            center_lon_deg,
                            false_easting,
                            false_northing,
                        );
                        tf = GeoTransform { origin_lon, origin_lat, pixel_lon: lon1 - origin_lon, pixel_lat: lat1 - origin_lat };
                    }
                    _ => {
                        const USER_DEFINED: u16 = 32767;
                        let help = "supported: geographic, EPSG:3857, Equirectangular, and Transverse Mercator (UTM...) or Polar Stereographic near WGS84; warp it to EPSG:3857 or EPSG:4326 first (gdalwarp)";
                        let code = projected_cs.filter(|&c| c != USER_DEFINED);
                        let projection = match code.and_then(Projection::from_epsg) {
                            Some(p) => p,
                            None => {
                                params.semi_major = semi_major;
                                params.inverse_flattening = inv_flattening.or(match (semi_major, semi_minor) {
                                    (Some(a), Some(b)) if a > b => Some(a / (a - b)),
                                    _ => None,
                                });
                                params.method = coord_trans;
                                (params.origin_lon, params.easting, params.northing) = (center_lon_deg, false_easting, false_northing);
                                let metres = match unit {
                                    None | Some(9001) => 1.0,
                                    Some(9002) => 0.3048,
                                    Some(9003) => 1200.0 / 3937.0,
                                    Some(u) => bail!("unsupported linear unit {u} of a projected GeoTIFF ({help})"),
                                };
                                params.easting *= metres;
                                params.northing *= metres;
                                tf = GeoTransform {
                                    origin_lon: tf.origin_lon * metres,
                                    origin_lat: tf.origin_lat * metres,
                                    pixel_lon: tf.pixel_lon * metres,
                                    pixel_lat: tf.pixel_lat * metres,
                                };
                                let name = code.map_or("without an EPSG code".to_string(), |c| format!("EPSG:{c}"));
                                if coord_trans.is_none() && params.projection.is_none() {
                                    bail!("unsupported projected GeoTIFF CRS {name} ({help})");
                                }
                                if shifted {
                                    bail!("unsupported projected GeoTIFF CRS {name}: its datum is shifted from WGS84 ({help})");
                                }
                                Projection::from_keys(&params).map_err(|e| anyhow::anyhow!("unsupported projected GeoTIFF CRS {name}: {e} ({help})"))?
                            }
                        };
                        crs = GridCrs::Projected(projection);
                    }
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

    check_place(&tf, crs, width, height)?;
    Ok((tf, crs))
}

/// That a raster has pixels, and lies where one can: the numbers of its pixels are then whole ones
/// that a float holds, and none of what is worked out from them is beyond all bounds.
fn check_place(tf: &GeoTransform, crs: GridCrs, width: usize, height: usize) -> Result<()> {
    if width == 0 || height == 0 {
        bail!("GeoTIFF of {width} x {height} pixels");
    }
    // Some turns of the world, in degrees or metres.
    let most = if crs == GridCrs::Geographic { 3600.0 } else { 1e9 };
    let b = tf.bounds(width, height);
    let near = [b.west, b.south, b.east, b.north].iter().all(|v| v.abs() <= most);
    let steps = [tf.pixel_lon, tf.pixel_lat].iter().all(|v| v.abs() >= most * 1e-15);
    if !near || !steps {
        bail!("GeoTIFF of {width} x {height} pixels in an impossible place: from {}, {} in steps of {}, {}", tf.origin_lon, tf.origin_lat, tf.pixel_lon, tf.pixel_lat);
    }
    Ok(())
}

fn read_nodata<R: std::io::Read + std::io::Seek>(dec: &mut Decoder<R>) -> Option<f32> {
    dec.get_tag_ascii_string(Tag::GdalNodata).ok().and_then(|s| s.trim().trim_end_matches('\0').parse::<f32>().ok())
}

/// Read an imagery raster file using the default reference body as fallback when GeoKeys omit one.
pub fn read_imagery_file(path: &Path) -> Result<RgbaGrid> {
    read_imagery_file_on(path, body::default_body())
}

/// The ellipsoid a GeoTIFF names in its GeoKeys (`GeogSemiMajorAxisGeoKey`, 2057, with 2058 or 2059,
/// or a sphere), if any: which body it maps, when the file says. None for other files and when it
/// cannot be read.
pub fn geotiff_ellipsoid(path: &Path) -> Option<CustomBody> {
    let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
    if !matches!(ext.as_str(), "tif" | "tiff") {
        return None;
    }
    let mut dec = Decoder::new(std::io::BufReader::new(std::fs::File::open(path).ok()?)).ok()?;
    let keys = dec.get_tag_u16_vec(Tag::GeoKeyDirectoryTag).ok()?;
    let doubles = dec.get_tag_f64_vec(Tag::GeoDoubleParamsTag).unwrap_or_default();
    let n = *keys.get(3)? as usize;
    let value = |key: u16| (0..n).filter_map(|k| keys.get(4 + k * 4..8 + k * 4)).find(|e| e[0] == key && e[1] == 34736).and_then(|e| doubles.get(e[3] as usize).copied());
    value(2057).map(|a| embedded_body(a, value(2058), value(2059)))
}

/// The body of an ellipsoid's GeoKeys: a sphere if they give the semi-major axis only.
fn embedded_body(a: f64, semi_minor: Option<f64>, inv_flattening: Option<f64>) -> CustomBody {
    match (semi_minor, inv_flattening) {
        (Some(b), _) => CustomBody { name: "geotiff".into(), semi_major: a, semi_minor: b },
        (None, Some(f)) => CustomBody::from_inv_flattening("geotiff", a, f),
        (None, None) => CustomBody::sphere("geotiff", a),
    }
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
    let transform = GeoTransform { origin_lon: -180.0, origin_lat: 90.0, pixel_lon: 360.0 / w as f64, pixel_lat: -180.0 / h as f64 };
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

/// A pixel of no raster.
const OUTSIDE: (f64, f64) = (-1e9, -1e9);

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
        Self { deg_per_px: 360.0 / total_px, m_per_px: (2.0 * WEB_MERCATOR_HALF_WORLD) / total_px }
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
        // Metres on the ground, of which a pixel of Web Mercator has fewest far from the equator.
        GridCrs::Projected(p) => {
            let b = p.bounds(&base_tf, base_w, base_h);
            t.m_per_px * b.south.abs().max(b.north.abs()).min(MAX_LAT).to_radians().cos()
        }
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
        if let Ok(subfile) = dec.get_tag_u32(Tag::NewSubfileType)
            && (subfile & 4) != 0
        {
            continue;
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
fn decoding_result_to_rgba(color: ColorType, img: DecodingResult, n: usize, nodata_u8: Option<u8>, nodata_f32: Option<f32>, f32_scale_override: Option<f32>) -> Result<Vec<u8>> {
    let mut rgba = Vec::with_capacity(n * 4);
    let is_f32_nodata = |x: f32| -> bool { !x.is_finite() || nodata_f32.is_some_and(|nd| (x - nd).abs() <= nd.abs().max(1.0) * 1e-5) };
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
    // As for 8 bits, a pixel is missing when all its bands are the nodata value.
    let u16_alpha = |c: &[u16]| if nodata_f32.is_some_and(|nd| c.iter().all(|&v| v as f32 == nd)) { 0 } else { 255 };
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
                rgba.extend_from_slice(&[to_u8(c[0]), to_u8(c[1]), to_u8(c[2]), u16_alpha(c)]);
            }
        }
        (ColorType::Gray(16), DecodingResult::U16(v)) => {
            for g in v {
                let b = to_u8(g);
                rgba.extend_from_slice(&[b, b, b, u16_alpha(&[g])]);
            }
        }
        (_, DecodingResult::F32(v)) if v.len() == n * 3 => {
            let scale = f32_scale(&v);
            for c in v.chunks_exact(3) {
                if is_f32_nodata(c[0]) || is_f32_nodata(c[1]) || is_f32_nodata(c[2]) {
                    rgba.extend_from_slice(&[0, 0, 0, 0]);
                } else {
                    rgba.extend_from_slice(&[f32_to_u8(c[0], scale), f32_to_u8(c[1], scale), f32_to_u8(c[2], scale), 255]);
                }
            }
        }
        (_, DecodingResult::F32(v)) if v.len() == n * 4 => {
            let scale = f32_scale(&v);
            for c in v.chunks_exact(4) {
                if is_f32_nodata(c[0]) || is_f32_nodata(c[1]) || is_f32_nodata(c[2]) || is_f32_nodata(c[3]) {
                    rgba.extend_from_slice(&[0, 0, 0, 0]);
                } else {
                    rgba.extend_from_slice(&[f32_to_u8(c[0], scale), f32_to_u8(c[1], scale), f32_to_u8(c[2], scale), f32_to_u8(c[3], scale)]);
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
pub fn read_imagery_file_for_zoom_on(path: &Path, fallback_body: &dyn ReferenceBody, target: Option<OverviewTarget>) -> Result<RgbaGrid> {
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
pub fn read_imagery_geotiff_for_zoom_on(path: &Path, fallback_body: &dyn ReferenceBody, target: Option<OverviewTarget>) -> Result<RgbaGrid> {
    let tiff = Tiff::open(path)?;
    let mut dec = tiff.decoder(0)?;
    let (base_w, base_h) = dec.dimensions()?;
    let (base_tf, crs) = read_geotransform(&mut dec, base_w as usize, base_h as usize, fallback_body)?;
    let nodata_f32 = read_nodata(&mut dec);
    let nodata_u8 = nodata_f32.and_then(|v| if v.is_finite() && (0.0..=255.0).contains(&v) && v.fract() == 0.0 { Some(v as u8) } else { None });
    let (ifd, w, h, transform) = select_overview_ifd(&mut dec, base_w as usize, base_h as usize, base_tf, crs, target)?;
    if !tiff.bands(ifd, &mut dec)?.is_plain() || tiff.mask_of(ifd, w, h)?.is_some() {
        drop(dec);
        let src = TiledGeoTiff::open_with(path, fallback_body, SharedChunkCache::new(0), 0, target, true)?;
        return Ok(RgbaGrid::new_with_crs(w, h, transform, crs, src.read_all()?));
    }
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
    entries: HashMap<u64, (u64, Arc<CachedChunk>)>,
    order: BTreeMap<u64, u64>,
    tick: u64,
    bytes: usize,
    max_bytes: usize,
}

impl ChunkLru {
    fn new(max_bytes: usize) -> Self {
        Self { entries: HashMap::new(), order: BTreeMap::new(), tick: 0, bytes: 0, max_bytes: max_bytes.max(1 << 20) }
    }

    fn get(&mut self, key: u64) -> Option<Arc<CachedChunk>> {
        let (old_tick, chunk) = self.entries.get_mut(&key)?;
        self.order.remove(old_tick);
        self.tick += 1;
        *old_tick = self.tick;
        self.order.insert(self.tick, key);
        Some(Arc::clone(chunk))
    }

    fn insert(&mut self, key: u64, chunk: Arc<CachedChunk>) {
        if let Some((old_tick, old)) = self.entries.remove(&key) {
            self.order.remove(&old_tick);
            self.bytes = self.bytes.saturating_sub(old.data.len());
        }
        let sz = chunk.data.len();
        while self.bytes + sz > self.max_bytes && !self.order.is_empty() {
            if let Some((&oldest_tick, &oldest_key)) = self.order.iter().next() {
                self.order.remove(&oldest_tick);
                if let Some((_, evicted)) = self.entries.remove(&oldest_key) {
                    self.bytes = self.bytes.saturating_sub(evicted.data.len());
                }
            }
        }
        self.tick += 1;
        self.bytes += sz;
        self.order.insert(self.tick, key);
        self.entries.insert(key, (self.tick, chunk));
    }
}

/// Shared LRU chunk cache across all panels of a multi-file GeoTIFF mosaic, so active panels
/// can use the full RAM budget instead of splitting it rigidly `budget / num_files`.
#[derive(Clone)]
pub struct SharedChunkCache {
    inner: Arc<Mutex<ChunkLru>>,
}

impl SharedChunkCache {
    pub fn new(max_bytes: usize) -> Self {
        Self { inner: Arc::new(Mutex::new(ChunkLru::new(max_bytes))) }
    }
}

/// On-demand, bounded-memory GeoTIFF imagery source reading tiles/strips through an LRU cache,
/// with single-flight chunk deduplication, per-tile lock-free chunk fetching, file-wide Float32
/// scaling, and optional local COG overview IFD selection.
pub struct TiledGeoTiff {
    tiff: Tiff,
    bands: Bands,
    /// The image in the file that says which pixels are to be drawn.
    mask: Option<usize>,
    ifd_index: usize,
    pub width: usize,
    pub height: usize,
    chunk_w: usize,
    chunk_h: usize,
    chunks_x: usize,
    chunks_y: usize,
    pub transform: GeoTransform,
    pub crs: GridCrs,
    bounds: LonLatBounds,
    color: ColorType,
    nodata_u8: Option<u8>,
    nodata_f32: Option<f32>,
    f32_scale: Option<f32>,
    source_id: u64,
    cache: Arc<Mutex<ChunkLru>>,
    inflight: Mutex<HashMap<u32, Arc<(Mutex<bool>, Condvar)>>>,
    decoders: Mutex<Vec<Decoder<TiffFile>>>,
    mask_decoders: Mutex<Vec<Decoder<TiffFile>>>,
    error: Mutex<Option<String>>,
}

impl TiledGeoTiff {
    /// Open a GeoTIFF for on-demand chunk decoding with an LRU cache capped at `cache_bytes`.
    pub fn open_on(path: &Path, fallback_body: &dyn ReferenceBody, cache_bytes: usize) -> Result<Self> {
        Self::open_for_zoom_on(path, fallback_body, cache_bytes, None)
    }

    /// Open a GeoTIFF for on-demand chunk decoding, optionally selecting a local COG overview IFD
    /// matching `target`.
    pub fn open_for_zoom_on(path: &Path, fallback_body: &dyn ReferenceBody, cache_bytes: usize, target: Option<OverviewTarget>) -> Result<Self> {
        Self::open_with(path, fallback_body, SharedChunkCache::new(cache_bytes), 0, target, false)
    }

    /// Open a GeoTIFF sharing a [`SharedChunkCache`] across multiple mosaic panels.
    pub fn open_for_zoom_shared_on(path: &Path, fallback_body: &dyn ReferenceBody, shared: &SharedChunkCache, source_id: u32, target: Option<OverviewTarget>) -> Result<Self> {
        Self::open_with(path, fallback_body, shared.clone(), u64::from(source_id) << 32, target, false)
    }

    /// `whole_scale` looks at every chunk of Float32 imagery for its largest value, not at a few.
    fn open_with(path: &Path, fallback_body: &dyn ReferenceBody, shared: SharedChunkCache, source_id: u64, target: Option<OverviewTarget>, whole_scale: bool) -> Result<Self> {
        let tiff = Tiff::open(path)?;
        let mut dec = tiff.decoder(0)?;
        let (base_w, base_h) = dec.dimensions()?;
        let (base_tf, crs) = read_geotransform(&mut dec, base_w as usize, base_h as usize, fallback_body)?;
        let nodata_f32 = read_nodata(&mut dec);
        let nodata_u8 = nodata_f32.and_then(|v| if v.is_finite() && (0.0..=255.0).contains(&v) && v.fract() == 0.0 { Some(v as u8) } else { None });
        let (ifd_index, w, h, transform) = select_overview_ifd(&mut dec, base_w as usize, base_h as usize, base_tf, crs, target)?;
        let bands = tiff.bands(ifd_index, &mut dec)?;
        let mask = tiff.mask_of(ifd_index, w, h)?;
        let color = dec.colortype()?;
        let (cw, ch) = dec.chunk_dimensions();
        let chunk_w = (cw as usize).max(1);
        let chunk_h = (ch as usize).max(1);
        let chunks_x = w.div_ceil(chunk_w);
        let chunks_y = h.div_ceil(chunk_h);
        if u32::try_from(chunks_x * chunks_y * bands.planes()).is_err() {
            bail!("GeoTIFF of {chunks_x} x {chunks_y} tiles");
        }

        // Determine a single consistent Float32 scale across the whole file so dark chunks of a
        // 0..255 Float32 image are never scaled differently from bright chunks.
        let is_float = color.bit_depth() == 32;
        let mut f32_scale = None;
        if is_float {
            let total_chunks = (chunks_x * chunks_y * bands.planes()) as u32;
            let sample_step = if whole_scale { 1 } else { (total_chunks / 8).max(1) };
            let mut max_v = 0.0f32;
            let mut any_valid = false;
            let is_f32_nodata = |x: f32| -> bool { !x.is_finite() || nodata_f32.is_some_and(|nd| (x - nd).abs() <= nd.abs().max(1.0) * 1e-5) };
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
            tiff,
            bands,
            mask,
            ifd_index,
            width: w,
            height: h,
            chunk_w,
            chunk_h,
            chunks_x,
            chunks_y,
            transform,
            crs,
            bounds: grid_bounds(&transform, crs, w, h),
            color,
            nodata_u8,
            nodata_f32,
            f32_scale,
            source_id,
            cache: shared.inner,
            inflight: Mutex::new(HashMap::new()),
            decoders: Mutex::new(vec![dec]),
            mask_decoders: Mutex::new(vec![]),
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

    #[inline]
    fn cache_key(&self, chunk_idx: u32) -> u64 {
        self.source_id | u64::from(chunk_idx)
    }

    fn get_chunk(&self, chunk_idx: u32) -> Option<Arc<CachedChunk>> {
        let key = self.cache_key(chunk_idx);
        loop {
            if let Some(hit) = self.cache.lock().unwrap().get(key) {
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
                    self.cache.lock().unwrap().insert(key, Arc::clone(&chunk));
                    Some(chunk)
                }
                Err(e) => {
                    self.record_error(format!("{}: chunk {chunk_idx}: {e:#}", self.tiff.path().display()));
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

    /// Fetches all requested `indices` with a single cache lock for all hits, then decodes only
    /// misses in a rotated order (`rot`) so adjacent tiles decode different strips concurrently
    /// instead of convoying on the same `inflight` condvar.
    fn get_chunks_batch(&self, indices: &[u32], rot: usize) -> Option<Vec<Arc<CachedChunk>>> {
        let n = indices.len();
        let mut out: Vec<Option<Arc<CachedChunk>>> = vec![None; n];
        let mut misses: Vec<usize> = Vec::new();
        {
            let mut cache = self.cache.lock().unwrap();
            for (pos, &idx) in indices.iter().enumerate() {
                if let Some(hit) = cache.get(self.cache_key(idx)) {
                    out[pos] = Some(hit);
                } else {
                    misses.push(pos);
                }
            }
        }
        if !misses.is_empty() {
            let m = misses.len();
            let start = rot % m;
            for k in 0..m {
                let pos = misses[(start + k) % m];
                let chunk = self.get_chunk(indices[pos])?;
                out[pos] = Some(chunk);
            }
        }
        Some(out.into_iter().map(|c| c.unwrap()).collect())
    }

    fn decode_chunk_uncached(&self, chunk_idx: u32) -> Result<Arc<CachedChunk>> {
        let idle = self.decoders.lock().unwrap().pop();
        let mut dec = idle.map_or_else(|| self.tiff.decoder(self.ifd_index), Ok)?;
        let (dw, dh) = dec.chunk_data_dimensions(chunk_idx);
        let n = (dw as usize) * (dh as usize);
        let decoded = self.bands.read_chunk(&mut dec, chunk_idx, (self.chunks_x * self.chunks_y) as u32, n);
        self.decoders.lock().unwrap().push(dec);
        let decoded = decoded.with_context(|| format!("decoding chunk {chunk_idx}"))?;
        let (color, decoded) = self.bands.to_colour(self.color, decoded, dw as usize, n, self.nodata_f32)?;
        let mut rgba = decoding_result_to_rgba(color, decoded, n, self.nodata_u8, self.nodata_f32, self.f32_scale)?;
        if let Some(mask) = self.mask {
            let idle = self.mask_decoders.lock().unwrap().pop();
            let mut dec = idle.map_or_else(|| self.tiff.decoder(mask), Ok)?;
            let (x, y) = (chunk_idx as usize % self.chunks_x * self.chunk_w, chunk_idx as usize / self.chunks_x * self.chunk_h);
            let drawn = read_mask(&mut dec, x, y, dw as usize, dh as usize);
            self.mask_decoders.lock().unwrap().push(dec);
            for (px, drawn) in rgba.chunks_exact_mut(4).zip(drawn.with_context(|| format!("decoding the mask of chunk {chunk_idx}"))?) {
                if !drawn {
                    px[3] = 0;
                }
            }
        }
        Ok(Arc::new(CachedChunk { width: dw as usize, data: Arc::from(rgba) }))
    }

    /// The whole image as RGBA8, its chunks decoded in parallel and not kept.
    fn read_all(&self) -> Result<Vec<u8>> {
        let most = limits(std::fs::metadata(self.tiff.path())?.len()).decoding_buffer_size;
        let size = (self.width * self.height).checked_mul(4).filter(|&n| n <= most);
        let mut out = vec![0u8; size.with_context(|| format!("an image of {} x {} pixels in a file too small for it", self.width, self.height))?];
        let row_bytes = self.width * 4;
        out.par_chunks_mut(row_bytes * self.chunk_h).enumerate().try_for_each(|(cy, rows)| {
            for cx in 0..self.chunks_x {
                let chunk = self.decode_chunk_uncached((cy * self.chunks_x + cx) as u32)?;
                let w = chunk.width * 4;
                for (row, line) in rows.chunks_exact_mut(row_bytes).zip(chunk.data.chunks_exact(w)) {
                    row[cx * self.chunk_w * 4..][..w].copy_from_slice(line);
                }
            }
            anyhow::Ok(())
        })?;
        Ok(out)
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

/// The box in degrees around a raster.
fn grid_bounds(tf: &GeoTransform, crs: GridCrs, width: usize, height: usize) -> LonLatBounds {
    let raw = tf.bounds(width, height);
    match crs {
        GridCrs::Geographic => raw,
        GridCrs::WebMercator3857 => {
            let (west, south) = mercator_m_to_lon_lat(raw.west, raw.south);
            let (east, north) = mercator_m_to_lon_lat(raw.east, raw.north);
            LonLatBounds { west, south, east, north }
        }
        GridCrs::Projected(p) => p.bounds(tf, width, height),
    }
}

impl ImagerySource for TiledGeoTiff {
    fn bounds(&self) -> LonLatBounds {
        self.bounds
    }

    fn sample(&self, lon: f64, lat: f64, mode: Resampling) -> Option<[u8; 4]> {
        match self.crs {
            GridCrs::Geographic => {
                let b = self.transform.bounds(self.width, self.height);
                let wrap_x = b.is_global_lon();
                let lon = b.turn_in(lon, 360.0, wrap_x);
                let (col, row) = self.transform.lon_lat_to_pixel(lon, lat);
                self.sample_pixel(col, row, wrap_x, mode)
            }
            GridCrs::WebMercator3857 => {
                let (mx, my) = lon_lat_to_mercator_m(lon, lat);
                let raw = self.transform.bounds(self.width, self.height);
                let wrap_x = (raw.east - raw.west) >= (2.0 * WEB_MERCATOR_HALF_WORLD - 1e3);
                let (col, row) = self.transform.lon_lat_to_pixel(raw.turn_in(mx, WORLD, false), my);
                self.sample_pixel(col, row, wrap_x, mode)
            }
            GridCrs::Projected(p) => {
                let (x, y) = p.forward(lon, lat)?;
                let (col, row) = self.transform.lon_lat_to_pixel(x, y);
                self.sample_pixel(col, row, false, mode)
            }
        }
    }

    fn sample_mercator(&self, fx: f64, fy: f64, mode: Resampling) -> Option<[u8; 4]> {
        match self.crs {
            GridCrs::Geographic | GridCrs::Projected(_) => {
                let (lon, lat) = WebMercator.to_lon_lat(0, fx, fy);
                self.sample(lon, lat, mode)
            }
            GridCrs::WebMercator3857 => {
                let mx = (fx * 2.0 - 1.0) * WEB_MERCATOR_HALF_WORLD;
                let my = (fy * 2.0 - 1.0) * WEB_MERCATOR_HALF_WORLD;
                let raw = self.transform.bounds(self.width, self.height);
                let wrap_x = (raw.east - raw.west) >= (2.0 * WEB_MERCATOR_HALF_WORLD - 1e3);
                let (col, row) = self.transform.lon_lat_to_pixel(raw.turn_in(mx, WORLD, false), my);
                self.sample_pixel(col, row, wrap_x, mode)
            }
        }
    }

    fn render_tile_mercator(&self, z: u8, ix: u32, iy: u32, size: u32, mode: Resampling) -> Option<Vec<u8>> {
        let Some((cols, rows, wrap_x)) = precompute_mercator_col_row(z, ix, iy, size, &self.transform, self.crs, self.width, self.height) else {
            let tile = mercator_tile_bounds(z, ix, iy);
            return if self.bounds.overlaps(&tile) { self.render_tile_lon_lats(&mercator_lon_lats(z, ix, iy, size), tile, size, mode) } else { None };
        };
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
        // Collect only the distinct chunk indices actually touched by `rows` and `cols`!
        // For single-row strip GeoTIFFs (e.g. BMNG 500m 21600x1 strips), enumerating `cy0..=cy1`
        // would decode 4-6x more unused strips between sampled rows and thrash the chunk cache.
        let mut cy_list: Vec<usize> = Vec::with_capacity(size as usize * 2);
        match mode {
            Resampling::Nearest => {
                for &sr in &rows {
                    let rr = sr.round() as isize;
                    if rr >= 0 && rr < h_isize {
                        cy_list.push((rr as usize) / self.chunk_h);
                    }
                }
            }
            Resampling::Bilinear => {
                for &sr in &rows {
                    let r0 = sr.floor() as isize;
                    if r0 >= 0 && r0 < h_isize {
                        cy_list.push((r0 as usize) / self.chunk_h);
                    }
                    let r1 = r0 + 1;
                    if r1 >= 0 && r1 < h_isize {
                        cy_list.push((r1 as usize) / self.chunk_h);
                    }
                }
            }
        }
        cy_list.sort_unstable();
        cy_list.dedup();
        if cy_list.is_empty() {
            return None;
        }

        let mut cx_list: Vec<usize> = Vec::with_capacity(self.chunks_x.min(16));
        if self.chunks_x == 1 {
            cx_list.push(0);
        } else if wrap_x {
            let mut cx_seen = vec![false; self.chunks_x];
            for &col in &cols {
                let c0 = col.floor() as isize;
                for cc in [c0, c0 + 1] {
                    let u = cc.rem_euclid(w_isize) as usize;
                    cx_seen[u / self.chunk_w] = true;
                }
            }
            for (cx, &used) in cx_seen.iter().enumerate() {
                if used {
                    cx_list.push(cx);
                }
            }
        } else {
            let cx0 = (c_min.max(0) as usize) / self.chunk_w;
            let cx1 = ((c_max.min(w_isize - 1) as usize) / self.chunk_w).min(self.chunks_x - 1);
            for cx in cx0..=cx1 {
                cx_list.push(cx);
            }
        }

        let mut needed: Vec<u32> = Vec::with_capacity(cy_list.len() * cx_list.len());
        for &cy in &cy_list {
            for &cx in &cx_list {
                needed.push((cy * self.chunks_x + cx) as u32);
            }
        }
        let fetched = self.get_chunks_batch(&needed, (ix as usize).wrapping_mul(31).wrapping_add(iy as usize * 7))?;

        let sz = size as usize;
        let mut rgba = vec![0u8; sz * sz * 4];
        let mut any = false;

        // Ultra-fast strip path (`chunks_x == 1`): index directly into a flat array by `cy - cy_min`
        // (zero HashMap lookups) and resolve each output row's strip slice once per row.
        if self.chunks_x == 1 {
            let cy_min = cy_list[0];
            let cy_max = *cy_list.last().unwrap();
            let mut strip_table: Vec<Option<Arc<CachedChunk>>> = vec![None; cy_max - cy_min + 1];
            for (&cy, chunk) in cy_list.iter().zip(fetched) {
                strip_table[cy - cy_min] = Some(chunk);
            }
            let get_row_slice = |r: isize| -> Option<&[u8]> {
                if r < 0 || r >= h_isize {
                    return None;
                }
                let ru = r as usize;
                let cy = ru / self.chunk_h;
                let chunk = strip_table.get(cy.checked_sub(cy_min)?)?.as_ref()?;
                let ly = ru - cy * self.chunk_h;
                let start = ly * chunk.width * 4;
                let end = start + chunk.width * 4;
                if end <= chunk.data.len() { Some(&chunk.data[start..end]) } else { None }
            };
            let px_from_row = |row_bytes: Option<&[u8]>, c: isize| -> Option<[u8; 4]> {
                let rb = row_bytes?;
                let col = if wrap_x {
                    c.rem_euclid(w_isize) as usize
                } else if c < 0 || c >= w_isize {
                    return None;
                } else {
                    c as usize
                };
                let idx = col * 4;
                if idx + 4 > rb.len() {
                    return None;
                }
                Some([rb[idx], rb[idx + 1], rb[idx + 2], rb[idx + 3]])
            };
            match mode {
                Resampling::Nearest => {
                    for r in 0..sz {
                        let rr = rows[r].round() as isize;
                        let rb = get_row_slice(rr);
                        if rb.is_none() {
                            continue;
                        }
                        let row_off = r * sz * 4;
                        for c in 0..sz {
                            if let Some(p) = px_from_row(rb, cols[c].round() as isize) {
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
                        let rb0 = get_row_slice(r0);
                        let rb1 = get_row_slice(r0 + 1);
                        if rb0.is_none() && rb1.is_none() {
                            continue;
                        }
                        let row_off = r * sz * 4;
                        for c in 0..sz {
                            let sc = cols[c];
                            let c0 = sc.floor() as isize;
                            let fx = sc - c0 as f64;
                            let p00 = px_from_row(rb0, c0);
                            let p10 = px_from_row(rb0, c0 + 1);
                            let p01 = px_from_row(rb1, c0);
                            let p11 = px_from_row(rb1, c0 + 1);
                            let w00 = (1.0 - fx) * (1.0 - fy);
                            let w10 = fx * (1.0 - fy);
                            let w01 = (1.0 - fx) * fy;
                            let w11 = fx * fy;
                            if let (Some(a), Some(b), Some(d), Some(e)) = (p00, p10, p01, p11)
                                && (a[3] & b[3] & d[3] & e[3]) == 255
                            {
                                any = true;
                                let off = row_off + c * 4;
                                rgba[off] = (w00 * a[0] as f64 + w10 * b[0] as f64 + w01 * d[0] as f64 + w11 * e[0] as f64).round().clamp(0.0, 255.0) as u8;
                                rgba[off + 1] = (w00 * a[1] as f64 + w10 * b[1] as f64 + w01 * d[1] as f64 + w11 * e[1] as f64).round().clamp(0.0, 255.0) as u8;
                                rgba[off + 2] = (w00 * a[2] as f64 + w10 * b[2] as f64 + w01 * d[2] as f64 + w11 * e[2] as f64).round().clamp(0.0, 255.0) as u8;
                                rgba[off + 3] = 255;
                                continue;
                            }
                            let samples = [(p00, w00), (p10, w10), (p01, w01), (p11, w11)];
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
            return if any { Some(rgba) } else { None };
        }

        let mut local_chunks: HashMap<u32, Arc<CachedChunk>> = HashMap::with_capacity(needed.len());
        for (idx, chunk) in needed.into_iter().zip(fetched) {
            local_chunks.insert(idx, chunk);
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

    fn render_tile_lon_lats(&self, lon_lats: &[(f64, f64)], tile_bounds: LonLatBounds, size: u32, mode: Resampling) -> Option<Vec<u8>> {
        if !self.bounds.overlaps(&tile_bounds) {
            return None;
        }
        let raw = self.transform.bounds(self.width, self.height);
        let wrap_x = match self.crs {
            GridCrs::Geographic => raw.is_global_lon(),
            GridCrs::WebMercator3857 => (raw.east - raw.west) >= (2.0 * WEB_MERCATOR_HALF_WORLD - 1e3),
            GridCrs::Projected(_) => false,
        };
        let w_isize = self.width as isize;
        let h_isize = self.height as isize;
        let n_px = (size as usize) * (size as usize);
        let mut coords: Vec<(f64, f64)> = Vec::with_capacity(n_px);
        let mut needed: Vec<u32> = Vec::with_capacity(size as usize * 4);
        let mut add_chunk = |c: isize, r: isize| {
            if r < 0 || r >= h_isize {
                return;
            }
            let col = if wrap_x {
                c.rem_euclid(w_isize) as usize
            } else if c < 0 || c >= w_isize {
                return;
            } else {
                c as usize
            };
            let cx = col / self.chunk_w;
            let cy = (r as usize) / self.chunk_h;
            needed.push((cy * self.chunks_x + cx) as u32);
        };
        for &(lon, lat) in lon_lats {
            let (col, row) = match self.crs {
                GridCrs::Geographic => {
                    let lon = raw.turn_in(lon, 360.0, wrap_x);
                    self.transform.lon_lat_to_pixel(lon, lat)
                }
                GridCrs::WebMercator3857 => {
                    let (mx, my) = lon_lat_to_mercator_m(lon, lat);
                    self.transform.lon_lat_to_pixel(raw.turn_in(mx, WORLD, false), my)
                }
                GridCrs::Projected(p) => match p.forward(lon, lat) {
                    Some((x, y)) => self.transform.lon_lat_to_pixel(x, y),
                    None => OUTSIDE,
                },
            };
            coords.push((col, row));
            match mode {
                Resampling::Nearest => add_chunk(col.round() as isize, row.round() as isize),
                Resampling::Bilinear => {
                    let c0 = col.floor() as isize;
                    let r0 = row.floor() as isize;
                    add_chunk(c0, r0);
                    add_chunk(c0 + 1, r0);
                    add_chunk(c0, r0 + 1);
                    add_chunk(c0 + 1, r0 + 1);
                }
            }
        }
        if needed.is_empty() {
            return None;
        }
        needed.sort_unstable();
        needed.dedup();
        let rot = (tile_bounds.west.to_bits() as usize).wrapping_mul(31) ^ (tile_bounds.south.to_bits() as usize);
        let fetched = self.get_chunks_batch(&needed, rot)?;

        // Flat O(1) chunk table for strip GeoTIFFs (`chunks_x == 1`) to eliminate 262k SipHash
        // lookups per 256x256 tile; HashMap fallback only for 2D tiled GeoTIFFs.
        let mut strip_min = 0usize;
        let mut strip_table: Vec<Option<Arc<CachedChunk>>> = Vec::new();
        let mut local_chunks: HashMap<u32, Arc<CachedChunk>> = HashMap::new();
        if self.chunks_x == 1 {
            strip_min = needed[0] as usize;
            let strip_max = *needed.last().unwrap() as usize;
            strip_table = vec![None; strip_max - strip_min + 1];
            for (idx, chunk) in needed.into_iter().zip(fetched) {
                strip_table[idx as usize - strip_min] = Some(chunk);
            }
        } else {
            local_chunks.reserve(needed.len());
            for (idx, chunk) in needed.into_iter().zip(fetched) {
                local_chunks.insert(idx, chunk);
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
            let (chunk, lx, ly) = if self.chunks_x == 1 {
                let cy = row / self.chunk_h;
                let chunk = strip_table.get(cy.checked_sub(strip_min)?)?.as_ref()?;
                (chunk, col, row - cy * self.chunk_h)
            } else {
                let cx = col / self.chunk_w;
                let cy = row / self.chunk_h;
                let chunk_idx = (cy * self.chunks_x + cx) as u32;
                let chunk = local_chunks.get(&chunk_idx)?;
                (chunk, col - cx * self.chunk_w, row - cy * self.chunk_h)
            };
            let idx = (ly * chunk.width + lx) * 4;
            if idx + 4 > chunk.data.len() {
                return None;
            }
            Some([chunk.data[idx], chunk.data[idx + 1], chunk.data[idx + 2], chunk.data[idx + 3]])
        };

        let mut rgba = vec![0u8; n_px * 4];
        let mut any = false;
        match mode {
            Resampling::Nearest => {
                for (i, &(sc, sr)) in coords.iter().enumerate() {
                    if let Some(p) = pixel_local(sc.round() as isize, sr.round() as isize) {
                        if p[3] > 0 {
                            any = true;
                        }
                        let off = i * 4;
                        rgba[off..off + 4].copy_from_slice(&p);
                    }
                }
            }
            Resampling::Bilinear => {
                for (i, &(sc, sr)) in coords.iter().enumerate() {
                    let c0 = sc.floor() as isize;
                    let r0 = sr.floor() as isize;
                    let fx = sc - c0 as f64;
                    let fy = sr - r0 as f64;
                    let p00 = pixel_local(c0, r0);
                    let p10 = pixel_local(c0 + 1, r0);
                    let p01 = pixel_local(c0, r0 + 1);
                    let p11 = pixel_local(c0 + 1, r0 + 1);
                    let w00 = (1.0 - fx) * (1.0 - fy);
                    let w10 = fx * (1.0 - fy);
                    let w01 = (1.0 - fx) * fy;
                    let w11 = fx * fy;
                    if let (Some(a), Some(b), Some(d), Some(e)) = (p00, p10, p01, p11)
                        && (a[3] & b[3] & d[3] & e[3]) == 255
                    {
                        any = true;
                        let off = i * 4;
                        rgba[off] = (w00 * a[0] as f64 + w10 * b[0] as f64 + w01 * d[0] as f64 + w11 * e[0] as f64).round().clamp(0.0, 255.0) as u8;
                        rgba[off + 1] = (w00 * a[1] as f64 + w10 * b[1] as f64 + w01 * d[1] as f64 + w11 * e[1] as f64).round().clamp(0.0, 255.0) as u8;
                        rgba[off + 2] = (w00 * a[2] as f64 + w10 * b[2] as f64 + w01 * d[2] as f64 + w11 * e[2] as f64).round().clamp(0.0, 255.0) as u8;
                        rgba[off + 3] = 255;
                        continue;
                    }
                    let samples = [(p00, w00), (p10, w10), (p01, w01), (p11, w11)];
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
                    let off = i * 4;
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
    let limits = limits(f.metadata()?.len());
    let mut dec = Decoder::new(BufReader::new(f))?.with_limits(limits);
    let (w, h) = dec.dimensions()?;
    let (transform, crs) = read_geotransform(&mut dec, w as usize, h as usize, fallback_body)?;
    let nodata = read_nodata(&mut dec);
    // Smaller samples come packed, several to a byte.
    let bits = dec.colortype()?.bit_depth();
    if bits < 8 {
        bail!("unsupported DEM GeoTIFF sample format: {bits} bits");
    }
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
