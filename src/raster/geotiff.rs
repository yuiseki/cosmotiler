//! Pure-Rust GeoTIFF reader for geographic and projected Equirectangular Imagery and DEM rasters
//! on any [`ReferenceBody`](crate::core::body::ReferenceBody).

use std::fs::File;
use std::io::BufReader;
use std::path::Path;

use anyhow::{Context, Result, bail};
use tiff::ColorType;
use tiff::decoder::{Decoder, DecodingResult, Limits};
use tiff::tags::Tag;

use crate::core::body::{self, CustomBody, ReferenceBody};
use crate::raster::grid::{DemGrid, GeoTransform, GridCrs, RgbaGrid};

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

/// Read a geographic or projected Equirectangular GeoTIFF as an RGBA8 imagery grid, using
/// `fallback_body` if projected GeoKeys do not embed an ellipsoid.
pub fn read_imagery_geotiff_on(path: &Path, fallback_body: &dyn ReferenceBody) -> Result<RgbaGrid> {
    let f = File::open(path).with_context(|| format!("opening {}", path.display()))?;
    let mut dec = Decoder::new(BufReader::new(f))?.with_limits(Limits::unlimited());
    let (w, h) = dec.dimensions()?;
    let (transform, crs) = read_geotransform(&mut dec, w as usize, h as usize, fallback_body)?;
    let nodata_f32 = read_nodata(&mut dec);
    let nodata_u8 = nodata_f32.and_then(|v| {
        if v.is_finite() && (0.0..=255.0).contains(&v) && v.fract() == 0.0 {
            Some(v as u8)
        } else {
            None
        }
    });
    let color = dec.colortype()?;
    let img = dec.read_image()?;
    let n = (w as usize) * (h as usize);
    let mut rgba = Vec::with_capacity(n * 4);

    let is_f32_nodata = |x: f32| -> bool {
        !x.is_finite() || nodata_f32.is_some_and(|nd| (x - nd).abs() <= nd.abs().max(1.0) * 1e-5)
    };
    let f32_scale = |vals: &[f32]| -> f32 {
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
        bail!("imagery GeoTIFF pixel count mismatch: got {} bytes for {w}x{h} RGBA", rgba.len());
    }
    Ok(RgbaGrid::new_with_crs(w as usize, h as usize, transform, crs, rgba))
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
