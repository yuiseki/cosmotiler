//! One PMTiles archive per face and the bundle's index.json (SPEC.md sections 6 and 7).

use std::collections::BTreeMap;
use std::fs::File;
use std::io::BufWriter;
use std::path::Path;

use anyhow::Result;
use pmtiles::{Compression, PmTilesWriter, TileCoord, TileId, TileType};
use serde_json::json;

use crate::schema::LAYERS;

pub struct FaceSummary {
    pub face: u8,
    pub file: String,
    pub tiles: u64,
    pub bytes: u64,
}

/// A tile compressed as the archives store it.
pub fn gzip(data: &[u8]) -> Result<Vec<u8>> {
    use std::io::Write;
    let mut e = flate2::write::GzEncoder::new(Vec::with_capacity(data.len() / 2), flate2::Compression::default());
    e.write_all(data)?;
    Ok(e.finish()?)
}

/// Write the tiles of one face (z = Norder, x = ix, y = iy), already gzip-compressed (see [`gzip`]).
pub fn write_face(dir: &Path, face: u8, tiles: &BTreeMap<(u8, u32, u32), Vec<u8>>, min: u8, max: u8, attribution: &str) -> Result<FaceSummary> {
    let file = format!("face{face}.pmtiles");
    let path = dir.join(&file);
    let layers: Vec<_> = LAYERS.iter().map(|l| json!({"id": l, "fields": {}, "minzoom": min, "maxzoom": max})).collect();
    let meta = json!({
        "name": format!("EqualTiles OSM face {face}"),
        "format": "mlt",
        "type": "overlay",
        "attribution": attribution,
        "minzoom": min,
        "maxzoom": max,
        "vector_layers": layers,
        "healpix": {"scheme": "healpix-face", "face": face, "z": "Norder", "x": "ix", "y": "iy", "extent": 4096, "tileY": "up"},
        "compression": "gzip",
    });
    let mut w = PmTilesWriter::new(TileType::Mlt)
        .precompressed(Compression::Gzip)
        .min_zoom(min)
        .max_zoom(max)
        .metadata(meta.to_string())
        .create(BufWriter::new(File::create(&path)?))?;
    let mut sorted: Vec<(u64, TileCoord, &Vec<u8>)> = vec![];
    for (&(z, x, y), data) in tiles {
        let c = TileCoord::new(z, x, y)?;
        sorted.push((TileId::from(c).value(), c, data));
    }
    sorted.sort_by_key(|t| t.0);
    for (_, c, data) in &sorted {
        w.add_tile(*c, data)?;
    }
    w.finalize()?;
    Ok(FaceSummary { face, file, tiles: sorted.len() as u64, bytes: std::fs::metadata(&path)?.len() })
}

/// The catalog next to the archives.
pub fn write_index(dir: &Path, faces: &[FaceSummary], min: u8, max: u8, source: &str, attribution: &str) -> Result<()> {
    let made = std::process::Command::new("date").args(["-u", "+%Y-%m-%dT%H:%M:%S.000Z"]).output()?.stdout;
    let index = json!({
        "made": String::from_utf8_lossy(&made).trim(),
        "source": source,
        "attribution": attribution,
        "layers": LAYERS,
        "minOrder": min,
        "maxOrder": max,
        "extent": 4096,
        "faces": faces.iter().map(|f| json!({"face": f.face, "file": f.file, "tiles": f.tiles, "bytes": f.bytes})).collect::<Vec<_>>(),
        "tiles": faces.iter().map(|f| f.tiles).sum::<u64>(),
        "bytes": faces.iter().map(|f| f.bytes).sum::<u64>(),
        "format": "mlt",
    });
    std::fs::write(dir.join("index.json"), index.to_string())?;
    Ok(())
}
