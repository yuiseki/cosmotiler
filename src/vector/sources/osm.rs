//! Read an .osm.pbf into features in longitude/latitude.
//!
//! Two passes, each decoding the file's blocks in parallel: the first finds the multipolygon
//! relations that are areas and the ways they use; the second writes node locations to a store on
//! disk and turns ways into tile pieces as it reads them. Kept in memory: the pieces, the ways of
//! those relations and the coastlines (as coordinates), and the properties.

use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::io::{BufReader, BufWriter, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, SyncSender, sync_channel};
use std::time::{Duration, Instant};

use anyhow::{Result, bail};
use osmpbf::{Blob, BlobReader, BlobType, ByteOffset, PrimitiveBlock, RelMemberType};
use rayon::prelude::*;

use crate::members::{CoastStore, CoastWriter, MemberStore, MemberWriter};
use crate::nodes::{EncodedNodeBlock, NodeStore};
use crate::schema::{Draw, Drawn, Made, Member, Props, PropsInterner, PropsTable, Schema, Shape, Tags};
use crate::spill::Spill;
use crate::tiler::Piece;
pub use crate::vector::geom::{Feature, Geom, Polygon, assemble, assemble_closed, assemble_open, contains, group_rings};
use crate::vector::geom::{Pt, Rect, clip_polygon_with_tol, signed_area};
use crate::vector::geom::{area_m2, area_world, bbox_area_world, centroid, centroid_if_convex, length_world, point_on_surface};

#[derive(Debug, Default)]
pub struct Timings {
    pub pass1_relations: Duration,
    pub pass1_seek: Duration,
    pub pass1_decode: Duration,
    pub pass2_read_decode: Duration,
    pub pass2_nodes_extract: Duration,
    pub pass2_nodes_write: Duration,
    pub pass2_ways_cut: Duration,
    pub pass2_ways_spill: Duration,
    pub late_assemble: Duration,
    pub late_cut: Duration,
    pub late_spill: Duration,
    /// Opening the node, coastline and member stores before pass 2.
    pub pass2_setup: Duration,
    /// Freeing each batch's decoded blocks and node lists at the end of a pass-2 step.
    pub pass2_free: Duration,
    /// After pass 2: closing the node store and writing the member ways' index.
    pub pass2_finish: Duration,
    /// Freeing the relations and member ways after they are cut.
    pub late_free: Duration,
    /// Turning the interned properties into the table the tiles refer to.
    pub props_table: Duration,
    /// Thread-time breakdown inside `pass2_ways_cut`.
    pub pass2_ways_lookup_thread: Duration,
    pub pass2_ways_classify_thread: Duration,
    pub pass2_ways_cut_geom_thread: Duration,
}

#[derive(Debug, Default)]
pub struct Stats {
    pub nodes: u64,
    pub ways: u64,
    pub relations: u64,
    pub broken_relations: u64,
    pub coastlines: u64,
    /// Ends of coastlines left inside the box of land (after joining small gaps): taken out to its
    /// edge, which can be wrong. Extract with bounds (`osmium extract --set-bounds`) to cut away
    /// coastlines from beyond the extract's area.
    pub coast_ends_inside: u64,
    /// Polygons cut at face edges into several faces.
    pub across_faces: u64,
    pub missing_nodes: u64,
    pub features: u64,
    /// Bounding box from the PBF header (`osmium extract --set-bounds`, Geofabrik), if present.
    pub header_bounds: Option<Rect>,
    pub timings: Timings,
}

struct Relation {
    id: i64,
    /// Its tags, to classify it again once its area is known.
    tags: Vec<(Box<str>, Box<str>)>,
    outer: Vec<i64>,
    inner: Vec<i64>,
}

/// A node kept until the ways are read (see `Schema::waits_for_ways`).
struct WaitingNode {
    id: i64,
    at: Pt,
    tags: Vec<(Box<str>, Box<str>)>,
}

/// Spills Pass-1 multipolygon [`Relation`]s to a temporary file in `cache` as Pass 1 streams
/// through relation blocks (never holding all 7M+ relations in RAM at once), freeing RAM for
/// `nodes.bin` page cache, then streams them back in bounded chunks after Pass 2 finishes.
struct RelStore {
    path: PathBuf,
    count: usize,
}

struct RelWriter {
    path: PathBuf,
    w: BufWriter<File>,
    count: usize,
}

impl RelWriter {
    fn create(cache: &Path) -> Result<Self> {
        static N: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let n = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        std::fs::create_dir_all(cache)?;
        let path = cache.join(format!("rels-{}-{n}.bin", std::process::id()));
        let w = BufWriter::with_capacity(1 << 20, File::create(&path)?);
        Ok(RelWriter { path, w, count: 0 })
    }

    fn append(&mut self, rels: &[Relation]) -> Result<()> {
        for r in rels {
            self.w.write_all(&r.id.to_le_bytes())?;
            self.w.write_all(&(r.tags.len() as u32).to_le_bytes())?;
            for (k, v) in &r.tags {
                self.w.write_all(&(k.len() as u32).to_le_bytes())?;
                self.w.write_all(k.as_bytes())?;
                self.w.write_all(&(v.len() as u32).to_le_bytes())?;
                self.w.write_all(v.as_bytes())?;
            }
            self.w.write_all(&(r.outer.len() as u32).to_le_bytes())?;
            for &id in &r.outer {
                self.w.write_all(&id.to_le_bytes())?;
            }
            self.w.write_all(&(r.inner.len() as u32).to_le_bytes())?;
            for &id in &r.inner {
                self.w.write_all(&id.to_le_bytes())?;
            }
            self.count += 1;
        }
        Ok(())
    }

    fn finish(mut self) -> Result<RelStore> {
        self.w.flush()?;
        if let Ok(file) = self.w.into_inner() {
            advise_dontneed_prefix(&file, 0);
        }
        Ok(RelStore { path: self.path, count: self.count })
    }
}

impl RelStore {
    #[cfg(test)]
    fn write(cache: &Path, rels: &[Relation]) -> Result<Self> {
        let mut w = RelWriter::create(cache)?;
        w.append(rels)?;
        w.finish()
    }

    fn len(&self) -> usize {
        self.count
    }

    fn read_chunks(&self, chunk_size: usize, mut f: impl FnMut(Vec<Relation>) -> Result<()>) -> Result<()> {
        if self.count == 0 {
            return Ok(());
        }
        let mut r = BufReader::with_capacity(1 << 20, File::open(&self.path)?);
        let read_u32 = |r: &mut BufReader<File>| -> Result<u32> {
            let mut b = [0u8; 4];
            r.read_exact(&mut b)?;
            Ok(u32::from_le_bytes(b))
        };
        let read_i64 = |r: &mut BufReader<File>| -> Result<i64> {
            let mut b = [0u8; 8];
            r.read_exact(&mut b)?;
            Ok(i64::from_le_bytes(b))
        };
        let mut str_buf = Vec::new();
        let mut read_str = |r: &mut BufReader<File>| -> Result<Box<str>> {
            let len = read_u32(r)? as usize;
            str_buf.resize(len, 0);
            r.read_exact(&mut str_buf)?;
            Ok(std::str::from_utf8(&str_buf)?.into())
        };
        let mut remaining = self.count;
        while remaining > 0 {
            let take = remaining.min(chunk_size);
            let mut chunk = Vec::with_capacity(take);
            for _ in 0..take {
                let id = read_i64(&mut r)?;
                let ntags = read_u32(&mut r)? as usize;
                let mut tags = Vec::with_capacity(ntags);
                for _ in 0..ntags {
                    let k = read_str(&mut r)?;
                    let v = read_str(&mut r)?;
                    tags.push((k, v));
                }
                let nouter = read_u32(&mut r)? as usize;
                let mut outer = Vec::with_capacity(nouter);
                for _ in 0..nouter {
                    outer.push(read_i64(&mut r)?);
                }
                let ninner = read_u32(&mut r)? as usize;
                let mut inner = Vec::with_capacity(ninner);
                for _ in 0..ninner {
                    inner.push(read_i64(&mut r)?);
                }
                chunk.push(Relation { id, tags, outer, inner });
            }
            remaining -= take;
            f(chunk)?;
        }
        Ok(())
    }
}

