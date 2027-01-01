//! One PMTiles archive per face and the bundle's index.json (SPEC.md sections 6 and 7).
//!
//! Supports vector (MLT + gzip), imagery (PNG / JPEG / WebP), and DEM (Mapterhorn Terrarium lossless WebP or PNG).

use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap};
use std::fs::File;
use std::hash::{BuildHasherDefault, Hasher};
use std::io::BufWriter;
use std::path::Path;

use anyhow::{Context, Result};
use pmtiles::{CallerKey, Compression, PmTilesStreamWriter, PmTilesWriter, TileCoord, TileId, TileType};
use rayon::prelude::*;
use serde_json::{Map, Value, json};
use twox_hash::XxHash3_128;

use crate::core::behind::Behind;
use crate::core::equaltiles::{self, Spec};
use crate::raster::hpxd;

mod equat;

/// Encoded image format for imagery tiles.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImageFormat {
    Png,
    Jpeg,
    Webp,
}

impl ImageFormat {
    pub fn as_str(self) -> &'static str {
        match self {
            ImageFormat::Png => "png",
            ImageFormat::Jpeg => "jpg",
            ImageFormat::Webp => "webp",
        }
    }

    pub fn tile_type(self) -> TileType {
        match self {
            ImageFormat::Png => TileType::Png,
            ImageFormat::Jpeg => TileType::Jpeg,
            ImageFormat::Webp => TileType::Webp,
        }
    }
}

/// Lossless image container for DEM tiles (Mapterhorn lossless WebP by default, or PNG).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum DemFormat {
    #[default]
    Webp,
    Png,
}

impl DemFormat {
    pub fn as_str(self) -> &'static str {
        match self {
            DemFormat::Webp => "webp",
            DemFormat::Png => "png",
        }
    }

    pub fn tile_type(self) -> TileType {
        match self {
            DemFormat::Webp => TileType::Webp,
            DemFormat::Png => TileType::Png,
        }
    }
}

/// Elevation RGB encoding for DEM tiles (Terrarium by default for Mapterhorn compatibility).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum DemEncoding {
    /// Terrarium: elevation (m) = (R * 256 + G + B / 256) - 32768.
    #[default]
    Terrarium,
    /// Mapbox Terrain-RGB: elevation (m) = -10000 + ((R * 65536 + G * 256 + B) * 0.1).
    Mapbox,
}

impl DemEncoding {
    pub fn as_str(self) -> &'static str {
        match self {
            DemEncoding::Terrarium => "terrarium",
            DemEncoding::Mapbox => "mapbox",
        }
    }
}

/// Tile payload kind stored in an EqualTiles bundle.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TileKind {
    VectorMlt {
        layers: Vec<String>,
        extent: u32,
    },
    Imagery {
        format: ImageFormat,
        tile_size: u32,
    },
    Dem {
        encoding: DemEncoding,
        format: DemFormat,
        tile_size: u32,
    },
    /// EqualTiles' own elevation tiles, in every `gap`-th order from `min_order`.
    Hpxd {
        options: hpxd::Options,
        tile_size: u32,
    },
}

impl TileKind {
    pub fn format_str(&self) -> &'static str {
        match self {
            TileKind::VectorMlt { .. } => "mlt",
            TileKind::Imagery { format, .. } => format.as_str(),
            TileKind::Dem { format, .. } => format.as_str(),
            TileKind::Hpxd { .. } => "hpxd",
        }
    }

    pub fn tile_type(&self) -> TileType {
        match self {
            TileKind::VectorMlt { .. } => TileType::Mlt,
            TileKind::Imagery { format, .. } => format.tile_type(),
            TileKind::Dem { format, .. } => format.tile_type(),
            TileKind::Hpxd { .. } => TileType::Unknown,
        }
    }

    pub fn compression(&self) -> Compression {
        match self {
            TileKind::VectorMlt { .. } => Compression::Gzip,
            // An hpxd tile is compressed, in a way PMTiles has no name for.
            TileKind::Imagery { .. } | TileKind::Dem { .. } | TileKind::Hpxd { .. } => Compression::None,
        }
    }
}

/// Metadata specification for a tile bundle or archive.
#[derive(Debug, Clone)]
pub struct BundleSpec {
    pub name: String,
    pub kind: TileKind,
    pub min_order: u8,
    pub max_order: u8,
    /// The spacing of the orders that hold tiles, from `min_order` up: 1 for every order.
    pub order_step: u8,
    pub attribution: String,
    /// Optional geographic bounds `[min_lon, min_lat, max_lon, max_lat]` written to XYZ PMTiles headers.
    pub bounds: Option<[f64; 4]>,
    /// Optional explicit `(lon, lat, optional_zoom)` written to XYZ PMTiles headers instead of the
    /// bounds midpoint.
    pub center: Option<(f64, f64, Option<u8>)>,
    /// For EqualTiles, the ellipsoid of the authalic latitude tiles are cut by; none for
    /// tiles cut by the latitude as given, of which the metadata says nothing.
    pub authalic: Option<Ellipsoid>,
    /// The revision of the EqualTiles SPEC whose words the metadata uses.
    pub equaltiles: &'static Spec,
}

