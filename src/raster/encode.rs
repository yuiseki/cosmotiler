//! Imagery (PNG / JPEG / WebP) and DEM (Mapterhorn Terrarium lossless WebP / PNG) tile encoders.

use std::io::Cursor;

use anyhow::Result;
use image::{ColorType, ImageEncoder, codecs::jpeg::JpegEncoder, codecs::png::PngEncoder, codecs::webp::WebPEncoder};

use crate::core::bundle::{DemEncoding, DemFormat, ImageFormat};

/// Encoding options for imagery tiles (WebP / JPEG quality, WebP method, and WebP lossless switch).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ImageryEncodeOptions {
    /// Quality 1..=100 for lossy WebP and JPEG.
    pub quality: u8,
    /// When true, encode WebP losslessly; otherwise use lossy WebP at `quality`.
    pub lossless: bool,
    /// libwebp compression method `0..=6` (0 = fastest, 4 = default, 6 = slowest/smallest).
    pub webp_method: u8,
}

impl Default for ImageryEncodeOptions {
    fn default() -> Self {
        Self { quality: 85, lossless: false, webp_method: 4 }
    }
}

/// Encode an RGBA8 tile (`size * size * 4` bytes) into PNG, JPEG, or WebP using default options.
pub fn encode_imagery(rgba: &[u8], size: u32, format: ImageFormat) -> Result<Vec<u8>> {
    encode_imagery_with(rgba, size, format, ImageryEncodeOptions::default())
}

/// Encode an RGBA8 tile (`size * size * 4` bytes) into PNG, JPEG, or WebP.
/// Fully opaque tiles (`alpha == 255` everywhere) are encoded as RGB8 to reduce size and CPU cost.
pub fn encode_imagery_with(rgba: &[u8], size: u32, format: ImageFormat, opts: ImageryEncodeOptions) -> Result<Vec<u8>> {
    let quality = opts.quality.clamp(1, 100);
    let method = opts.webp_method.min(6) as i32;
    let opaque = rgba.chunks_exact(4).all(|p| p[3] == 255);
    let to_rgb = || -> Vec<u8> {
        let mut rgb = Vec::with_capacity((size * size * 3) as usize);
        for p in rgba.chunks_exact(4) {
            rgb.extend_from_slice(&p[..3]);
        }
        rgb
    };
    match format {
        ImageFormat::Png => {
            let mut out = Vec::with_capacity((size * size) as usize);
            if opaque {
                let rgb = to_rgb();
                PngEncoder::new(&mut out).write_image(&rgb, size, size, ColorType::Rgb8.into())?;
            } else {
                PngEncoder::new(&mut out).write_image(rgba, size, size, ColorType::Rgba8.into())?;
            }
            Ok(out)
        }
        ImageFormat::Webp => {
            if opts.lossless {
                let mut out = Vec::with_capacity((size * size) as usize);
                if opaque {
                    let rgb = to_rgb();
                    WebPEncoder::new_lossless(&mut out).write_image(&rgb, size, size, ColorType::Rgb8.into())?;
                } else {
                    WebPEncoder::new_lossless(&mut out).write_image(rgba, size, size, ColorType::Rgba8.into())?;
                }
                Ok(out)
            } else {
                let mut cfg = webp::WebPConfig::new().map_err(|_| anyhow::anyhow!("failed to initialize WebPConfig"))?;
                cfg.quality = quality as f32;
                cfg.method = method;
                let mem = if opaque {
                    let rgb = to_rgb();
                    webp::Encoder::from_rgb(&rgb, size, size).encode_advanced(&cfg)
                } else {
                    webp::Encoder::from_rgba(rgba, size, size).encode_advanced(&cfg)
                }
                .map_err(|e| anyhow::anyhow!("WebP encode error: {e:?}"))?;
                Ok(mem.to_vec())
            }
        }
        ImageFormat::Jpeg => {
            let mut out = Vec::with_capacity((size * size) as usize);
            let rgb = to_rgb();
            JpegEncoder::new_with_quality(Cursor::new(&mut out), quality).write_image(&rgb, size, size, ColorType::Rgb8.into())?;
            Ok(out)
        }
    }
}