impl Drop for RelStore {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

/// The geometry a feature drawn `draw` has, from a way's line `pts` and, if it is closed, its
/// polygon `polys`.
fn drawn(draw: Draw, pts: &[Pt], polys: &[Polygon]) -> Geom {
    match draw {
        Draw::Point => Geom::Point(pts[0]),
        // The schema's own lines are drawn by `draw_into`.
        Draw::Line | Draw::KeptLines => Geom::Line(pts.to_vec()),
        Draw::Polygon => Geom::Area(polys.to_vec()),
        Draw::Centroid => Geom::Point(centroid(polys)),
        Draw::CentroidIfConvex => Geom::Point(centroid_if_convex(polys)),
        Draw::PointOnSurface => Geom::Point(point_on_surface(polys)),
    }
}

/// The features `made` of an object of this id are, into `fs`: each as it is [`drawn`], and the
/// lines the schema keeps for the object ([`Draw::KeptLines`]) as one.
fn draw_into(schema: &dyn Schema, id: i64, made: Made, pts: &[Pt], polys: &[Polygon], fs: &mut Vec<Feature>) {
    for (class, draw) in made {
        if draw == Draw::KeptLines {
            let lines = schema.kept_lines(id).unwrap_or_default().iter().cloned().map(Geom::Line).collect();
            fs.extend(crate::vector::geom::one_of(lines).into_iter().map(|geom| Feature { class: class.clone(), geom }));
        } else {
            fs.push(Feature { geom: drawn(draw, pts, polys), class });
        }
    }
}

fn tags_of<'a>(it: impl Iterator<Item = (&'a str, &'a str)>) -> Vec<(&'a str, &'a str)> {
    it.collect()
}

/// Blocks decoded at once: each is up to tens of MB once decoded, so this bounds part of the
/// memory of the read. 32 blocks still saturates 16+ Rayon workers while halving in-flight RAM.
const BATCH: usize = 32;
/// Ways of a block whose nodes are asked of the disk at once: enough that it always has something
/// to read, and few enough that they are still in the processor's cache when they are drawn.
const WAYS_AT_ONCE: usize = 1024;

#[cfg(target_os = "linux")]
fn advise_dontneed_prefix(f: &File, len: i64) {
    use std::os::unix::io::AsRawFd;
    const POSIX_FADV_DONTNEED: i32 = 4;
    unsafe extern "C" {
        fn posix_fadvise(fd: i32, offset: i64, len: i64, advice: i32) -> i32;
    }
    unsafe {
        let _ = posix_fadvise(f.as_raw_fd(), 0, len, POSIX_FADV_DONTNEED);
    }
}

#[cfg(not(target_os = "linux"))]
fn advise_dontneed_prefix(_f: &File, _len: i64) {}

/// Parse a PBF `BlobHeader` protobuf slice, returning `(is_osm_data, datasize)` if valid.
fn parse_blob_header(buf: &[u8]) -> Option<(bool, u64)> {
    let mut i = 0usize;
    let mut blob_type: Option<&[u8]> = None;
    let mut datasize: Option<u64> = None;
    let read_varint = |buf: &[u8], i: &mut usize| -> Option<u64> {
        let (mut v, mut shift) = (0u64, 0u32);
        loop {
            let b = *buf.get(*i)?;
            *i += 1;
            v |= ((b & 0x7f) as u64) << shift;
            if b & 0x80 == 0 {
                return Some(v);
            }
            shift += 7;
            if shift >= 64 {
                return None;
            }
        }
    };
    while i < buf.len() {
        let tag = read_varint(buf, &mut i)?;
        let field = tag >> 3;
        let wire = tag & 7;
        match (field, wire) {
            (1, 2) => {
                let len = read_varint(buf, &mut i)? as usize;
                blob_type = Some(buf.get(i..i + len)?);
                i += len;
            }
            (2, 2) => {
                let len = read_varint(buf, &mut i)? as usize;
                buf.get(i..i + len)?;
                i += len;
            }
            (3, 0) => {
                datasize = Some(read_varint(buf, &mut i)?);
            }
            _ => return None,
        }
    }
    let bt = blob_type?;
    let ds = datasize?;
    if ds == 0 || ds > 32 * 1024 * 1024 {
        return None;
    }
    match bt {
        b"OSMData" => Some((true, ds)),
        b"OSMHeader" => Some((false, ds)),
        _ => None,
    }
}

/// Check whether `pos` in `file` starts a valid PBF `BlobHeader`, returning `(is_osm_data, next_pos)`.
fn valid_blob_at(file: &mut File, pos: u64, file_len: u64) -> Result<Option<(bool, u64)>> {
    if pos + 4 > file_len {
        return Ok(None);
    }
    file.seek(SeekFrom::Start(pos))?;
    let mut len_buf = [0u8; 4];
    file.read_exact(&mut len_buf)?;
    let hlen = u32::from_be_bytes(len_buf) as usize;
    if !(11..=64 * 1024).contains(&hlen) || pos + 4 + hlen as u64 > file_len {
        return Ok(None);
    }
    let mut hbuf = vec![0u8; hlen];
    file.read_exact(&mut hbuf)?;
    let Some((is_data, ds)) = parse_blob_header(&hbuf) else {
        return Ok(None);
    };
    let next = pos + 4 + hlen as u64 + ds;
    if next > file_len {
        return Ok(None);
    }
    Ok(Some((is_data, next)))
}

/// Find the first valid `OSMData` blob boundary at or after `start` (within `[start, end)`).
fn sync_osmdata_blob(file: &mut File, start: u64, end: u64, file_len: u64) -> Result<Option<u64>> {
    const NEEDLE: &[u8] = b"\x0a\x07OSMData";
    let mut pos = start;
    let mut buf = vec![0u8; 512 * 1024];
    while pos < end {
        let to_read = ((end - pos) as usize).min(buf.len());
        if to_read < 4 + NEEDLE.len() {
            break;
        }
        file.seek(SeekFrom::Start(pos))?;
        file.read_exact(&mut buf[..to_read])?;
        let slice = &buf[..to_read];
        let mut idx = 4usize;
        while idx + NEEDLE.len() <= slice.len() {
            let Some(rel) = slice[idx..].windows(NEEDLE.len()).position(|w| w == NEEDLE) else {
                break;
            };
            let hit = idx + rel;
            let cand = pos + (hit - 4) as u64;
            if let Some((true, next)) = valid_blob_at(file, cand, file_len)? {
                // Double-verify: the next blob boundary must be EOF or another valid BlobHeader.
                if next == file_len || valid_blob_at(file, next, file_len)?.is_some() {
                    return Ok(Some(cand));
                }
            }
            idx = hit + 1;
        }
        // Advance with a small overlap so a header straddling a chunk boundary is never missed.
        if to_read < buf.len() {
            break;
        }
        pos += (to_read - 64) as u64;
    }
    Ok(None)
}

/// Linear header scan fallback (used for small files or final narrow window).
fn find_first_relation_offset_linear(path: &Path) -> Result<Option<ByteOffset>> {
    let mut reader = BlobReader::seekable_from_path(path)?;
    let mut offsets: Vec<ByteOffset> = vec![];
    while let Some(res) = reader.next_header_skip_blob() {
        let (header, off) = res?;
        if matches!(header.blob_type(), BlobType::OsmData)
            && let Some(off) = off
        {
            offsets.push(off);
        }
    }
    if offsets.is_empty() {
        return Ok(None);
    }
    let has_rels = |r: &mut BlobReader<BufReader<File>>, off: ByteOffset| -> Result<bool> {
        let blob = r.blob_from_offset(off)?;
        let blk = blob.to_primitiveblock()?;
        Ok(blk.groups().any(|g| g.relations().next().is_some()))
    };
    if has_rels(&mut reader, offsets[0])? {
        return Ok(Some(offsets[0]));
    }
    if !has_rels(&mut reader, *offsets.last().unwrap())? {
        if offsets.len() <= 64 {
            return Ok(Some(offsets[0]));
        }
        return Ok(None);
    }
    let (mut lo, mut hi) = (0usize, offsets.len() - 1);
    while lo < hi {
        let mid = lo + (hi - lo) / 2;
        if has_rels(&mut reader, offsets[mid])? {
            hi = mid;
        } else {
            lo = mid + 1;
        }
    }
    Ok(Some(offsets[lo]))
}

