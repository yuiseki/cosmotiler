//! Bake EqualTiles (equal-area HEALPix tiles, <https://equaltiles.org>) from OpenStreetMap.
pub mod hpx;
pub mod geom;
pub mod project;
pub mod archive;
pub mod geojson;
pub mod osm;
pub mod schema;
pub mod tiler;
pub mod coast;
pub mod nodes;
pub mod spill;

/// Resident, peak and anonymous memory of this process, from /proc (Linux), for logs.
pub fn mem() -> String {
    let s = std::fs::read_to_string("/proc/self/status").unwrap_or_default();
    let get = |k: &str| s.lines().find(|l| l.starts_with(k)).and_then(|l| l.split_whitespace().nth(1)).and_then(|v| v.parse::<u64>().ok()).unwrap_or(0) >> 10;
    format!("[memory {} MB, peak {} MB, anonymous {} MB]", get("VmRSS:"), get("VmHWM:"), get("RssAnon:"))
}