/// An ellipsoid as the metadata names it.
#[derive(Debug, Clone, PartialEq)]
pub struct Ellipsoid {
    pub name: String,
    pub semi_major_axis: f64,
    /// 0 for a sphere.
    pub inverse_flattening: f64,
}

impl Ellipsoid {
    pub fn of(b: &dyn crate::core::body::ReferenceBody) -> Self {
        let f = b.flattening();
        Self { name: b.name().to_string(), semi_major_axis: b.semi_major_axis(), inverse_flattening: if f > 0.0 { 1.0 / f } else { 0.0 } }
    }
    /// `"lat"` and `"ellipsoid"` for the metadata and index.json, as the SPEC's section 7 names them.
    fn json(&self, spec: &Spec) -> [(String, Value); 2] {
        let name = spec.ellipsoid(&self.name).map_or_else(|| self.name.to_uppercase(), str::to_string);
        [("lat".into(), json!("authalic")), ("ellipsoid".into(), json!(name))]
    }
}

impl BundleSpec {
    /// Tiles in every `step`-th order only.
    pub fn with_order_step(mut self, step: u8) -> Self {
        self.order_step = step;
        self
    }

    pub fn vector_mlt(min_order: u8, max_order: u8, attribution: impl Into<String>) -> Self {
        Self::vector_mlt_layers(min_order, max_order, attribution, crate::vector::schema::default_schema().layers())
    }

    /// Vector tiles in the given layers.
    pub fn vector_mlt_layers(min_order: u8, max_order: u8, attribution: impl Into<String>, layers: &[&str]) -> Self {
        Self {
            name: "EqualTiles Vector".to_string(),
            kind: TileKind::VectorMlt { layers: layers.iter().map(|s| (*s).to_string()).collect(), extent: 4096 },
            min_order,
            max_order,
            order_step: 1,
            attribution: attribution.into(),
            bounds: None,
            center: None,
            authalic: None,
            equaltiles: equaltiles::latest(),
        }
    }

    pub fn imagery(format: ImageFormat, tile_size: u32, min_order: u8, max_order: u8, attribution: impl Into<String>) -> Self {
        Self {
            name: "EqualTiles Imagery".to_string(),
            kind: TileKind::Imagery { format, tile_size },
            min_order,
            max_order,
            order_step: 1,
            attribution: attribution.into(),
            bounds: None,
            center: None,
            authalic: None,
            equaltiles: equaltiles::latest(),
        }
    }

    pub fn dem(encoding: DemEncoding, format: DemFormat, tile_size: u32, min_order: u8, max_order: u8, attribution: impl Into<String>) -> Self {
        Self {
            name: "Cosmotiler DEM".to_string(),
            kind: TileKind::Dem { encoding, format, tile_size },
            min_order,
            max_order,
            order_step: 1,
            attribution: attribution.into(),
            bounds: None,
            center: None,
            authalic: None,
            equaltiles: equaltiles::latest(),
        }
    }

    pub fn hpxd(options: hpxd::Options, tile_size: u32, min_order: u8, max_order: u8, attribution: impl Into<String>) -> Self {
        Self { kind: TileKind::Hpxd { options, tile_size }, ..Self::dem(DemEncoding::default(), DemFormat::default(), tile_size, min_order, max_order, attribution) }
    }

    pub fn with_bounds(mut self, bounds: [f64; 4]) -> Self {
        self.bounds = Some(bounds);
        self
    }

    pub fn with_center(mut self, lon: f64, lat: f64, zoom: Option<u8>) -> Self {
        self.center = Some((lon, lat, zoom));
        self
    }

    /// Writes the metadata in the words of this revision of the EqualTiles SPEC.
    pub fn with_equaltiles(mut self, spec: &'static Spec) -> Self {
        self.equaltiles = spec;
        self
    }

    /// Notes the projection's latitude: for EqualTiles, its ellipsoid.
    pub fn with_projection(mut self, proj: &dyn crate::core::projection::TileProjection) -> Self {
        self.authalic = proj.authalic_body().map(Ellipsoid::of);
        self
    }
}

#[derive(Debug, Clone)]
pub struct FaceSummary {
    pub face: u8,
    pub file: String,
    pub tiles: u64,
    pub bytes: u64,
}

/// Reusable gzip compressor (libdeflate, level 6), one per thread: libdeflate compresses a whole
/// buffer at once, which is what a tile is, faster than a streaming zlib.
pub struct GzipCompressor {
    comp: libdeflater::Compressor,
    buf: Vec<u8>,
}

impl Default for GzipCompressor {
    fn default() -> Self {
        Self::new()
    }
}

