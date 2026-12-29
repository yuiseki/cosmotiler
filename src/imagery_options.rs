//! What `cosmotiler imagery` takes, as data: the parser refuses an option that is not listed here,
//! and `--capabilities-json` prints the list, so the two cannot come apart.

use std::ops::RangeInclusive;

use anyhow::{Result, bail};
use cosmotiler::core::{body, equaltiles};
use cosmotiler::raster::crs::Projection;
use serde_json::{Value, json};

/// Raised when a field of the capabilities changes its meaning or goes away; new fields do not
/// raise it.
const SCHEMA_VERSION: u32 = 1;

pub const ZOOMS: RangeInclusive<u8> = 0..=29;
pub const TILE_SIZES: RangeInclusive<u32> = 2..=4096;

pub const USAGE: &str = "cosmotiler imagery <in1.tif> [in2.tif ...] <out.pmtiles|out_dir> [--projection mercator|healpix] [--latitude authalic|geodetic] [--ellipsoid wgs84|grs80|moon|mercury|venus|mars] [--equaltiles-spec latest|2026-12-28|2026-12-20] [--body wgs84|grs80|earth|moon|mercury|venus|mars] [--min-zoom 0] [--max-zoom 4] [--format png|webp|jpg] [--quality 85] [--webp-method 4] [--lossless] [--tile-size 256] [--resampling bilinear|nearest] [--center lon,lat[,zoom]] [--spill-memory SIZE] [--attribution TEXT] [--cache DIR] [--capabilities-json]";

fn options() -> Value {
    let bodies: Vec<&str> = body::all().iter().map(|b| b.name()).collect();
    let maps: Vec<&str> = bodies.iter().copied().chain(["earth"]).collect();
    let revisions: Vec<&str> = std::iter::once("latest").chain(equaltiles::REVISIONS.iter().map(|r| r.revision)).collect();
    json!([
        {"name": "--projection", "type": "enum", "values": ["mercator", "healpix"], "default": "mercator"},
        {"name": "--latitude", "type": "enum", "values": ["authalic", "geodetic"], "default": null, "projections": ["healpix"]},
        {"name": "--ellipsoid", "type": "enum", "values": bodies, "default": null, "projections": ["healpix"]},
        {"name": "--equaltiles-spec", "type": "enum", "values": revisions, "default": "latest", "projections": ["healpix"]},
        {"name": "--body", "type": "enum", "values": maps, "default": "wgs84"},
        {"name": "--min-zoom", "aliases": ["--min-order"], "type": "integer", "min": ZOOMS.start(), "max": ZOOMS.end(), "default": 0},
        {"name": "--max-zoom", "aliases": ["--max-order"], "type": "integer", "min": ZOOMS.start(), "max": ZOOMS.end(), "default": 4},
        {"name": "--format", "type": "enum", "values": ["png", "webp", "jpg"], "default": "png"},
        {"name": "--quality", "type": "integer", "min": 1, "max": 100, "default": 85, "formats": ["webp", "jpg"]},
        {"name": "--webp-method", "type": "integer", "min": 0, "max": 6, "default": 4, "formats": ["webp"]},
        {"name": "--lossless", "type": "flag", "default": false, "formats": ["webp"]},
        {"name": "--tile-size", "type": "integer", "min": TILE_SIZES.start(), "max": TILE_SIZES.end(), "multiple_of": 2, "default": 256},
        {"name": "--resampling", "type": "enum", "values": ["bilinear", "nearest"], "default": "bilinear"},
        {"name": "--center", "type": "string", "syntax": "lon,lat[,zoom]", "default": null, "projections": ["mercator"]},
        {"name": "--spill-memory", "type": "string", "syntax": "bytes, or a number with K, M, G or T", "default": null},
        {"name": "--attribution", "type": "string", "default": ""},
        {"name": "--cache", "type": "path", "default": null},
        {"name": "--capabilities-json", "type": "flag", "default": false},
    ])
}

const POLAR: [u16; 4] = [3031, 3413, 3976, 3995];

fn epsg(of: impl Fn(u16) -> bool) -> Vec<u16> {
    (1..u16::MAX).filter(|&c| of(c) && Projection::from_epsg(c).is_some()).collect()
}

/// What an installed `cosmotiler imagery` can do, for programs that choose a backend by it.
pub fn capabilities() -> Value {
    json!({
        "schema_version": SCHEMA_VERSION,
        "command": "imagery",
        "version": env!("CARGO_PKG_VERSION"),
        "resampling": {
            "max_zoom": ["bilinear", "nearest"],
            // Lower zooms are made of the tiles of the zoom above, whatever --resampling says.
            "lower_zooms": "average",
        },
        "formats": {
            "png": {"alpha": true, "lossless": true, "lossy": false},
            "webp": {"alpha": true, "lossless": true, "lossy": true},
            "jpg": {"alpha": false, "lossless": false, "lossy": true},
        },
        "outputs": {
            "mercator": {"path": ".pmtiles", "tiles": "xyz"},
            "healpix": {"path": "directory", "tiles": "equaltiles"},
        },
        "inputs": {
            "min_count": 1,
            "max_count": null,
            // Where inputs overlap, the first with a visible pixel is drawn.
            "overlap": "first",
            "geotiff": {
                "extensions": ["tif", "tiff"],
                "crs": [
                    {"type": "geographic", "epsg": [4326]},
                    {"type": "web_mercator", "epsg": [3857, 3785]},
                    {"type": "equirectangular", "epsg": [], "geotiff_coord_trans": 17},
                    // By code, or by parameters on a datum near WGS84 or on another body.
                    {"type": "transverse_mercator", "epsg": epsg(|c| !POLAR.contains(&c)), "geotiff_coord_trans": 1},
                    {"type": "polar_stereographic", "epsg": epsg(|c| POLAR.contains(&c)), "geotiff_coord_trans": 15},
                ],
                "north_up_only": true,
                "samples": [
                    {"type": "uint8", "bands": ["gray", "gray_alpha", "rgb", "rgba"]},
                    {"type": "uint16", "bands": ["gray", "gray_alpha", "rgb", "rgba"], "scaled_to_uint8": "divided by 256"},
                    {"type": "float32", "bands": ["gray", "gray_alpha", "rgb", "rgba"], "scaled_to_uint8": "0-1 or 0-255, by the largest value"},
                ],
                // Bands beyond these (near infrared, for one) are left out.
                "extra_bands": "ignored",
                "palette": true,
                "interleave": ["pixel", "band"],
                "compression": ["none", "deflate", "lzw", "packbits", "jpeg", "webp", "zstd"],
                "jpeg_ycbcr": true,
                "nodata": true,
                "internal_mask": true,
                "internal_overviews": true,
            },
            "image": {"extensions": ["png", "jpg", "jpeg", "webp"], "georeferencing": "the whole globe, equirectangular"},
            "url": false,
        },
        "options": options(),
    })
}

/// An error if `arg` looks like an option of `imagery` and is not one.
pub fn check(arg: &str) -> Result<()> {
    let known = |o: &Value| o["name"] == arg || o["aliases"].as_array().is_some_and(|a| a.iter().any(|n| n == arg));
    if arg.starts_with("--") && !options().as_array().is_some_and(|os| os.iter().any(known)) {
        bail!("unknown option {arg} for cosmotiler imagery (--capabilities-json lists what it takes)");
    }
    Ok(())
}