/// Encode an elevation in meters into RGB using Terrarium or Mapbox Terrain-RGB.
pub fn encode_dem_pixel(elev_m: f32, encoding: DemEncoding) -> [u8; 3] {
    match encoding {
        DemEncoding::Terrarium => {
            // elev = (R * 256 + G + B / 256) - 32768
            let v = ((elev_m as f64 + 32768.0).clamp(0.0, 65535.99609375) * 256.0).round() as u32;
            let r = ((v >> 16) & 0xff) as u8;
            let g = ((v >> 8) & 0xff) as u8;
            let b = (v & 0xff) as u8;
            [r, g, b]
        }
        DemEncoding::Mapbox => {
            // elev = -10000 + ((R * 65536 + G * 256 + B) * 0.1)
            let v = (((elev_m as f64 + 10000.0) * 10.0).round().clamp(0.0, 16_777_215.0)) as u32;
            let r = ((v >> 16) & 0xff) as u8;
            let g = ((v >> 8) & 0xff) as u8;
            let b = (v & 0xff) as u8;
            [r, g, b]
        }
    }
}

/// Decode an RGB pixel back to elevation in meters.
pub fn decode_dem_pixel(rgb: [u8; 3], encoding: DemEncoding) -> f32 {
    let (r, g, b) = (rgb[0] as f64, rgb[1] as f64, rgb[2] as f64);
    match encoding {
        DemEncoding::Terrarium => (r * 256.0 + g + b / 256.0 - 32768.0) as f32,
        DemEncoding::Mapbox => (-10000.0 + (r * 65536.0 + g * 256.0 + b) * 0.1) as f32,
    }
}

/// Encode a DEM tile (`size * size` optional elevations) as lossless WebP (Mapterhorn default).
pub fn encode_dem(elevs: &[Option<f32>], size: u32, encoding: DemEncoding) -> Result<Vec<u8>> {
    encode_dem_with_format(elevs, size, encoding, DemFormat::Webp)
}

/// Encode a DEM tile (`size * size` optional elevations) as lossless WebP (Mapterhorn) or PNG.
/// Missing (`None`) pixels are encoded as transparent (`alpha = 0`, 0m RGB); if all pixels are
/// valid, writes compact RGB8.
pub fn encode_dem_with_format(
    elevs: &[Option<f32>],
    size: u32,
    encoding: DemEncoding,
    format: DemFormat,
) -> Result<Vec<u8>> {
    let has_nodata = elevs.iter().any(Option::is_none);
    let mut out = Vec::with_capacity((size * size) as usize);
    if has_nodata {
        let mut rgba = Vec::with_capacity(elevs.len() * 4);
        let zero = encode_dem_pixel(0.0, encoding);
        for &e in elevs {
            match e {
                Some(v) => {
                    let rgb = encode_dem_pixel(v, encoding);
                    rgba.extend_from_slice(&[rgb[0], rgb[1], rgb[2], 255]);
                }
                None => rgba.extend_from_slice(&[zero[0], zero[1], zero[2], 0]),
            }
        }
        match format {
            DemFormat::Webp => WebPEncoder::new_lossless(&mut out).write_image(&rgba, size, size, ColorType::Rgba8.into())?,
            DemFormat::Png => PngEncoder::new(&mut out).write_image(&rgba, size, size, ColorType::Rgba8.into())?,
        }
    } else {
        let mut rgb = Vec::with_capacity(elevs.len() * 3);
        for &e in elevs {
            rgb.extend_from_slice(&encode_dem_pixel(e.unwrap(), encoding));
        }
        match format {
            DemFormat::Webp => WebPEncoder::new_lossless(&mut out).write_image(&rgb, size, size, ColorType::Rgb8.into())?,
            DemFormat::Png => PngEncoder::new(&mut out).write_image(&rgb, size, size, ColorType::Rgb8.into())?,
        }
    }
    Ok(out)
}