impl GzipCompressor {
    pub fn new() -> Self {
        Self { comp: libdeflater::Compressor::new(libdeflater::CompressionLvl::new(6).expect("level 6 is valid")), buf: Vec::with_capacity(64 * 1024) }
    }

    pub fn compress(&mut self, data: &[u8]) -> Result<Vec<u8>> {
        let bound = self.comp.gzip_compress_bound(data.len());
        if self.buf.len() < bound {
            self.buf.resize(bound, 0);
        }
        let n = self.comp.gzip_compress(data, &mut self.buf[..bound]).map_err(|e| anyhow::anyhow!("gzip: {e:?}"))?;
        Ok(self.buf[..n].to_vec())
    }
}

thread_local! {
    static TLS_GZIP: RefCell<GzipCompressor> = RefCell::new(GzipCompressor::new());
}

/// A tile compressed as the archives store it (one libdeflate compressor per thread).
pub fn gzip(data: &[u8]) -> Result<Vec<u8>> {
    TLS_GZIP.with(|c| c.borrow_mut().compress(data))
}

/// The archives of a bundle, written as tiles come in any order: each tile goes to a scratch file
/// of its face, and at the end the tiles are copied into the archive in tile ID order (a clustered
/// archive, which readers fetch with fewer requests).
pub struct FaceWriters {
    dir: std::path::PathBuf,
    scratch: std::path::PathBuf,
    spec: BundleSpec,
    open: BTreeMap<u8, Scratch>,
    /// One archive of XYZ tiles (Web Mercator) with this file name, instead of one per face.
    xyz: Option<String>,
}

/// Fast non-cryptographic hasher for compressed tile byte slices (exact `Eq` prevents collisions).
#[derive(Default)]
struct TileBytesHasher(u64);

impl Hasher for TileBytesHasher {
    #[inline]
    fn finish(&self) -> u64 {
        self.0
    }
    #[inline]
    fn write(&mut self, bytes: &[u8]) {
        let mut h = 0xcbf29ce484222325u64 ^ self.0;
        let mut chunks = bytes.chunks_exact(8);
        for c in chunks.by_ref() {
            let v = u64::from_ne_bytes(c.try_into().unwrap());
            h = (h ^ v).wrapping_mul(0x517cc1b727220a95);
        }
        for &b in chunks.remainder() {
            h = (h ^ b as u64).wrapping_mul(0x517cc1b727220a95);
        }
        self.0 = h ^ (h >> 32);
    }
}

type TileDedupMap = HashMap<Box<[u8]>, (u64, u32), BuildHasherDefault<TileBytesHasher>>;
type PtrDedupMap = HashMap<usize, (u64, u32), BuildHasherDefault<TileBytesHasher>>;

/// Maximum compressed tile size (bytes) eligible for scratch-file deduplication.
const SCRATCH_DEDUP_MAX_BYTES: usize = 8192;
/// Maximum distinct small tiles kept in the scratch deduplication table (~40 MB worst case).
const SCRATCH_DEDUP_MAX_ENTRIES: usize = 262_144;

/// Compact 16-byte tile index entry: Hilbert tile ID + packed `(offset << 24) | len`.
/// Supports scratch files up to 1 TiB (`40` bits) and tiles up to 16 MiB (`24` bits).
#[derive(Clone, Copy)]
struct TileEntry {
    id: u64,
    off_len: u64,
}

const TILE_LEN_BITS: u32 = 24;
const TILE_LEN_MASK: u64 = (1u64 << TILE_LEN_BITS) - 1;
const TILE_CHUNK_CAP: usize = 1 << 20; // 1M entries = 16 MiB per chunk (avoids 3x Vec doubling spikes)

impl TileEntry {
    #[inline]
    fn new(id: u64, off: u64, len: u32) -> Result<Self> {
        let len64 = len as u64;
        if len64 > TILE_LEN_MASK || off >= (1u64 << (64 - TILE_LEN_BITS)) {
            anyhow::bail!("tile entry out of packed range: off={off}, len={len}");
        }
        Ok(Self { id, off_len: (off << TILE_LEN_BITS) | len64 })
    }
    #[inline]
    fn off(self) -> usize {
        (self.off_len >> TILE_LEN_BITS) as usize
    }
    #[inline]
    fn len(self) -> usize {
        (self.off_len & TILE_LEN_MASK) as usize
    }
}

struct Scratch {
    out: BufWriter<File>,
    len: u64,
    /// Chunked tile index entries so growing past 100M+ tiles never triggers a 3x Vec reallocation spike.
    chunks: Vec<Vec<TileEntry>>,
    tile_count: u64,
    /// Exact compressed bytes -> (offset, length) in the scratch file, avoiding redundant writes
    /// and mmap page faults for millions of identical ocean/land/water/forest tiles.
    dedup: TileDedupMap,
    /// Fast pointer-keyed cache for `Arc<[u8]>` tiles shared by thread-local pre-MLT caches
    /// (avoids re-hashing and memcmp for tens of millions of repeated ocean/land tiles).
    ptr_dedup: PtrDedupMap,
    dedup_hits: u64,
}

