//! Pure-Rust GeoTIFF reader for WGS84 Imagery and DEM rasters.

use std::fs::File;
use std::io::BufReader;
use std::path::Path;

use anyhow::{Context, Result, bail};
use tiff::ColorType;
use tiff::decoder::{Decoder, DecodingResult};
use tiff::tags::Tag;

use crate::raster::grid::{DemGrid, GeoTransform, RgbaGrid};

const TAG_MODEL_PIXEL_SCALE: u16 = 33550;
const TAG_MODEL_TIEPOINT: u16 = 33922;
const TAG_MODEL_TRANSFORMATION: u16 = 34264;
const TAG_GDAL_NODATA: u16 = 42113;

fn read_geotransform<R: std::io::Read + std::io::Seek>(dec: &mut Decoder<R>) -> Result<GeoTransform> {
    if let Ok(scale) = dec.get_tag_f64_vec(Tag::Unknown(TAG_MODEL_PIXEL_SCALE)) {
        if let Ok(tie) = dec.get_tag_f64_vec(Tag::Unknown(TAG_MODEL_TIEPOINT)) {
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
    if let Ok(m) = dec.get_tag_f64_vec(Tag::Unknown(TAG_MODEL_TRANSFORMATION)) {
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

fn read_nodata<R: std::io::Read + std::io::Seek>(dec: &mut Decoder<R>) -> Option<f32> {
    dec.get_tag_ascii_string(Tag::Unknown(TAG_GDAL_NODATA))
        .ok()
        .and_then(|s| s.trim().trim_end_matches('\0').parse::<f32>().ok())
}

/// Read a WGS84 GeoTIFF as an RGBA8 imagery grid.
pub fn read_imagery_geotiff(path: &Path) -> Result<RgbaGrid> {
    let f = File::open(path).with_context(|| format!("opening {}", path.display()))?;
    let mut dec = Decoder::new(BufReader::new(f))?;
    let (w, h) = dec.dimensions()?;
    let transform = read_geotransform(&mut dec)?;
    let color = dec.colortype()?;
    let img = dec.read_image()?;
    let n = (w as usize) * (h as usize);
    let mut rgba = Vec::with_capacity(n * 4);

    let to_u8 = |v: u16| (v >> 8) as u8;
    match (color, img) {
        (ColorType::RGBA(8), DecodingResult::U8(v)) => rgba = v,
        (ColorType::RGB(8), DecodingResult::U8(v)) => {
            for c in v.chunks_exact(3) {
                rgba.extend_from_slice(&[c[0], c[1], c[2], 255]);
            }
        }
        (ColorType::Gray(8), DecodingResult::U8(v)) => {
            for g in v {
                rgba.extend_from_slice(&[g, g, g, 255]);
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
        (ct, _) => bail!("unsupported imagery GeoTIFF color type: {ct:?}"),
    }
    if rgba.len() != n * 4 {
        bail!("imagery GeoTIFF pixel count mismatch: got {} bytes for {w}x{h} RGBA", rgba.len());
    }
    Ok(RgbaGrid::new(w as usize, h as usize, transform, rgba))
}

/// Read a single-band WGS84 GeoTIFF as an f32 DEM elevation grid (meters).
pub fn read_dem_geotiff(path: &Path) -> Result<DemGrid> {
    let f = File::open(path).with_context(|| format!("opening {}", path.display()))?;
    let mut dec = Decoder::new(BufReader::new(f))?;
    let (w, h) = dec.dimensions()?;
    let transform = read_geotransform(&mut dec)?;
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
    Ok(DemGrid::new(w as usize, h as usize, transform, data, nodata))
}
