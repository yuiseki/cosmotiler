//! Cosmotiler: planet-scale vector (MapLibre Tile / MLT) and raster map tile builder in Rust,
//! built for performance across pluggable tile projections (Web Mercator XYZ, HEALPix, and more).

pub mod core;
pub mod download;
pub mod geojson_passthrough;
#[cfg(feature = "gpu-exp")]
pub mod gpu_exp;
pub mod os;
pub mod raster;
pub mod vector;

// Backwards-compatible re-exports of the original flat module layout.
pub use crate::core::bundle as archive;
pub use crate::core::hpx;
pub use crate::vector::schemas::{equaltiles, openmaptiles, protomaps, shortbread};
pub use crate::vector::sources::{coast, geojson, geoparquet, gpkg, lake_centerlines, members, natural_earth, nodes, osm, overture, qrank, water_polygons};
pub use crate::vector::{geom, linemerge, polymerge, project, props, schema, schemas, spill, tiler};

/// Resident, peak and anonymous memory of this process, for logs.
pub fn mem() -> String {
    match os::memory() {
        Some(m) => {
            let [now, peak, anonymous] = m.map(|b| b >> 20);
            format!("[memory {now} MB, peak {peak} MB, anonymous {anonymous} MB]")
        }
        None => "[memory unknown]".to_string(),
    }
}