impl Scratch {
    #[inline]
    fn push_tile(&mut self, id: u64, off: u64, len: u32) -> Result<()> {
        let entry = TileEntry::new(id, off, len)?;
        if self.chunks.last().is_none_or(|c| c.len() >= TILE_CHUNK_CAP) {
            self.chunks.push(Vec::with_capacity(TILE_CHUNK_CAP.min(1024).max(if self.chunks.is_empty() { 1024 } else { TILE_CHUNK_CAP })));
        }
        self.chunks.last_mut().unwrap().push(entry);
        self.tile_count += 1;
        Ok(())
    }
}

impl FaceWriters {
    /// Backwards-compatible constructor for vector MLT bundles.
    pub fn new(dir: &Path, scratch: &Path, min: u8, max: u8, attribution: &str) -> Result<FaceWriters> {
        Self::with_spec(dir, scratch, BundleSpec::vector_mlt(min, max, attribution))
    }

    /// Create face writers for any EqualTiles bundle specification (vector, imagery, or DEM).
    pub fn with_spec(dir: &Path, scratch: &Path, spec: BundleSpec) -> Result<FaceWriters> {
        std::fs::create_dir_all(dir)?;
        std::fs::create_dir_all(scratch)?;
        Ok(FaceWriters { dir: dir.to_path_buf(), scratch: scratch.to_path_buf(), spec, open: BTreeMap::new(), xyz: None })
    }

    /// One archive of XYZ tiles at `path` (z, x, y with the row from the top), for a projection of
    /// one face: no index.json, no HEALPix metadata.
    pub fn xyz(path: &Path, scratch: &Path, spec: BundleSpec) -> Result<FaceWriters> {
        let file = path.file_name().context("an archive's path ends in its file name")?.to_string_lossy().into_owned();
        let dir = match path.parent() {
            Some(d) if !d.as_os_str().is_empty() => d,
            _ => Path::new("."),
        };
        let mut w = Self::with_spec(dir, scratch, spec)?;
        w.xyz = Some(file);
        Ok(w)
    }

    fn file_name(&self, face: u8) -> String {
        match &self.xyz {
            Some(f) => f.clone(),
            None => format!("face{face}.pmtiles"),
        }
    }

    /// The archive's metadata.
    pub fn metadata(&self, face: u8) -> Value {
        self.metadata_of(face, (self.spec.min_order, self.spec.max_order))
    }

    fn metadata_of(&self, face: u8, (min, max): (u8, u8)) -> Value {
        let mut meta = Map::new();
        let name = match &self.xyz {
            Some(f) => f.strip_suffix(".pmtiles").unwrap_or(f).to_string(),
            None => format!("{} face {face}", self.spec.name),
        };
        meta.insert("name".into(), json!(name));
        meta.insert("format".into(), json!(self.spec.kind.format_str()));
        meta.insert("attribution".into(), json!(self.spec.attribution));
        meta.insert("minzoom".into(), json!(min));
        meta.insert("maxzoom".into(), json!(max));
        let healpix = |size: (&str, Value)| {
            let mut h = json!({"scheme": "healpix-face", "face": face, "z": "Norder", "x": "ix", "y": "iy", "tileY": "up"});
            h[size.0] = size.1;
            if let Some(e) = &self.spec.authalic {
                for (k, v) in e.json(self.spec.equaltiles) {
                    h[k] = v;
                }
            }
            h
        };
        match &self.spec.kind {
            TileKind::VectorMlt { layers, extent } => {
                let vlayers: Vec<_> = layers.iter().map(|l| json!({"id": l, "fields": {}, "minzoom": min, "maxzoom": max})).collect();
                meta.insert("type".into(), json!("overlay"));
                meta.insert("vector_layers".into(), Value::Array(vlayers));
                meta.insert("compression".into(), json!("gzip"));
                if self.xyz.is_none() {
                    meta.insert("healpix".into(), healpix(("extent", json!(extent))));
                }
            }
            TileKind::Imagery { tile_size, .. } => {
                meta.insert("type".into(), json!("baselayer"));
                if self.xyz.is_none() {
                    meta.insert("healpix".into(), healpix((self.spec.equaltiles.width_key, json!(tile_size))));
                }
            }
            TileKind::Dem { encoding, tile_size, .. } => {
                meta.insert("type".into(), json!("baselayer"));
                meta.insert("encoding".into(), json!(encoding.as_str()));
                if self.xyz.is_none() {
                    meta.insert("healpix".into(), healpix((self.spec.equaltiles.width_key, json!(tile_size))));
                }
            }
            TileKind::Hpxd { options, tile_size } => {
                meta.insert("type".into(), json!("baselayer"));
                meta.insert("encoding".into(), json!(options.version.as_str()));
                meta.insert("healpix".into(), healpix((self.spec.equaltiles.width_key, json!(tile_size))));
            }
        }
        Value::Object(meta)
    }