/// Byte-offset binary search over an OSM PBF file to find the first `OsmData` block containing
/// relations in O(log(file_size)) seeks instead of scanning all blob headers from byte 0.
fn find_first_relation_offset_fast(path: &Path, min_file_size: u64) -> Result<Option<ByteOffset>> {
    let file_len = std::fs::metadata(path)?.len();
    if file_len <= min_file_size {
        return find_first_relation_offset_linear(path);
    }
    let mut file = File::open(path)?;
    let mut reader = BlobReader::seekable_from_path(path)?;
    let has_rels = |r: &mut BlobReader<BufReader<File>>, off: u64| -> Result<bool> {
        let blob = r.blob_from_offset(ByteOffset(off))?;
        let blk = blob.to_primitiveblock()?;
        Ok(blk.groups().any(|g| g.relations().next().is_some()))
    };

    let Some(first_off) = sync_osmdata_blob(&mut file, 0, file_len, file_len)? else {
        return find_first_relation_offset_linear(path);
    };
    if has_rels(&mut reader, first_off)? {
        return Ok(Some(ByteOffset(first_off)));
    }

    // Locate the last OSMData blob by syncing near the tail and walking to EOF.
    let tail_start = file_len.saturating_sub(32 * 1024 * 1024).max(first_off);
    let Some(mut last_off) = sync_osmdata_blob(&mut file, tail_start, file_len, file_len)? else {
        return find_first_relation_offset_linear(path);
    };
    reader.seek(ByteOffset(last_off))?;
    while let Some(res) = reader.next_header_skip_blob() {
        let (header, off) = res?;
        if matches!(header.blob_type(), BlobType::OsmData)
            && let Some(off) = off
        {
            last_off = off.0;
        }
    }
    if !has_rels(&mut reader, last_off)? {
        return Ok(None);
    }

    // Binary search on byte offsets until the bracket [lo, hi] is <= 4 MiB.
    let (mut lo, mut hi) = (first_off, last_off);
    while hi.saturating_sub(lo) > 4 * 1024 * 1024 {
        let mid = lo + (hi - lo) / 2;
        let Some(off) = sync_osmdata_blob(&mut file, mid, hi, file_len)? else {
            break;
        };
        if off <= lo || off >= hi {
            break;
        }
        if has_rels(&mut reader, off)? {
            hi = off;
        } else {
            lo = off;
        }
    }

    // Narrow linear header scan across [lo, hi] (at most a few MiB) + binary search for exact blob.
    let mut offsets: Vec<ByteOffset> = vec![];
    reader.seek(ByteOffset(lo))?;
    while let Some(res) = reader.next_header_skip_blob() {
        let (header, off) = res?;
        let Some(off) = off else { continue };
        if matches!(header.blob_type(), BlobType::OsmData) {
            offsets.push(off);
        }
        if off.0 >= hi {
            break;
        }
    }
    if offsets.is_empty() {
        return find_first_relation_offset_linear(path);
    }
    let (mut a, mut b) = (0usize, offsets.len() - 1);
    while a < b {
        let m = a + (b - a) / 2;
        if has_rels(&mut reader, offsets[m].0)? {
            b = m;
        } else {
            a = m + 1;
        }
    }
    Ok(Some(offsets[a]))
}

/// Locate the first `OsmData` block that contains relations via byte-offset binary search
/// (falling back to linear header scan for files <= 64 MiB).
///
/// Standard OSM PBF files store elements in `nodes -> ways -> relations` order, so jumping straight
/// to the first relation block avoids scanning or decompressing >95% of a planet PBF during Pass 1.
/// Returns `Ok(None)` when the file has no relation blocks at all.
pub fn find_first_relation_offset(path: &Path) -> Result<Option<ByteOffset>> {
    find_first_relation_offset_fast(path, 64 * 1024 * 1024)
}

/// The file's data blocks, from `start` (or the beginning), in batches of [`BATCH`] decoded in
/// parallel, a batch ahead of the caller. Reading raw blobs from HDD runs on its own dedicated
/// I/O thread (1-batch channel, ~4 MB) and decompresses on a small dedicated 2-thread pool so the
/// HDD streams continuously without stealing the global Rayon compute pool.
fn read_ahead(path: &Path, start: Option<ByteOffset>) -> Result<Receiver<Result<Vec<PrimitiveBlock>>>> {
    let mut file = File::open(path)?;
    if let Some(s) = start {
        file.seek(SeekFrom::Start(s.0))?;
    }
    let advise_file = file.try_clone()?;
    let reader = BlobReader::new(BufReader::with_capacity(4 << 20, file));
    let (raw_tx, raw_rx) = sync_channel::<Result<(Vec<Blob>, u64)>>(1);
    std::thread::spawn(move || {
        let mut advise_file = advise_file;
        let mut batch: Vec<Blob> = Vec::with_capacity(BATCH);
        for blob in reader {
            match blob {
                Err(e) => {
                    let _ = raw_tx.send(Err(e.into()));
                    return;
                }
                Ok(b) if matches!(b.get_type(), BlobType::OsmData) => {
                    batch.push(b);
                    if batch.len() == BATCH {
                        let pos = advise_file.stream_position().unwrap_or(0);
                        let out = std::mem::replace(&mut batch, Vec::with_capacity(BATCH));
                        if raw_tx.send(Ok((out, pos))).is_err() {
                            return;
                        }
                    }
                }
                Ok(_) => {}
            }
        }
        if !batch.is_empty() {
            let pos = advise_file.stream_position().unwrap_or(0);
            let _ = raw_tx.send(Ok((batch, pos)));
        }
    });
    let advise_dec = File::open(path)?;
    let (tx, rx) = sync_channel(1);
    std::thread::spawn(move || {
        let pool = rayon::ThreadPoolBuilder::new().num_threads(2).build().ok();
        for item in raw_rx {
            match item {
                Err(e) => {
                    let _ = tx.send(Err(e));
                    return;
                }
                Ok((batch, pos)) => {
                    let do_dec = || batch.par_iter().map(|b| b.to_primitiveblock()).collect::<std::result::Result<Vec<_>, _>>().map_err(anyhow::Error::from);
                    let decoded = match &pool {
                        Some(p) => p.install(do_dec),
                        None => do_dec(),
                    };
                    let evict_to = pos.saturating_sub(8 << 20);
                    if evict_to > 0 {
                        advise_dontneed_prefix(&advise_dec, evict_to as i64);
                    }
                    if tx.send(decoded).is_err() {
                        return;
                    }
                }
            }
        }
    });
    Ok(rx)
}

/// Frees what it is given on a thread of its own, so the caller does not wait for large frees.
/// Dropping it waits for what is still queued.
struct Dropper<T: Send + 'static> {
    tx: Option<SyncSender<T>>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl<T: Send + 'static> Dropper<T> {
    fn new() -> Self {
        let (tx, rx) = sync_channel::<T>(1);
        let thread = std::thread::spawn(move || rx.into_iter().for_each(drop));
        Dropper { tx: Some(tx), thread: Some(thread) }
    }

    fn later(&self, t: T) {
        if let Err(e) = self.tx.as_ref().unwrap().send(t) {
            drop(e.0);
        }
    }
}

