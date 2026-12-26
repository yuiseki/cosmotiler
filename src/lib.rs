//! Cosmotiler: planet-scale vector (MapLibre Tile / MLT) and raster map tile builder in Rust,
//! built for performance across pluggable tile projections (Web Mercator XYZ, HEALPix, and more).

pub mod core;
pub mod download;
pub mod raster;
pub mod vector;

// Backwards-compatible re-exports of the original flat module layout.
pub use crate::core::bundle as archive;
pub use crate::core::hpx;
pub use crate::vector::schemas::{equaltiles, openmaptiles, protomaps, shortbread};
pub use crate::vector::{geom, linemerge, polymerge, project, props, schema, schemas, spill, tiler};
pub use crate::vector::sources::{coast, geojson, geoparquet, gpkg, lake_centerlines, members, natural_earth, nodes, osm, overture, qrank, water_polygons};

/// Resident, peak and anonymous memory of this process, from /proc (Linux), for logs.
pub fn mem() -> String {
    let s = std::fs::read_to_string("/proc/self/status").unwrap_or_default();
    let get = |k: &str| {
        s.lines()
            .find(|l| l.starts_with(k))
            .and_then(|l| l.split_whitespace().nth(1))
            .and_then(|v| v.parse::<u64>().ok())
            .unwrap_or(0)
            >> 10
    };
    format!("[memory {} MB, peak {} MB, anonymous {} MB]", get("VmRSS:"), get("VmHWM:"), get("RssAnon:"))
}