    fn scratch_path(&self, face: u8) -> std::path::PathBuf {
        self.scratch.join(format!("face{face}-{}.tiles", std::process::id()))
    }

    /// Compute a tile's PMTiles Hilbert ID on a worker thread so the single writer thread does not
    /// have to compute it for 138M+ tiles.
    pub fn tile_id(z: u8, x: u32, y: u32) -> Result<u64> {
        Ok(TileId::from(TileCoord::new(z, x, y)?).value())
    }

    /// Add a tile of a face: z = Norder, x = ix, y = iy.
    pub fn add(&mut self, face: u8, z: u8, x: u32, y: u32, data: &[u8]) -> Result<()> {
        let id = Self::tile_id(z, x, y)?;
        self.add_inner(face, id, z, x, y, None, data)
    }

    /// Add a tile with a precomputed `id` from [`Self::tile_id`].
    pub fn add_with_id(&mut self, face: u8, id: u64, z: u8, x: u32, y: u32, data: &[u8]) -> Result<()> {
        self.add_inner(face, id, z, x, y, None, data)
    }

    /// Add a tile backed by a long-lived `Arc<[u8]>` whose address `ptr_key` stays valid until
    /// `finish()`, allowing an O(1) pointer-keyed dedup hit before hashing bytes.
    pub fn add_shared(&mut self, face: u8, id: u64, z: u8, x: u32, y: u32, ptr_key: usize, data: &[u8]) -> Result<()> {
        self.add_inner(face, id, z, x, y, Some(ptr_key), data)
    }

    fn add_inner(&mut self, face: u8, id: u64, _z: u8, _x: u32, _y: u32, ptr_key: Option<usize>, data: &[u8]) -> Result<()> {
        use std::io::Write;
        if !self.open.contains_key(&face) {
            let out = BufWriter::with_capacity(4 << 20, File::create(self.scratch_path(face))?);
            self.open.insert(face, Scratch { out, len: 0, chunks: vec![], tile_count: 0, dedup: TileDedupMap::default(), ptr_dedup: PtrDedupMap::default(), dedup_hits: 0 });
        }
        let s = self.open.get_mut(&face).unwrap();
        if let Some(pk) = ptr_key
            && let Some(&(off, len)) = s.ptr_dedup.get(&pk)
        {
            s.push_tile(id, off, len)?;
            s.dedup_hits += 1;
            return Ok(());
        }
        if data.len() <= SCRATCH_DEDUP_MAX_BYTES {
            if let Some(&(off, len)) = s.dedup.get(data) {
                if let Some(pk) = ptr_key
                    && s.ptr_dedup.len() < SCRATCH_DEDUP_MAX_ENTRIES
                {
                    s.ptr_dedup.insert(pk, (off, len));
                }
                s.push_tile(id, off, len)?;
                s.dedup_hits += 1;
                return Ok(());
            }
            let off = s.len;
            let len = data.len() as u32;
            s.out.write_all(data)?;
            s.push_tile(id, off, len)?;
            s.len += len as u64;
            if s.dedup.len() < SCRATCH_DEDUP_MAX_ENTRIES {
                s.dedup.insert(data.into(), (off, len));
            }
            if let Some(pk) = ptr_key
                && s.ptr_dedup.len() < SCRATCH_DEDUP_MAX_ENTRIES
            {
                s.ptr_dedup.insert(pk, (off, len));
            }
            return Ok(());
        }
        s.out.write_all(data)?;
        s.push_tile(id, s.len, data.len() as u32)?;
        s.len += data.len() as u64;
        Ok(())
    }

    /// Add tiles with the bytes of the one added last to `face`, by their ids from
    /// [`Self::tile_id`].
    pub fn add_same(&mut self, face: u8, ids: impl IntoIterator<Item = u64>) -> Result<()> {
        let s = self.open.get_mut(&face).context("no tile to repeat")?;
        let last = s.chunks.last().and_then(|c| c.last()).context("no tile to repeat")?;
        let (off, len) = (last.off() as u64, last.len() as u32);
        for id in ids {
            s.push_tile(id, off, len)?;
            s.dedup_hits += 1;
        }
        Ok(())
    }

    /// Number of tiles deduplicated in the scratch file across all faces so far.
    pub fn scratch_dedup_hits(&self) -> u64 {
        self.open.values().map(|s| s.dedup_hits).sum()
    }

