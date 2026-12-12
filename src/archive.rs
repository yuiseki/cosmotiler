//! One PMTiles archive per face and the bundle's index.json (SPEC.md sections 6 and 7).

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::fs::File;
use std::io::BufWriter;
use std::path::Path;

use anyhow::Result;
use flate2::{Compress, Compression as FlateCompression, Crc, FlushCompress, Status};
use pmtiles::{Compression, PmTilesStreamWriter, PmTilesWriter, TileCoord, TileId, TileType};
use rayon::prelude::*;
use serde_json::json;

use crate::schema::LAYERS;

pub struct FaceSummary {
    pub face: u8,
    pub file: String,
    pub tiles: u64,
    pub bytes: u64,
}

/// Reusable gzip compressor that keeps its deflate window/hash tables across tiles.
pub struct GzipCompressor {
    comp: Compress,
}

impl Default for GzipCompressor {
    fn default() -> Self {
        Self::new()
    }
}

impl GzipCompressor {
    pub fn new() -> Self {
        Self { comp: Compress::new(FlateCompression::default(), false) }
    }

    pub fn compress(&mut self, data: &[u8]) -> Result<Vec<u8>> {
        // RFC 1952 10-byte header: ID1, ID2, CM=deflate, FLG=0, MTIME=0, XFL=0, OS=unknown.
        let mut out = Vec::with_capacity((data.len() / 2).max(64) + 18);
        out.extend_from_slice(&[0x1f, 0x8b, 0x08, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0xff]);
        self.comp.reset();
        let mut read = 0usize;
        loop {
            let before_in = self.comp.total_in() as usize;
            let status = self.comp.compress_vec(&data[read..], &mut out, FlushCompress::Finish)?;
            read += self.comp.total_in() as usize - before_in;
            match status {
                Status::StreamEnd => break,
                Status::Ok | Status::BufError => {
                    if out.len() == out.capacity() {
                        out.reserve(data.len().saturating_sub(read).max(256));
                    }
                }
            }
        }
        let mut crc = Crc::new();
        crc.update(data);
        out.extend_from_slice(&crc.sum().to_le_bytes());
        out.extend_from_slice(&(data.len() as u32).to_le_bytes());
        Ok(out)
    }
}

thread_local! {
    static TLS_GZIP: RefCell<GzipCompressor> = RefCell::new(GzipCompressor::new());
}

/// A tile compressed as the archives store it (reuses per-thread deflate state).
pub fn gzip(data: &[u8]) -> Result<Vec<u8>> {
    TLS_GZIP.with(|c| c.borrow_mut().compress(data))
}

/// The archives of a bundle, written as tiles come in any order (already gzip-compressed, see
/// [`gzip`]): each tile goes to a scratch file of its face, and at the end the tiles are copied
/// into the archive in tile ID order (a clustered archive, which readers fetch with fewer requests).
pub struct FaceWriters {
    dir: std::path::PathBuf,
    scratch: std::path::PathBuf,
    min: u8,
    max: u8,
    attribution: String,
    open: BTreeMap<u8, Scratch>,
}

struct Scratch {
    out: BufWriter<File>,
    len: u64,
    /// (tile ID, z, x, y, offset, length)
    tiles: Vec<(u64, u8, u32, u32, u64, u32)>,
}

impl FaceWriters {
    pub fn new(dir: &Path, scratch: &Path, min: u8, max: u8, attribution: &str) -> Result<FaceWriters> {
        std::fs::create_dir_all(scratch)?;
        Ok(FaceWriters { dir: dir.to_path_buf(), scratch: scratch.to_path_buf(), min, max, attribution: attribution.to_string(), open: BTreeMap::new() })
    }

    fn scratch_path(&self, face: u8) -> std::path::PathBuf {
        self.scratch.join(format!("face{face}-{}.tiles", std::process::id()))
    }

    /// Add a tile of a face: z = Norder, x = ix, y = iy.
    pub fn add(&mut self, face: u8, z: u8, x: u32, y: u32, data: &[u8]) -> Result<()> {
        use std::io::Write;
        if !self.open.contains_key(&face) {
            let out = BufWriter::with_capacity(1 << 20, File::create(self.scratch_path(face))?);
            self.open.insert(face, Scratch { out, len: 0, tiles: vec![] });
        }
        let s = self.open.get_mut(&face).unwrap();
        let id = TileId::from(TileCoord::new(z, x, y)?).value();
        s.out.write_all(data)?;
        s.tiles.push((id, z, x, y, s.len, data.len() as u32));
        s.len += data.len() as u64;
        Ok(())
    }

    fn create(&self, face: u8) -> Result<PmTilesStreamWriter<BufWriter<File>>> {
        let (min, max) = (self.min, self.max);
        let layers: Vec<_> = LAYERS.iter().map(|l| json!({"id": l, "fields": {}, "minzoom": min, "maxzoom": max})).collect();
        let meta = json!({
            "name": format!("EqualTiles OSM face {face}"),
            "format": "mlt",
            "type": "overlay",
            "attribution": self.attribution,
            "minzoom": min,
            "maxzoom": max,
            "vector_layers": layers,
            "healpix": {"scheme": "healpix-face", "face": face, "z": "Norder", "x": "ix", "y": "iy", "extent": 4096, "tileY": "up"},
            "compression": "gzip",
        });
        let path = self.dir.join(format!("face{face}.pmtiles"));
        Ok(PmTilesWriter::new(TileType::Mlt)
            .precompressed(Compression::Gzip)
            .min_zoom(min)
            .max_zoom(max)
            .metadata(meta.to_string())
            .create(BufWriter::new(File::create(path)?))?)
    }

    pub fn finish(mut self) -> Result<Vec<FaceSummary>> {
        let items: Vec<(u8, Scratch)> = std::mem::take(&mut self.open).into_iter().collect();
        let out: Vec<FaceSummary> = items
            .into_par_iter()
            .map(|(face, mut s)| -> Result<FaceSummary> {
                use std::io::Write;
                s.out.flush()?;
                drop(s.out);
                let path = self.scratch_path(face);
                // Safety: our own scratch file, complete and not changed while mapped.
                let map = unsafe { memmap2::Mmap::map(&File::open(&path)?)? };
                s.tiles.sort_unstable_by_key(|t| t.0);
                let mut w = self.create(face)?;
                for &(_, z, x, y, off, len) in &s.tiles {
                    w.add_tile(TileCoord::new(z, x, y)?, &map[off as usize..off as usize + len as usize])?;
                }
                w.finalize()?;
                drop(map);
                std::fs::remove_file(&path)?;
                let file = format!("face{face}.pmtiles");
                let bytes = std::fs::metadata(self.dir.join(&file))?.len();
                Ok(FaceSummary { face, file, tiles: s.tiles.len() as u64, bytes })
            })
            .collect::<Result<_>>()?;
        Ok(out)
    }
}

impl Drop for FaceWriters {
    fn drop(&mut self) {
        // Left unfinished (on an error): take the scratch files away.
        for face in self.open.keys().copied().collect::<Vec<_>>() {
            let _ = std::fs::remove_file(self.scratch_path(face));
        }
    }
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