impl<T: Send + 'static> Drop for Dropper<T> {
    fn drop(&mut self) {
        drop(self.tx.take());
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

/// A scoped thread's result, its panic carried on.
fn joined<T>(h: std::thread::ScopedJoinHandle<'_, Result<T>>) -> Result<T> {
    h.join().unwrap_or_else(|e| std::panic::resume_unwind(e))
}

/// What one block gives in the second pass.
#[derive(Default)]
pub(crate) struct BlockOut {
    pub(crate) pieces: Vec<Piece>,
    pub(crate) props: Vec<Props>,
    pub(crate) across_faces: u64,
    coastline: Vec<Vec<[i32; 2]>>,
    members: Vec<(i64, Vec<[i32; 2]>)>,
    ways: u64,
    missing: u64,
}

#[derive(Default)]
struct FastHasher(u64);

impl std::hash::Hasher for FastHasher {
    #[inline]
    fn finish(&self) -> u64 {
        self.0
    }
    #[inline]
    fn write(&mut self, bytes: &[u8]) {
        let mut h = self.0;
        let mut chunks = bytes.chunks_exact(8);
        for c in chunks.by_ref() {
            let v = u64::from_ne_bytes(c.try_into().unwrap());
            h = (h.rotate_left(5) ^ v).wrapping_mul(0x517cc1b727220a95);
        }
        for &b in chunks.remainder() {
            h = (h.rotate_left(5) ^ b as u64).wrapping_mul(0x517cc1b727220a95);
        }
        self.0 = h;
    }
    #[inline]
    fn write_u8(&mut self, i: u8) {
        self.0 = (self.0.rotate_left(5) ^ i as u64).wrapping_mul(0x517cc1b727220a95);
    }
    #[inline]
    fn write_u32(&mut self, i: u32) {
        self.0 = (self.0.rotate_left(5) ^ i as u64).wrapping_mul(0x517cc1b727220a95);
    }
    #[inline]
    fn write_u64(&mut self, i: u64) {
        self.0 = (self.0.rotate_left(5) ^ i).wrapping_mul(0x517cc1b727220a95);
    }
}

type FastMap<K, V> = HashMap<K, V, std::hash::BuildHasherDefault<FastHasher>>;

/// Features to tile pieces, with properties deduplicated locally to the batch of features.
/// Each layer is cut with the schema's buffer around its tiles.
pub(crate) fn cut_features(schema: &dyn Schema, proj: &dyn crate::core::projection::TileProjection, features: &[Feature], min: u8, max: u8, o: &mut BlockOut) {
    cut_features_within(schema, proj, features, min, max, None, o)
}

/// [`cut_features`], for no more than the Web Mercator tiles that meet a box (west, south, east,
/// north) when one is given.
pub(crate) fn cut_features_within(
    schema: &dyn Schema,
    proj: &dyn crate::core::projection::TileProjection,
    features: &[Feature],
    min: u8,
    max: u8,
    within: Option<[f64; 4]>,
    o: &mut BlockOut,
) {
    let mut seen: FastMap<&Props, u32> = FastMap::with_capacity_and_hasher(features.len().min(4096), Default::default());
    let mut few_of: FastMap<u32, Option<(usize, u8, u8, fn(u8) -> f64, u32)>> = FastMap::default();
    let mut ffs = Vec::with_capacity(2);
    let mut simp_buf = Vec::with_capacity(64);
    let buffers = proj.buffers_tiles();
    let tile_bounds = within.map(|b| crate::vector::within::TileBounds::new(b, min, max));
    for f in features {
        let id = match seen.get(&f.class.props) {
            Some(&id) => id,
            None => {
                let id = o.props.len() as u32;
                o.props.push(f.class.props.clone());
                seen.insert(&f.class.props, id);
                id
            }
        };
        o.across_faces += crate::tiler::project_one_into(proj, f, id, &mut ffs);
        if let Some(tb) = &tile_bounds
            && !ffs.iter().all(|ff| tb.contains_whole(ff, min, max))
        {
            ffs = ffs.iter().flat_map(|ff| tb.for_tiles(ff, min, max)).collect();
        }
        // Where the schema tells polygons of few points apart: the properties their pieces carry.
        let few = match f.geom {
            Geom::Area(_) => *few_of.entry(id).or_insert_with(|| {
                schema.few_points(f.class.layer, &f.class.props).map(|w| {
                    o.props.push(w.props);
                    (w.below, w.min, w.max, w.tolerance_px, o.props.len() as u32 - 1)
                })
            }),
            _ => None,
        };
        let from = o.pieces.len();
        for ff in &ffs {
            let drawn = match ff.geom {
                crate::tiler::FaceGeom::Point(_) => Drawn::Point,
                crate::tiler::FaceGeom::Lines(_) => Drawn::Line,
                crate::tiler::FaceGeom::Polygons(_) => Drawn::Polygon,
            };
            crate::tiler::pieces_of_buffered_into(
                ff,
                min,
                max,
                f.class.min_px,
                |k| if buffers { schema.buffer_px_of(ff.layer, k, drawn) } else { 0.0 },
                |k| schema.tolerance_px(ff.layer, k, max, &f.class.props, drawn),
                &mut simp_buf,
                &mut o.pieces,
            );
        }
        if let Some((below, lo, hi, tolerance_px, few_id)) = few
            && o.pieces.len() > from
        {
            // Simplifying only removes points: a feature under the number as it is is under it at
            // every zoom, and most are.
            let always = ffs.iter().map(crate::tiler::points).sum::<usize>() < below;
            let mut counted: [Option<bool>; 32] = [None; 32];
            for (key, piece) in &mut o.pieces[from..] {
                let k = key.0;
                if k < lo || k > hi {
                    continue;
                }
                let is_few =
                    always || *counted[k as usize & 31].get_or_insert_with(|| ffs.iter().map(|ff| crate::tiler::simplified_points(ff, k, tolerance_px(k))).sum::<usize>() < below);
                if is_few {
                    piece.props = few_id;
                }
            }
        }
    }
}

/// Intern batch-local properties into a compact [`PropsInterner`] and spill pieces.
pub(crate) fn intern_and_spill(interner: &mut PropsInterner, mut pieces: Vec<Piece>, props: Vec<Props>, out: &mut Spill) -> Result<()> {
    let map: Vec<u32> = props.iter().map(|p| interner.intern(p)).collect();
    for (_, f) in pieces.iter_mut() {
        f.props = map[f.props as usize];
    }
    out.add(pieces)
}

/// Read the PBF and cut everything into tile pieces of Norder `min` to `max`, spilled to `out`,
/// in the default schema (Shortbread) and the HEALPix projection. Returns the properties the
/// pieces refer to.
///
/// Node locations go to a file in `cache` (see [`NodeStore`]); ways are turned into pieces as
/// they are read, so neither node locations nor way node lists stay in memory.
pub fn read(path: &Path, cache: &Path, min: u8, max: u8, out: &mut Spill) -> Result<(PropsTable, Stats)> {
    read_with(&crate::core::projection::Healpix, path, cache, min, max, out)
}

/// [`read`] in the given tile projection.
pub fn read_with(proj: &dyn crate::core::projection::TileProjection, path: &Path, cache: &Path, min: u8, max: u8, out: &mut Spill) -> Result<(PropsTable, Stats)> {
    read_schema(crate::schema::default_schema(), proj, path, cache, min, max, out)
}

/// [`read_with`] into the layers of the given schema.
pub fn read_schema(
    schema: &dyn Schema,
    proj: &dyn crate::core::projection::TileProjection,
    path: &Path,
    cache: &Path,
    min: u8,
    max: u8,
    out: &mut Spill,
) -> Result<(PropsTable, Stats)> {
    read_schema_with(schema, proj, path, cache, min, max, vec![], out)
}

/// [`read_schema`], with features from elsewhere (Natural Earth) cut along with the sea.
#[allow(clippy::too_many_arguments)]
pub fn read_schema_with(
    schema: &dyn Schema,
    proj: &dyn crate::core::projection::TileProjection,
    path: &Path,
    cache: &Path,
    min: u8,
    max: u8,
    extra: Vec<Feature>,
    out: &mut Spill,
) -> Result<(PropsTable, Stats)> {
    read_schema_with_ocean(schema, proj, path, cache, min, max, extra, None, out)
}

/// [`read_schema_with`], with the sea given (water polygons, see
/// [`crate::vector::sources::water_polygons`]) instead of made from the extract's coastlines. The
/// given sea is cut to the extract's bounds (or the box of its data), and the land of a schema
/// that draws it is what the sea leaves of them ([`crate::coast::land_from_water`]).
#[allow(clippy::too_many_arguments)]
pub fn read_schema_with_ocean(
    schema: &dyn Schema,
    proj: &dyn crate::core::projection::TileProjection,
    path: &Path,
    cache: &Path,
    min: u8,
    max: u8,
    extra: Vec<Feature>,
    ocean: Option<Vec<Polygon>>,
    out: &mut Spill,
) -> Result<(PropsTable, Stats)> {
    let mut stats = Stats::default();
    // Pass 1: multipolygon relations that are areas (seek straight to relation blocks), streaming
    // directly into `RelWriter` per batch so 7M+ relations never accumulate in RAM at once.
    let t_p1 = Instant::now();
    let rel_start = find_first_relation_offset(path)?;
    stats.timings.pass1_seek = t_p1.elapsed();
    let t_p1_dec = Instant::now();
    let mut rel_writer = RelWriter::create(cache)?;
    let mut member_ways: HashSet<i64> = HashSet::new();
    // Relations whose member ways the schema reads with them, and each way's relations and roles.
    let mut read_rels: Vec<(i64, Vec<(Box<str>, Box<str>)>)> = vec![];
    let mut way_rels: HashMap<i64, Vec<(u32, Box<str>)>> = HashMap::new();
    if let Some(start) = rel_start {
        let batches = read_ahead(path, Some(start))?;
        let dropper = Dropper::new();
        for decoded in batches {
            let decoded = decoded?;
            let per_block: Vec<_> = decoded
                .par_iter()
                .map(|block| {
                    let mut rels = vec![];
                    let mut read = vec![];
                    let mut n = 0u64;
                    for g in block.groups() {
                        for r in g.relations() {
                            n += 1;
                            let t = tags_of(r.tags());
                            if schema.reads_members(&t) {
                                let ways: Vec<(i64, Box<str>)> =
                                    r.members().filter(|m| m.member_type == RelMemberType::Way).map(|m| (m.member_id, Box::from(m.role().unwrap_or("")))).collect();
                                let tags: Vec<(Box<str>, Box<str>)> = t.iter().map(|(k, v)| (Box::from(*k), Box::from(*v))).collect();
                                read.push((r.id(), tags, ways));
                            }
                            if schema.relation(&t, Shape { id: r.id(), ..Shape::polygon(0.0) }).is_empty() {
                                continue;
                            }
                            let (mut outer, mut inner) = (vec![], vec![]);
                            for m in r.members() {
                                if m.member_type == RelMemberType::Way {
                                    if m.role().unwrap_or("") == "inner" { inner.push(m.member_id) } else { outer.push(m.member_id) }
                                }
                            }
                            let tags = t.iter().map(|(k, v)| (Box::from(*k), Box::from(*v))).collect();
                            rels.push(Relation { id: r.id(), tags, outer, inner });
                        }
                    }
                    (rels, read, n)
                })
                .collect();
            for (r, read, n) in per_block {
                for rel in &r {
                    member_ways.extend(rel.outer.iter().chain(&rel.inner).copied());
                }
                rel_writer.append(&r)?;
                for (id, tags, ways) in read {
                    let i = read_rels.len() as u32;
                    read_rels.push((id, tags));
                    for (w, role) in ways {
                        way_rels.entry(w).or_default().push((i, role));
                    }
                }
                stats.relations += n;
            }
            dropper.later(decoded);
        }
    }
    let rel_store = rel_writer.finish()?;
    stats.timings.pass1_decode = t_p1_dec.elapsed();
    stats.timings.pass1_relations = t_p1.elapsed();
    eprintln!(
        "pass 1 done: {} relations ({} multipolygons, {} member ways; seek {:.2?}, decode {:.2?}) in {:.2?} {}",
        stats.relations,
        rel_store.len(),
        member_ways.len(),
        stats.timings.pass1_seek,
        stats.timings.pass1_decode,
        stats.timings.pass1_relations,
        crate::mem()
    );

    // Pass 2: nodes to the store, then ways straight to pieces. The blocks are read and decoded
    // a batch ahead on a thread of their own; node locations are written, and pieces spilled, on
    // threads of their own too, each in file order (the order numbers the properties); decoded
    // blocks are freed on another. This thread only cuts.
    let t_setup = Instant::now();
    let node_writer = NodeStore::create(cache)?;
    let coast_writer = CoastStore::create(cache)?;
    let member_writer = MemberStore::create(cache)?;
    let batches = read_ahead(path, None)?;
    let dropper = Dropper::new();
    stats.timings.pass2_setup = t_setup.elapsed();
    let mut last_log = Instant::now();
    // Nodes that wait for the ways through them (`Schema::waits_for_ways`), in the file's order,
    // and once the nodes are read, where each is in that list and the highest rank a way gave it.
    let mut waiting: Vec<WaitingNode> = vec![];
    let mut waiting_ranks: Option<(HashMap<i64, u32>, Vec<std::sync::atomic::AtomicU8>)> = None;
    const LOG_EVERY: Duration = Duration::from_secs(30);
    let (interner, coast_writer, members, mut b) = std::thread::scope(|sc| -> Result<_> {
        let (ntx, nrx) = sync_channel::<EncodedNodeBlock>(4);
        let nodes_h = sc.spawn(move || -> Result<(NodeStore, Rect)> {
            let mut w = node_writer;
            let mut b = Rect { x0: f64::MAX, y0: f64::MAX, x1: f64::MIN, y1: f64::MIN };
            for blk in nrx {
                if blk.count > 0 {
                    b.x0 = b.x0.min(blk.bounds.x0);
                    b.y0 = b.y0.min(blk.bounds.y0);
                    b.x1 = b.x1.max(blk.bounds.x1);
                    b.y1 = b.y1.max(blk.bounds.y1);
                    w.append_encoded(blk)?;
                }
            }
            Ok((w.finish()?, b))
        });
        let (stx, srx) = sync_channel::<Vec<BlockOut>>(2);
        let spill_to = &mut *out;
        let spill_h = sc.spawn(move || -> Result<(PropsInterner, CoastWriter, MemberWriter)> {
            let (mut interner, mut coast_writer, mut member_writer) = (PropsInterner::default(), coast_writer, member_writer);
            for outs in srx {
                for o in outs {
                    for c in o.coastline {
                        coast_writer.append(&c)?;
                    }
                    for (id, pts) in o.members {
                        member_writer.append(id, &pts)?;
                    }
                    intern_and_spill(&mut interner, o.pieces, o.props, spill_to)?;
                }
            }
            Ok((interner, coast_writer, member_writer))
        });
        let mut ntx = Some(ntx);
        let mut nodes_h = Some(nodes_h);
        let mut store: Option<NodeStore> = None;
        let mut bounds = None;
        // A thread that stopped early stopped on an error: return that, not the closed channel.
        let spill_failed = |h: std::thread::ScopedJoinHandle<'_, Result<(PropsInterner, CoastWriter, MemberWriter)>>| -> anyhow::Error {
            match joined(h) {
                Err(e) => e,
                Ok(_) => anyhow::anyhow!("the spill thread stopped"),
            }
        };
        let mut spill_h = Some(spill_h);
        loop {
            let t_rd = Instant::now();
            let Ok(decoded) = batches.recv() else { break };
            let decoded = decoded?;
            stats.timings.pass2_read_decode += t_rd.elapsed();
            // Nodes: extract, pre-encode bit-packed chunks in parallel, and cut places per block.
            let t_ne = Instant::now();
            let nodes: Vec<(EncodedNodeBlock, BlockOut, Vec<WaitingNode>)> = decoded
                .par_iter()
                .map(|block| -> Result<_> {
                    let mut v = vec![];
                    let mut places = vec![];
                    let mut wait = vec![];
                    let mut tagged = |id: i64, t: &[(&str, &str)], at: [f64; 2]| {
                        for (class, _) in schema.node_at(t, at) {
                            places.push(Feature { class, geom: Geom::Point(at) });
                        }
                        if schema.waits_for_ways(t) {
                            wait.push(WaitingNode { id, at, tags: t.iter().map(|(k, v)| (Box::from(*k), Box::from(*v))).collect() });
                        }
                    };
                    for g in block.groups() {
                        for n in g.dense_nodes() {
                            v.push((n.id(), n.decimicro_lon(), n.decimicro_lat()));
                            if n.tags().next().is_some() {
                                tagged(n.id(), &tags_of(n.tags()), [n.lon(), n.lat()]);
                            }
                        }
                        for n in g.nodes() {
                            v.push((n.id(), n.decimicro_lon(), n.decimicro_lat()));
                            tagged(n.id(), &tags_of(n.tags()), [n.lon(), n.lat()]);
                        }
                    }
                    let enc = NodeStore::encode_block(&v)?;
                    let mut o = BlockOut::default();
                    cut_features(schema, proj, &places, min, max, &mut o);
                    Ok((enc, o, wait))
                })
                .collect::<Result<Vec<_>>>()?;
            stats.timings.pass2_nodes_extract += t_ne.elapsed();
            let t_nw = Instant::now();
            let mut places = vec![];
            for (blk, o, wait) in nodes {
                waiting.extend(wait);
                if blk.count == 0 && o.pieces.is_empty() {
                    continue;
                }
                let Some(tx) = ntx.as_ref() else { bail!("nodes after ways: the file is not in the usual order") };
                stats.nodes += blk.count;
                if tx.send(blk).is_err() {
                    // The writer stopped on an error: it no longer receives, so it can be joined.
                    return Err(match joined(nodes_h.take().unwrap()) {
                        Err(e) => e,
                        Ok(_) => anyhow::anyhow!("the node writer stopped"),
                    });
                }
                places.push(o);
            }
            if !places.is_empty() && stx.send(places).is_err() {
                return Err(spill_failed(spill_h.take().unwrap()));
            }
            stats.timings.pass2_nodes_write += t_nw.elapsed();
            let has_ways = decoded.iter().any(|blk| blk.groups().any(|g| g.ways().next().is_some()));
            if !has_ways {
                let t_free = Instant::now();
                dropper.later(decoded);
                stats.timings.pass2_free += t_free.elapsed();
                continue;
            }
            if let Some(tx) = ntx.take() {
                let t_fin = Instant::now();
                drop(tx);
                let (st, bb) = joined(nodes_h.take().unwrap())?;
                store = Some(st);
                bounds = Some(bb);
                if !waiting.is_empty() {
                    let index = waiting.iter().enumerate().map(|(i, n)| (n.id, i as u32)).collect();
                    waiting_ranks = Some((index, waiting.iter().map(|_| std::sync::atomic::AtomicU8::new(0)).collect()));
                }
                stats.timings.pass2_nodes_write += t_fin.elapsed();
                eprintln!(
                    "pass 2 nodes done: {} nodes (file {} MB, index {} MB, {} rels, {} member_ways; read {:.2?}, extract {:.2?}, write {:.2?}) {}",
                    stats.nodes,
                    store.as_ref().map_or(0, |st| st.file_bytes() >> 20),
                    store.as_ref().map_or(0, |st| st.index_bytes() >> 20),
                    rel_store.len(),
                    member_ways.len(),
                    stats.timings.pass2_read_decode,
                    stats.timings.pass2_nodes_extract,
                    stats.timings.pass2_nodes_write,
                    crate::mem()
                );
                last_log = Instant::now();
            }
            let s = store.as_ref().unwrap();
            // What the schema makes of a way, told the relations it reads the way with.
            let with_members = |rels: Option<&Vec<(u32, Box<str>)>>, make: &dyn Fn(&[Member<'_>]) -> crate::schema::Made| {
                let tags: Vec<Vec<(&str, &str)>> =
                    rels.map(|rs| rs.iter().map(|(i, _)| read_rels[*i as usize].1.iter().map(|(k, v)| (&**k, &**v)).collect()).collect()).unwrap_or_default();
                let members: Vec<Member<'_>> =
                    rels.map(|rs| rs.iter().zip(&tags).map(|((i, role), tags)| Member { id: read_rels[*i as usize].0, role, tags }).collect()).unwrap_or_default();
                make(&members)
            };
            let t_wc = Instant::now();
            let (ns_lookup, ns_classify, ns_cut) = (std::sync::atomic::AtomicU64::new(0), std::sync::atomic::AtomicU64::new(0), std::sync::atomic::AtomicU64::new(0));
            let outs: Vec<BlockOut> = decoded
                .par_iter()
                .map(|block| {
                    let mut o = BlockOut::default();
                    let mut fs = vec![];
                    // The nodes of the next ways that are drawn or kept, one way after the other, and
                    // the ways with where theirs end. Their pages are asked for at once.
                    let mut refs: Vec<i64> = Vec::new();
                    let mut found = vec![];
                    let mut raw: Vec<[i32; 2]> = Vec::new();
                    let mut cursor = s.cursor();
                    let mut t: Vec<(&str, &str)> = Vec::new();
                    let mut pts: Vec<Pt> = Vec::new();
                    let mut pages: Vec<u32> = Vec::new();
                    let (mut d_lookup, mut d_classify, mut d_cut) = (0u64, 0u64, 0u64);
                    let mut ways = block.groups().flat_map(|g| g.ways());
                    loop {
                        refs.clear();
                        found.clear();
                        for w in ways.by_ref() {
                            o.ways += 1;
                            let t0 = Instant::now();
                            let member = member_ways.contains(&w.id());
                            t.clear();
                            t.extend(w.tags());
                            let in_rels = way_rels.get(&w.id());
                            if t.is_empty() && !member && in_rels.is_none() {
                                d_classify += t0.elapsed().as_nanos() as u64;
                                continue;
                            }
                            let first = refs.len();
                            refs.extend(w.refs());
                            // What this way tells the nodes that wait for their ways.
                            if let Some((index, ranks)) = waiting_ranks.as_ref() {
                                let rank = schema.way_rank(&t);
                                if rank > 0 {
                                    for r in &refs[first..] {
                                        if let Some(&i) = index.get(r) {
                                            ranks[i as usize].fetch_max(rank, std::sync::atomic::Ordering::Relaxed);
                                        }
                                    }
                                }
                            }
                            let coast = Tags::get(t.as_slice(), "natural") == Some("coastline");
                            let closed = refs.len() - first >= 2 && refs.get(first) == refs.last();
                            let shape = Shape { id: w.id(), ..Shape::way(closed, Tags::get(t.as_slice(), "area"), refs.len() - first, 0.0) };
                            let made = with_members(in_rels, &|members| schema.way_in(&t, shape, members));
                            d_classify += t0.elapsed().as_nanos() as u64;
                            if made.is_empty() && !member && !coast {
                                refs.truncate(first);
                                continue;
                            }
                            found.push((w, made, member, coast, refs.len()));
                            if found.len() == WAYS_AT_ONCE {
                                break;
                            }
                        }
                        if found.is_empty() {
                            break;
                        }
                        let t1 = Instant::now();
                        s.read_ahead(&refs, &mut pages);
                        d_lookup += t1.elapsed().as_nanos() as u64;
                        let mut first = 0;
                        for (w, made, member, coast, end) in found.drain(..) {
                            let refs = &refs[std::mem::replace(&mut first, end)..end];
                            let closed = refs.len() >= 2 && refs.first() == refs.last();
                            let t1 = Instant::now();
                            let ok = cursor.get_raw_into(refs, &mut raw);
                            d_lookup += t1.elapsed().as_nanos() as u64;
                            if !ok {
                                o.missing += 1;
                                continue;
                            }
                            if !made.is_empty() {
                                let t2 = Instant::now();
                                pts.clear();
                                pts.extend(raw.iter().map(|&[lon, lat]| [lon as f64 * 1e-7, lat as f64 * 1e-7]));
                                // Fast path for single-output ways that do not need area re-classification
                                // (e.g. ~600M buildings and roads): avoids building and cloning an
                                // intermediate `Vec<Polygon>`.
                                if made.len() == 1 && made[0].1 != Draw::KeptLines && !schema.needs_area_for(&made) {
                                    let (class, draw) = made.into_iter().next().unwrap();
                                    let geom = match draw {
                                        Draw::Polygon => Geom::Area(vec![(ccw(pts.clone(), true), vec![])]),
                                        Draw::Line => Geom::Line(pts.clone()),
                                        Draw::Point => Geom::Point(pts[0]),
                                        _ => {
                                            let polys = vec![(ccw(pts.clone(), true), vec![])];
                                            drawn(draw, &pts, &polys)
                                        }
                                    };
                                    fs.push(Feature { class, geom });
                                } else {
                                    let polys: Vec<Polygon> = if closed || made.iter().any(|(_, d)| *d != Draw::Line) { vec![(ccw(pts.clone(), true), vec![])] } else { vec![] };
                                    // Re-classify with the computed area, length and place only when the schema needs it.
                                    let made = if schema.needs_area_for(&made) {
                                        let (m2, world, bbox) = if polys.is_empty() { (0.0, 0.0, 0.0) } else { (area_m2(&polys), area_world(&polys), bbox_area_world(&polys)) };
                                        t.clear();
                                        t.extend(w.tags());
                                        let way = Shape::way(closed, Tags::get(t.as_slice(), "area"), refs.len(), m2);
                                        let shape = Shape { id: w.id(), area_world: world, bbox_world: bbox, length_world: length_world(&pts), at: pts.first().copied(), ..way };
                                        with_members(way_rels.get(&w.id()), &|members| schema.way_in(&t, shape, members))
                                    } else {
                                        made
                                    };
                                    draw_into(schema, w.id(), made, &pts, &polys, &mut fs);
                                }
                                d_classify += t2.elapsed().as_nanos() as u64;
                            }
                            if member && coast {
                                o.members.push((w.id(), raw.clone()));
                                o.coastline.push(raw.clone());
                            } else if member {
                                o.members.push((w.id(), raw.clone()));
                            } else if coast {
                                o.coastline.push(raw.clone());
                            }
                        }
                    }
                    let t3 = Instant::now();
                    cut_features(schema, proj, &fs, min, max, &mut o);
                    d_cut += t3.elapsed().as_nanos() as u64;
                    ns_lookup.fetch_add(d_lookup, std::sync::atomic::Ordering::Relaxed);
                    ns_classify.fetch_add(d_classify, std::sync::atomic::Ordering::Relaxed);
                    ns_cut.fetch_add(d_cut, std::sync::atomic::Ordering::Relaxed);
                    o
                })
                .collect();
            stats.timings.pass2_ways_cut += t_wc.elapsed();
            stats.timings.pass2_ways_lookup_thread += Duration::from_nanos(ns_lookup.load(std::sync::atomic::Ordering::Relaxed));
            stats.timings.pass2_ways_classify_thread += Duration::from_nanos(ns_classify.load(std::sync::atomic::Ordering::Relaxed));
            stats.timings.pass2_ways_cut_geom_thread += Duration::from_nanos(ns_cut.load(std::sync::atomic::Ordering::Relaxed));
            let t_ws = Instant::now();
            for o in &outs {
                stats.ways += o.ways;
                stats.across_faces += o.across_faces;
                stats.missing_nodes += o.missing;
            }
            if stx.send(outs).is_err() {
                return Err(spill_failed(spill_h.take().unwrap()));
            }
            stats.timings.pass2_ways_spill += t_ws.elapsed();
            let t_free = Instant::now();
            dropper.later(decoded);
            stats.timings.pass2_free += t_free.elapsed();
            if last_log.elapsed() >= LOG_EVERY {
                eprintln!("pass 2 progress: {} ways {}", stats.ways, crate::mem());
                last_log = Instant::now();
            }
        }
        let t_pf = Instant::now();
        if let Some(tx) = ntx.take() {
            drop(tx);
            let (st, bb) = joined(nodes_h.take().unwrap())?;
            store = Some(st);
            bounds = Some(bb);
        }
        drop(store);
        drop(stx);
        let (interner, coast_writer, member_writer) = joined(spill_h.take().unwrap())?;
        let members = member_writer.finish()?;
        drop(dropper);
        stats.timings.pass2_finish = t_pf.elapsed();
        Ok((interner, coast_writer, members, bounds.unwrap()))
    })?;
    eprintln!(
        "pass 2 done: kept {} relation member ways ({} points), {} coastline ways ({} points) {}",
        members.len(),
        members.points(),
        coast_writer.len(),
        coast_writer.points(),
        crate::mem()
    );

    // Relations, streamed back from disk in bounded chunks so assembled geometries do not
    // accumulate in RAM on planet builds: a few hundred at a time are assembled and cut, and none
    // waits for the largest of them. Spilling overlaps on a dedicated thread.
    const REL_CHUNK: usize = 1 << 16;
    const RELS: usize = 64;
    let mut interner = std::thread::scope(|sc| -> Result<PropsInterner> {
        let threads = rayon::current_num_threads().max(1);
        let (ltx, lrx) = sync_channel::<BlockOut>(threads);
        let spill_to = &mut *out;
        let mut interner = interner;
        let late_spill_h = sc.spawn(move || -> Result<PropsInterner> {
            for o in lrx {
                intern_and_spill(&mut interner, o.pieces, o.props, spill_to)?;
            }
            Ok(interner)
        });
        let mut ltx = Some(ltx);
        let mut late_spill_h = Some(late_spill_h);
        let res = rel_store.read_chunks(REL_CHUNK, |chunk| {
            let assemble = |r: &Relation, fs: &mut Vec<Feature>| -> bool {
                // As Planetiler: the rings that close, of the member ways in the file whatever
                // their roles, nested by what holds what.
                let ways = r.outer.iter().chain(&r.inner).filter_map(|&id| members.get(id)).collect();
                let polys: Vec<Polygon> = group_rings(assemble_closed(ways));
                // No outer ring that closes (none of its ways in the file, say): nothing to draw.
                if polys.is_empty() {
                    return false;
                }
                let t: Vec<(&str, &str)> = r.tags.iter().map(|(k, v)| (&**k, &**v)).collect();
                let (area, world, bbox) = if schema.measures_area() { (area_m2(&polys), area_world(&polys), bbox_area_world(&polys)) } else { (0.0, 0.0, 0.0) };
                let made = schema.relation(&t, Shape { area_world: world, bbox_world: bbox, at: polys[0].0.first().copied(), id: r.id, ..Shape::polygon(area) });
                draw_into(schema, r.id, made, &polys[0].0, &polys, fs);
                true
            };
            let t = Instant::now();
            let ns = [const { std::sync::atomic::AtomicU64::new(0) }; 2];
            let mut d_spill = Duration::ZERO;
            let rels: Vec<&[Relation]> = chunk.chunks(RELS).collect();
            let work = |i: usize| {
                let t_a = Instant::now();
                let (mut o, mut fs) = (BlockOut::default(), vec![]);
                let broken = rels[i].iter().filter(|r| !assemble(r, &mut fs)).count() as u64;
                let t_c = Instant::now();
                cut_features(schema, proj, &fs, min, max, &mut o);
                for (ns, d) in ns.iter().zip([t_c - t_a, t_c.elapsed()]) {
                    ns.fetch_add(d.as_nanos() as u64, std::sync::atomic::Ordering::Relaxed);
                }
                (o, broken)
            };
            crate::core::ordered::ordered(rels.len(), 4 * threads, work, |(o, broken)| {
                let t_ls = Instant::now();
                stats.across_faces += o.across_faces;
                stats.broken_relations += broken;
                if ltx.as_ref().unwrap().send(o).is_err() {
                    return Err(match joined(late_spill_h.take().unwrap()) {
                        Err(e) => e,
                        Ok(_) => anyhow::anyhow!("the late spill thread stopped"),
                    });
                }
                d_spill += t_ls.elapsed();
                Ok(())
            })?;
            // Both are done at once: the time that passed, shared as the threads' was.
            let [a, c] = ns.map(|n| n.into_inner() as f64);
            let wall = t.elapsed().saturating_sub(d_spill);
            let assembling = wall.mul_f64(if a > 0.0 { a / (a + c) } else { 0.0 });
            stats.timings.late_assemble += assembling;
            stats.timings.late_cut += wall - assembling;
            stats.timings.late_spill += d_spill;
            Ok(())
        });
        let t_ls = Instant::now();
        drop(ltx.take());
        let interner = match late_spill_h.take() {
            Some(h) => joined(h),
            None => Err(anyhow::anyhow!("the late spill thread stopped")),
        };
        stats.timings.late_spill += t_ls.elapsed();
        res?;
        interner
    })?;
    let t_lf = Instant::now();
    drop(rel_store);
    drop(members);
    stats.timings.late_free = t_lf.elapsed();

    // Land is made in the extract's bounds when the header has them: coastlines beyond are cut
    // away. Else in the box of the data.
    let t_la = Instant::now();
    if let Some(h) = header_bounds(path)? {
        stats.header_bounds = Some(h);
        b = h;
    }
    // Land and sea from the coastlines, as the schema draws them. Split large polygon collections
    // into individual features so `cut_features` parallelizes across all threads (identical output
    // because `tiler::merge` merges polygons with identical `(layer, props)` per tile).
    // The tiles the extract has, where the header's box says so: Web Mercator's.
    let tiles = stats.header_bounds.filter(|_| proj.faces() == 1);
    let mut sea_box = b;
    let coast_feats = if b.x0 <= b.x1 {
        let coastline = coast_writer.read_all()?;
        stats.coastlines = coastline.len() as u64;
        let any_coast = !coastline.is_empty();
        // The sea is made from the same coastlines.
        let from_coast = schema.ocean().is_some() && ocean.is_none();
        let chains = if from_coast { coastline.clone() } else { vec![] };
        // With the sea given, the land is what it leaves of the box: the land made from the
        // coastlines ends where the extract's data ends (and no coastline has to be assembled).
        // Web Mercator tiles are then whole up to the edge of the squares the sea is given in, as
        // Planetiler's: at low zooms they reach far beyond the extract.
        if ocean.is_some() && tiles.is_some() {
            sea_box = super::water_polygons::squares(&b);
        }
        let (land, inside) = match &ocean {
            Some(given) if schema.ocean().is_some() => (if schema.land().is_some() { crate::coast::land_from_water(given, &sea_box) } else { vec![] }, 0),
            _ => crate::coast::land_counted(coastline, &b, crate::coast::GAP),
        };
        stats.coast_ends_inside = inside as u64;
        let mut fs = vec![];
        let water = match ocean {
            Some(given) if schema.ocean().is_some() => given
                .into_par_iter()
                .flat_map_iter(|(o, h)| {
                    if tiles.is_some() {
                        // Those beyond were given for the land.
                        let meets = bbox_of(&o).is_some_and(|r| r.x0 <= b.x1 && r.x1 >= b.x0 && r.y0 <= b.y1 && r.y1 >= b.y0);
                        return if meets { vec![(o, h)] } else { vec![] };
                    }
                    let inside = o.iter().all(|p| p[0] >= b.x0 && p[0] <= b.x1 && p[1] >= b.y0 && p[1] <= b.y1);
                    if inside { vec![(o, h)] } else { clip_polygon_with_tol(&o, &h, &b, 0.0) }
                })
                .collect(),
            _ if from_coast && any_coast => crate::coast::water_from(chains, &land, &b, crate::coast::GAP),
            _ => vec![],
        };
        let any_coast = any_coast || !water.is_empty();
        if let Some(class) = schema.land() {
            for poly in crate::coast::split_on_tiles(land, &sea_box, OCEAN_PIECE_POINTS) {
                fs.push(Feature { class: class.clone(), geom: Geom::Area(vec![poly]) });
            }
        }
        if let (Some(class), true) = (schema.ocean(), any_coast) {
            for poly in crate::coast::split_on_tiles(water, &sea_box, OCEAN_PIECE_POINTS) {
                fs.push(Feature { class: class.clone(), geom: Geom::Area(vec![poly]) });
            }
        }
        fs
    } else {
        vec![]
    };
    let mut coast_feats = coast_feats;
    coast_feats.extend(extra);
    // The nodes that waited for their ways, now that each has its rank.
    if let Some((_, ranks)) = waiting_ranks {
        for (n, rank) in waiting.iter().zip(ranks) {
            let rank = rank.into_inner();
            if rank > 0 {
                let t: Vec<(&str, &str)> = n.tags.iter().map(|(k, v)| (&**k, &**v)).collect();
                coast_feats.extend(schema.node_of_ways(&t, n.at, rank).into_iter().map(|(class, _)| Feature { class, geom: Geom::Point(n.at) }));
            }
        }
    }
    stats.timings.late_assemble += t_la.elapsed();
    if !coast_feats.is_empty() {
        let t_lc = Instant::now();
        let spilled_before = stats.timings.late_spill;
        let chunks: Vec<&[Feature]> = coast_feats.chunks(4).collect();
        // Overlap `cut_features` with `intern_and_spill` on a dedicated spill thread with a tight
        // channel bound so land/ocean pieces stay in RAM cap. The sea's polygons differ in size a
        // thousandfold: no thread waits for the others' to be done.
        interner = std::thread::scope(|sc| -> Result<PropsInterner> {
            let threads = rayon::current_num_threads().max(1);
            let (ctx, crx) = sync_channel::<BlockOut>(threads);
            let spill_to = &mut *out;
            let mut interner = interner;
            let spill_h = sc.spawn(move || -> Result<PropsInterner> {
                for o in crx {
                    intern_and_spill(&mut interner, o.pieces, o.props, spill_to)?;
                }
                Ok(interner)
            });
            let mut ctx = Some(ctx);
            let mut spill_h = Some(spill_h);
            let cut = |i: usize| {
                let mut o = BlockOut::default();
                cut_features_within(schema, proj, chunks[i], min, max, tiles.map(|b| [b.x0, b.y0, b.x1, b.y1]), &mut o);
                o
            };
            crate::core::ordered::ordered(chunks.len(), 4 * threads, cut, |o| {
                let t_ls = Instant::now();
                stats.across_faces += o.across_faces;
                if ctx.as_ref().unwrap().send(o).is_err() {
                    return Err(match joined(spill_h.take().unwrap()) {
                        Err(e) => e,
                        Ok(_) => anyhow::anyhow!("the coast spill thread stopped"),
                    });
                }
                stats.timings.late_spill += t_ls.elapsed();
                Ok(())
            })?;
            let t_ls = Instant::now();
            drop(ctx.take());
            let interner = match spill_h.take() {
                Some(h) => joined(h),
                None => Err(anyhow::anyhow!("the coast spill thread stopped")),
            };
            stats.timings.late_spill += t_ls.elapsed();
            interner
        })?;
        stats.timings.late_cut += t_lc.elapsed().saturating_sub(stats.timings.late_spill - spilled_before);
    }
    let t_pt = Instant::now();
    let table = interner.into_table();
    stats.timings.props_table = t_pt.elapsed();
    stats.features = table.len() as u64;
    Ok((table, stats))
}

fn bbox_of(ring: &[Pt]) -> Option<Rect> {
    let mut it = ring.iter();
    let p = it.next()?;
    Some(it.fold(Rect { x0: p[0], y0: p[1], x1: p[0], y1: p[1] }, |r, p| Rect { x0: r.x0.min(p[0]), y0: r.y0.min(p[1]), x1: r.x1.max(p[0]), y1: r.y1.max(p[1]) }))
}

/// The ring turned counter-clockwise (or clockwise) in longitude/latitude.
fn ccw(mut ring: Vec<Pt>, counter: bool) -> Vec<Pt> {
    if (signed_area(&ring) > 0.0) != counter {
        ring.reverse();
    }
    ring
}

/// The bounds in the file's header (an extract's area, as `osmium extract --set-bounds` and
/// Geofabrik write it), if it has them.
/// The most points a piece of the ocean has before it is split along tile edges
/// ([`crate::coast::split_on_tiles`]).
const OCEAN_PIECE_POINTS: usize = 200_000;

pub fn header_bounds(path: &Path) -> Result<Option<Rect>> {
    for blob in BlobReader::from_path(path)? {
        let blob = blob?;
        if matches!(blob.get_type(), BlobType::OsmHeader) {
            return Ok(blob.to_headerblock()?.bbox().map(|b| Rect { x0: b.left, y0: b.bottom, x1: b.right, y1: b.top }));
        }
    }
    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rel_store_round_trip_and_cleanup() {
        let dir = tempfile::tempdir().unwrap();
        let rels = vec![
            Relation { id: 7, tags: vec![("type".into(), "multipolygon".into()), ("natural".into(), "water".into())], outer: vec![10, 20, 30], inner: vec![40] },
            Relation { id: 9_876_543_210, tags: vec![("name".into(), "琵琶湖".into())], outer: vec![100], inner: vec![] },
            Relation { id: -3, tags: vec![], outer: vec![], inner: vec![-5, 999_999_999_999] },
        ];
        let store = RelStore::write(dir.path(), &rels).unwrap();
        let path = store.path.clone();
        assert!(path.exists());
        assert_eq!(store.len(), 3);

        let mut got = vec![];
        let mut chunks = 0usize;
        store
            .read_chunks(2, |c| {
                chunks += 1;
                got.extend(c);
                Ok(())
            })
            .unwrap();
        assert_eq!(chunks, 2);
        assert_eq!(got.len(), rels.len());
        for (a, b) in got.iter().zip(&rels) {
            assert_eq!(a.id, b.id);
            assert_eq!(a.tags, b.tags);
            assert_eq!(a.outer, b.outer);
            assert_eq!(a.inner, b.inner);
        }
        drop(store);
        assert!(!path.exists());
    }
}