    /// An archive of tiles from zoom `min` to zoom `max`.
    fn create(&self, face: u8, (min, max): (u8, u8)) -> Result<PmTilesStreamWriter<BufWriter<Behind>, CallerKey<u128>>> {
        let path = self.dir.join(self.file_name(face));
        let mut writer = PmTilesWriter::new(self.spec.kind.tile_type()).min_zoom(min).max_zoom(max).center_zoom(min).metadata(self.metadata_of(face, (min, max)).to_string());
        if self.xyz.is_some() {
            let mut default_cz = min;
            if let Some([min_lon, min_lat, max_lon, max_lat]) = self.spec.bounds {
                let min_lon = min_lon.clamp(-180.0, 180.0);
                let max_lon = max_lon.clamp(-180.0, 180.0);
                let min_lat = min_lat.clamp(-85.05112878, 85.05112878);
                let max_lat = max_lat.clamp(-85.05112878, 85.05112878);
                let span = (max_lon - min_lon).abs().max((max_lat - min_lat).abs()).max(1e-6);
                default_cz = ((360.0 / span).log2().floor().max(0.0) as u8).clamp(min, max);
                writer = writer.bounds(min_lon, min_lat, max_lon, max_lat).center((min_lon + max_lon) * 0.5, (min_lat + max_lat) * 0.5).center_zoom(default_cz);
            }
            if let Some((lon, lat, cz)) = self.spec.center {
                writer = writer.center(lon.clamp(-180.0, 180.0), lat.clamp(-85.05112878, 85.05112878)).center_zoom(cz.unwrap_or(default_cz).clamp(min, max));
            }
        }
        if self.spec.kind.compression() != Compression::None {
            writer = writer.precompressed(self.spec.kind.compression());
        }
        Ok(writer.dedup_by_key().create(BufWriter::with_capacity(4 << 20, Behind::new(File::create(path)?)))?)
    }

    pub fn finish(mut self) -> Result<Vec<FaceSummary>> {
        let items: Vec<(u8, Scratch)> = std::mem::take(&mut self.open).into_iter().collect();
        let out: Vec<FaceSummary> = items
            .into_par_iter()
            .map(|(face, mut s)| -> Result<FaceSummary> {
                use std::io::Write;
                s.out.flush()?;
                drop(s.out);
                drop(s.dedup);
                drop(s.ptr_dedup);
                let path = self.scratch_path(face);
                // Safety: our own scratch file, complete and not changed while mapped.
                let map = unsafe { memmap2::Mmap::map(&File::open(&path)?)? };
                s.chunks.par_iter_mut().for_each(|c| c.sort_unstable_by_key(|e| e.id));
                let apart = uniform_last_zoom(&s.chunks, &map)?;
                let w = self.create(face, zooms_held(&s.chunks)?.unwrap_or((self.spec.min_order, self.spec.max_order)))?;
                // Three steps at once, each in the order of the tiles: this thread puts the tiles in
                // order and hashes their contents, one adds them to the archive, one writes it. (The
                // others use no thread of Rayon, which may have none left.)
                std::thread::scope(|sc| -> Result<()> {
                    let (tx, rx) = std::sync::mpsc::sync_channel::<(Vec<TileEntry>, Vec<u128>)>(2);
                    let data = &map;
                    let adder = sc.spawn(move || -> Result<()> {
                        let mut w = w;
                        for (batch, keys) in rx {
                            for (e, key) in batch.iter().zip(keys) {
                                w.add_tile(TileCoord::from(TileId::new(e.id)?), &data[e.off()..e.off() + e.len()], (Some(e.id) != apart).then_some(key))?;
                            }
                        }
                        Ok(w.finalize()?)
                    });
                    let mut keys = ContentKeys::new();
                    let mut batch: Vec<TileEntry> = Vec::with_capacity(KEYED_AT_ONCE);
                    // Whether the tiles are still taken: no longer after an error, which the thread returns.
                    let mut write = |batch: &mut Vec<TileEntry>| -> bool {
                        let keys = keys.of(batch, &map);
                        tx.send((std::mem::replace(batch, Vec::with_capacity(KEYED_AT_ONCE)), keys)).is_ok()
                    };
                    let mut add = |e: TileEntry| -> bool {
                        batch.push(e);
                        batch.len() < KEYED_AT_ONCE || write(&mut batch)
                    };
                    if s.chunks.len() == 1 {
                        s.chunks[0].iter().all(|&e| add(e));
                    } else if s.chunks.len() > 1 {
                        use std::cmp::Reverse;
                        use std::collections::BinaryHeap;
                        let mut pos = vec![0usize; s.chunks.len()];
                        let mut heap: BinaryHeap<(Reverse<u64>, usize)> = BinaryHeap::with_capacity(s.chunks.len());
                        for (ci, c) in s.chunks.iter().enumerate() {
                            if !c.is_empty() {
                                heap.push((Reverse(c[0].id), ci));
                            }
                        }
                        while let Some((_, ci)) = heap.pop() {
                            let e = s.chunks[ci][pos[ci]];
                            pos[ci] += 1;
                            if pos[ci] < s.chunks[ci].len() {
                                heap.push((Reverse(s.chunks[ci][pos[ci]].id), ci));
                            } else {
                                // Free each chunk as soon as it is drained.
                                s.chunks[ci] = Vec::new();
                            }
                            if !add(e) {
                                break;
                            }
                        }
                    }
                    write(&mut batch);
                    drop(tx);
                    adder.join().unwrap_or_else(|e| std::panic::resume_unwind(e))
                })?;
                drop(map);
                std::fs::remove_file(&path)?;
                let file = self.file_name(face);
                let out_path = self.dir.join(&file);
                patch_empty_leaf_offset(&out_path)?;
                let bytes = std::fs::metadata(&out_path)?.len();
                Ok(FaceSummary { face, file, tiles: s.tile_count, bytes })
            })
            .collect::<Result<_>>()?;
        Ok(out)
    }
}

/// Tiles whose content is hashed at once, on all threads.
const KEYED_AT_ONCE: usize = 1 << 16;

/// The hashes of tiles' contents, by which the archive holds alike ones once. Most tiles share
/// theirs with others (the sea, a wood) and with them the place in the scratch file: the hashes of
/// the last places seen are kept, as many as there are slots.
struct ContentKeys {
    slots: Vec<(u64, u128)>,
}

impl ContentKeys {
    const SLOTS: usize = 1 << 16;

    fn new() -> Self {
        Self { slots: vec![(u64::MAX, 0); Self::SLOTS] }
    }

    /// The hash of each tile's content.
    fn of(&mut self, tiles: &[TileEntry], data: &[u8]) -> Vec<u128> {
        let slot = |off: usize| (off as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15) as usize >> (usize::BITS - Self::SLOTS.ilog2());
        // Those not kept, each place once as long as its slot is not taken by another.
        let mut keys = vec![0; tiles.len()];
        let mut from: Vec<u32> = vec![u32::MAX; tiles.len()];
        let mut new: Vec<TileEntry> = vec![];
        let mut asked: Vec<(u64, u32)> = vec![(u64::MAX, 0); Self::SLOTS];
        for (i, e) in tiles.iter().enumerate() {
            let (off, at) = (e.off() as u64, slot(e.off()));
            if self.slots[at].0 == off {
                keys[i] = self.slots[at].1;
            } else {
                if asked[at].0 != off {
                    asked[at] = (off, new.len() as u32);
                    new.push(*e);
                }
                from[i] = asked[at].1;
            }
        }
        let hashed: Vec<u128> = new.par_iter().map(|e| XxHash3_128::oneshot(&data[e.off()..e.off() + e.len()])).collect();
        for (e, key) in new.iter().zip(&hashed) {
            self.slots[slot(e.off())] = (e.off() as u64, *key);
        }
        for (key, from) in keys.iter_mut().zip(from) {
            if from != u32::MAX {
                *key = hashed[from as usize];
            }
        }
        keys
    }
}

/// The lowest and the highest zoom that hold tiles, of sorted chunks. They may be fewer than were
/// asked for, and `go-pmtiles verify` wants the header to say those there are.
fn zooms_held(chunks: &[Vec<TileEntry>]) -> Result<Option<(u8, u8)>> {
    let zoom = |id: u64| -> Result<u8> { Ok(TileCoord::from(TileId::new(id)?).z()) };
    let first = chunks.iter().filter_map(|c| c.first()).map(|e| e.id).min();
    let last = chunks.iter().filter_map(|c| c.last()).map(|e| e.id).max();
    first.zip(last).map(|(a, b)| Ok((zoom(a)?, zoom(b)?))).transpose()
}

/// The first tile of the last zoom, if every tile of that zoom is the same and there are lower
/// zooms. Such tiles may join the run of the zoom below, which the PMTiles specification allows
/// but `go-pmtiles verify` (1.30) does not: it takes the zoom of the last entry's first tile for
/// the archive's highest. Written without a key that tile starts an entry of its own, at the cost
/// of storing its bytes once more.
fn uniform_last_zoom(chunks: &[Vec<TileEntry>], data: &[u8]) -> Result<Option<u64>> {
    let Some(last) = chunks.iter().filter_map(|c| c.last()).max_by_key(|e| e.id) else { return Ok(None) };
    let zoom = TileCoord::from(TileId::new(last.id)?).z();
    let start = FaceWriters::tile_id(zoom, 0, 0)?;
    let bytes = |e: &TileEntry| &data[e.off()..e.off() + e.len()];
    let (mut first, mut lower) = (u64::MAX, false);
    for c in chunks {
        let at = c.partition_point(|e| e.id < start);
        lower |= at > 0;
        let same = |e: &TileEntry| e.off_len == last.off_len || bytes(e) == bytes(last);
        if !c[at..].iter().all(same) {
            return Ok(None);
        }
        first = first.min(c.get(at).map_or(u64::MAX, |e| e.id));
    }
    Ok(lower.then_some(first))
}

/// Work around `pmtiles 0.28` leaving `leaf_directories_offset = 0` when there are no leaf
/// directories (`leaf_directories_length == 0`), which fails strict `go-pmtiles verify`.
fn patch_empty_leaf_offset(path: &Path) -> Result<()> {
    use std::io::{Read, Seek, SeekFrom, Write};
    let mut f = std::fs::OpenOptions::new().read(true).write(true).open(path)?;
    let mut hdr = [0u8; 72];
    if f.read_exact(&mut hdr).is_err() || &hdr[0..7] != b"PMTiles" || hdr[7] != 3 {
        return Ok(());
    }
    let meta_off = u64::from_le_bytes(hdr[24..32].try_into().unwrap());
    let meta_len = u64::from_le_bytes(hdr[32..40].try_into().unwrap());
    let leaf_off = u64::from_le_bytes(hdr[40..48].try_into().unwrap());
    let leaf_len = u64::from_le_bytes(hdr[48..56].try_into().unwrap());
    let data_off = u64::from_le_bytes(hdr[56..64].try_into().unwrap());
    let data_len = u64::from_le_bytes(hdr[64..72].try_into().unwrap());
    if leaf_len == 0 && leaf_off == 0 {
        let patched = (meta_off + meta_len).max(data_off + data_len).max(127);
        f.seek(SeekFrom::Start(40))?;
        f.write_all(&patched.to_le_bytes())?;
        f.flush()?;
    }
    Ok(())
}

impl Drop for FaceWriters {
    fn drop(&mut self) {
        // Left unfinished (on an error): take the scratch files away.
        for face in self.open.keys().copied().collect::<Vec<_>>() {
            let _ = std::fs::remove_file(self.scratch_path(face));
        }
    }
}

/// The catalog next to the archives (vector MLT shorthand).
pub fn write_index(dir: &Path, faces: &[FaceSummary], min: u8, max: u8, source: &str, attribution: &str) -> Result<()> {
    write_index_with_spec(dir, faces, &BundleSpec::vector_mlt(min, max, attribution), source)
}

/// The catalog next to the archives for any EqualTiles bundle specification.
pub fn write_index_with_spec(dir: &Path, faces: &[FaceSummary], spec: &BundleSpec, source: &str) -> Result<()> {
    std::fs::write(dir.join("index.json"), catalog(faces, spec, source)?.to_string())?;
    Ok(())
}

fn catalog(faces: &[FaceSummary], spec: &BundleSpec, source: &str) -> Result<Value> {
    let made = std::process::Command::new("date").args(["-u", "+%Y-%m-%dT%H:%M:%S.000Z"]).output()?.stdout;
    let mut index = Map::new();
    index.insert("made".into(), json!(String::from_utf8_lossy(&made).trim()));
    index.insert("source".into(), json!(source));
    index.insert("attribution".into(), json!(spec.attribution));
    // The SPEC knows vector tiles by there being no kind: readers skip a kind they do not know.
    if let Some(kind) = spec.equaltiles.kind(&spec.kind) {
        index.insert("kind".into(), json!(kind));
    }
    index.insert("format".into(), json!(spec.kind.format_str()));
    index.insert("minOrder".into(), json!(spec.min_order));
    index.insert("maxOrder".into(), json!(spec.max_order));
    if spec.order_step > 1 {
        index.insert("levels".into(), json!({ "step": spec.order_step }));
    }
    if let Some(e) = &spec.authalic {
        for (k, v) in e.json(spec.equaltiles) {
            index.insert(k, v);
        }
    }
    match &spec.kind {
        TileKind::VectorMlt { layers, extent } => {
            index.insert("layers".into(), json!(layers));
            index.insert("extent".into(), json!(extent));
        }
        TileKind::Imagery { tile_size, .. } => {
            index.insert(spec.equaltiles.width_key.into(), json!(tile_size));
        }
        TileKind::Dem { encoding, tile_size, .. } => {
            index.insert(spec.equaltiles.width_key.into(), json!(tile_size));
            index.insert("encoding".into(), json!(encoding.as_str()));
        }
        // HPXD.md section 4.
        TileKind::Hpxd { options, tile_size } => {
            index.insert(spec.equaltiles.width_key.into(), json!(tile_size));
            index.insert("encoding".into(), json!(options.version.as_str()));
            index.insert("rootOrder".into(), json!(spec.min_order));
            index.insert("orderStep".into(), json!(options.gap));
            index.insert("tol".into(), json!(options.tolerance));
            let units: Map<_, _> = (spec.min_order..=spec.max_order).step_by(options.gap.into()).map(|k| (k.to_string(), json!(options.step_m()))).collect();
            index.insert("units".into(), Value::Object(units));
        }
    }
    index.insert("faces".into(), json!(faces.iter().map(|f| json!({"face": f.face, "file": f.file, "tiles": f.tiles, "bytes": f.bytes})).collect::<Vec<_>>()));
    index.insert("tiles".into(), json!(faces.iter().map(|f| f.tiles).sum::<u64>()));
    index.insert("bytes".into(), json!(faces.iter().map(|f| f.bytes).sum::<u64>()));
    Ok(Value::Object(index))
}
