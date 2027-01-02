//! Tile pieces spilled to disk in buckets, so that only one bucket at a time is in memory.
//!
//! A bucket holds whole tiles: Norder, face and a block of `2^block_bits x 2^block_bits` tiles
//! (the whole face below `block_bits`; default `block_bits = 5`, i.e. 32 x 32 tiles) pick it.
//! Pieces are kept in a buffer per bucket, in a compact binary form; when the buffers together
//! pass a limit, they are appended to the buckets' files (opened, written, closed: a planet has
//! tens of thousands of buckets). They are read back by bucket.
//!
//! In memory ([`Spill::in_memory`]) the buffers may grow to a budget instead, and what is
//! buffered at the end is read back from memory: a run whose pieces fit writes none to disk. Over
//! the budget, the buffers go to disk as above and buffering starts again; a bucket may then be
//! partly on disk and partly in memory.

use std::collections::HashMap;
use std::hash::{BuildHasherDefault, Hasher};
use std::io::Write;
use std::path::{Path, PathBuf};

use anyhow::{Result, bail};
use rayon::prelude::*;

use crate::tiler::{Piece, TileFeature, TileGeom, TileKey, full_square, unfold};

/// Fast non-cryptographic hasher for integer bucket keys `(k, face, block)`.
#[derive(Default)]
struct FxHasher(u64);

impl Hasher for FxHasher {
    #[inline]
    fn finish(&self) -> u64 {
        self.0
    }
    #[inline]
    fn write(&mut self, bytes: &[u8]) {
        for &b in bytes {
            self.0 = (self.0.rotate_left(5) ^ b as u64).wrapping_mul(0x517cc1b727220a95);
        }
    }
    #[inline]
    fn write_u8(&mut self, i: u8) {
        self.0 = (self.0.rotate_left(5) ^ i as u64).wrapping_mul(0x517cc1b727220a95);
    }
    #[inline]
    fn write_u32(&mut self, i: u32) {
        self.0 = (self.0.rotate_left(5) ^ i as u64).wrapping_mul(0x517cc1b727220a95);
    }
}

type FxMap<K, V> = HashMap<K, V, BuildHasherDefault<FxHasher>>;

/// Default bucket granularity: a bucket is a block of `2^block_bits x 2^block_bits` tiles (32x32).
pub const DEFAULT_BLOCK_BITS: u8 = 5;
/// Maximum supported `block_bits` (tile offsets inside a bucket are stored as `u8`).
pub const MAX_BLOCK_BITS: u8 = 8;
/// Buffered bytes, over all buckets, before they are written out.
const BUFFER_LIMIT: usize = 512 << 20;

#[cfg(target_os = "linux")]
fn advise_evict_written(f: &std::fs::File) {
    use std::os::unix::io::AsRawFd;
    const SYNC_FILE_RANGE_WAIT_BEFORE: u32 = 1;
    const SYNC_FILE_RANGE_WRITE: u32 = 2;
    const SYNC_FILE_RANGE_WAIT_AFTER: u32 = 4;
    const POSIX_FADV_DONTNEED: i32 = 4;
    unsafe extern "C" {
        fn sync_file_range(fd: i32, offset: i64, nbytes: i64, flags: u32) -> i32;
        fn posix_fadvise(fd: i32, offset: i64, len: i64, advice: i32) -> i32;
    }
    let fd = f.as_raw_fd();
    unsafe {
        // Complete NVMe data writeback (no journal/metadata fsync) so pages are clean, then
        // immediately evict them from the cgroup page cache so `nodes.bin` stays resident.
        let _ = sync_file_range(fd, 0, 0, SYNC_FILE_RANGE_WAIT_BEFORE | SYNC_FILE_RANGE_WRITE | SYNC_FILE_RANGE_WAIT_AFTER);
        let _ = posix_fadvise(fd, 0, 0, POSIX_FADV_DONTNEED);
    }
}

#[cfg(target_os = "linux")]
fn advise_evict_read(f: &std::fs::File) {
    use std::os::unix::io::AsRawFd;
    const POSIX_FADV_DONTNEED: i32 = 4;
    unsafe extern "C" {
        fn posix_fadvise(fd: i32, offset: i64, len: i64, advice: i32) -> i32;
    }
    unsafe {
        let _ = posix_fadvise(f.as_raw_fd(), 0, 0, POSIX_FADV_DONTNEED);
    }
}

#[cfg(not(target_os = "linux"))]
fn advise_evict_read(_f: &std::fs::File) {}

#[cfg(not(target_os = "linux"))]
fn advise_evict_written(_f: &std::fs::File) {}

pub struct Spill {
    dir: PathBuf,
    block_bits: u8,
    buffers: FxMap<(u8, u8, u32), Vec<u8>>,
    buffered: usize,
    /// Buffered bytes before they are written out.
    limit: usize,
    /// Keep what is buffered at the end in memory rather than writing it out.
    keep: bool,
    /// Only pieces of the orders `first`, `first + step`, ... are kept.
    orders: (u8, u8),
    on_disk: std::collections::BTreeSet<(u8, u8, u32)>,
    done: bool,
    /// Pieces added, a block of covered tiles counted as one for each tile.
    pub pieces: u64,
    pub bytes: u64,
}

pub struct Bucket {
    pub key: (u8, u8, u32),
    block_bits: u8,
    /// The bucket's file, if part of it went to disk.
    path: Option<PathBuf>,
    /// What was still buffered at the end, after the file's bytes.
    mem: Vec<u8>,
}

/// A bucket's pieces without those of tiles that are the same as another tile.
#[derive(Default)]
pub struct Folded {
    pub pieces: Vec<Piece>,
    /// Tiles left out of `pieces`, by the tile in it that has the same features.
    pub same: HashMap<TileKey, Vec<TileKey>>,
}

/// The buckets on disk; removed when dropped.
pub struct Buckets {
    dir: PathBuf,
    list: Vec<Bucket>,
}

fn bucket_of(block_bits: u8, k: u8, face: u8, ix: u32, iy: u32) -> (u8, u8, u32) {
    let shift = block_bits.min(k);
    let bits = k - shift;
    (k, face, ((ix >> shift) << bits) | (iy >> shift))
}

impl Spill {
    pub fn create(cache: &Path) -> Result<Spill> {
        static N: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let n = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let dir = cache.join(format!("pieces-{}-{n}", std::process::id()));
        Ok(Spill {
            dir,
            block_bits: DEFAULT_BLOCK_BITS,
            buffers: FxMap::default(),
            buffered: 0,
            limit: BUFFER_LIMIT,
            keep: false,
            orders: (0, 1),
            on_disk: Default::default(),
            done: false,
            pieces: 0,
            bytes: 0,
        })
    }

    /// The folder of its files, which goes with them.
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// Pieces kept in memory up to `budget` bytes (in their compact form); over it, they go to
    /// disk under `cache` as with [`Spill::create`].
    pub fn in_memory(cache: &Path, budget: usize) -> Result<Spill> {
        let mut s = Self::create(cache)?;
        s.limit = budget;
        s.keep = true;
        Ok(s)
    }

    /// Override the bucket block granularity (`2^block_bits x 2^block_bits` tiles, `0..=8`).
    pub fn with_block_bits(mut self, block_bits: u8) -> Result<Self> {
        if block_bits > MAX_BLOCK_BITS {
            bail!("block_bits must be 0..={MAX_BLOCK_BITS}, got {block_bits}");
        }
        if self.pieces > 0 {
            bail!("block_bits cannot be changed after pieces have been added");
        }
        self.block_bits = block_bits;
        Ok(self)
    }

    pub fn block_bits(&self) -> u8 {
        self.block_bits
    }

    /// Keep only the pieces of every `step`-th order from `first` up; the others are dropped here.
    pub fn with_order_step(mut self, first: u8, step: u8) -> Self {
        self.orders = (first, step.max(1));
        self
    }

    pub fn add(&mut self, pieces: Vec<Piece>) -> Result<()> {
        let (first, step) = self.orders;
        for ((k, face, ix, iy), f) in pieces {
            if k < first || (step > 1 && !(k - first).is_multiple_of(step)) {
                continue;
            }
            if let TileGeom::Full { nx, ny, m } = f.geom {
                // A block of covered tiles: a record in each bucket it reaches into.
                let shift = self.block_bits.min(k);
                for bx in ix >> shift..=(ix + nx - 1) >> shift {
                    for by in iy >> shift..=(iy + ny - 1) >> shift {
                        let (x0, y0) = (ix.max(bx << shift), iy.max(by << shift));
                        let (x1, y1) = ((ix + nx).min((bx + 1) << shift), (iy + ny).min((by + 1) << shift));
                        let part = TileGeom::Full { nx: x1 - x0, ny: y1 - y0, m };
                        self.put((k, face, x0, y0), &TileFeature { layer: f.layer, props: f.props, geom: part });
                        self.pieces += (x1 - x0) as u64 * (y1 - y0) as u64;
                    }
                }
            } else {
                self.put((k, face, ix, iy), &f);
                self.pieces += 1;
            }
        }
        if self.buffered > self.limit {
            self.flush()?;
        }
        Ok(())
    }

    fn put(&mut self, key: TileKey, f: &TileFeature) {
        let buf = self.buffers.entry(bucket_of(self.block_bits, key.0, key.1, key.2, key.3)).or_default();
        let before = buf.len();
        encode(buf, self.block_bits, key, f);
        let n = buf.len() - before;
        self.buffered += n;
        self.bytes += n as u64;
    }

    fn path(&self, b: (u8, u8, u32)) -> PathBuf {
        self.dir.join(format!("{}-{}-{}.bin", b.0, b.1, b.2))
    }

    /// Append every buffer to its bucket's file in parallel.
    fn flush(&mut self) -> Result<()> {
        let items: Vec<((u8, u8, u32), Vec<u8>)> = std::mem::take(&mut self.buffers).into_iter().collect();
        if !items.is_empty() {
            std::fs::create_dir_all(&self.dir)?;
        }
        for (b, _) in &items {
            self.on_disk.insert(*b);
        }
        let dir = &self.dir;
        items.into_par_iter().try_for_each(|(b, buf)| -> Result<()> {
            let path = dir.join(format!("{}-{}-{}.bin", b.0, b.1, b.2));
            let mut f = std::fs::OpenOptions::new().create(true).append(true).open(path)?;
            f.write_all(&buf)?;
            if buf.len() >= (1 << 20) {
                advise_evict_written(&f);
            }
            Ok(())
        })?;
        self.buffered = 0;
        Ok(())
    }

    pub fn finish(mut self) -> Result<Buckets> {
        if !self.keep {
            self.flush()?;
        }
        let mut mem = std::mem::take(&mut self.buffers);
        let mut keys: std::collections::BTreeSet<(u8, u8, u32)> = self.on_disk.clone();
        keys.extend(mem.keys().copied());
        let block_bits = self.block_bits;
        let list =
            keys.into_iter().map(|key| Bucket { key, block_bits, path: self.on_disk.contains(&key).then(|| self.path(key)), mem: mem.remove(&key).unwrap_or_default() }).collect();
        self.done = true;
        Ok(Buckets { dir: self.dir.clone(), list })
    }
}

impl Buckets {
    pub fn iter(&self) -> impl Iterator<Item = &Bucket> {
        self.list.iter()
    }

    pub fn len(&self) -> usize {
        self.list.len()
    }

    pub fn is_empty(&self) -> bool {
        self.list.is_empty()
    }

    /// Bytes read back from memory rather than disk.
    pub fn in_memory(&self) -> u64 {
        self.list.iter().map(|b| b.mem.len() as u64).sum()
    }
}

impl Drop for Buckets {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

impl Drop for Spill {
    fn drop(&mut self) {
        // A spill dropped without `finish` (on an error) leaves nothing behind.
        if !self.done {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }
}

impl Bucket {
    /// Size of the bucket: its file and what is in memory.
    pub fn bytes(&self) -> u64 {
        let file = self.path.as_ref().map_or(0, |p| std::fs::metadata(p).map(|m| m.len()).unwrap_or(0));
        file + self.mem.len() as u64
    }

    /// The pieces of the bucket, one for each tile.
    pub fn read(&self) -> Result<Vec<Piece>> {
        Ok(self.records()?.0.into_iter().flat_map(unfold).collect())
    }

    /// The pieces of the tiles that `keep` picks. Of the tiles with nothing but whole squares, and
    /// the same ones, only the first has its pieces; the others are told in [`Folded::same`]. A
    /// bucket with more than `limit` pieces comes whole, as from [`Bucket::read`].
    pub fn read_folded(&self, keep: impl Fn(TileKey) -> bool, limit: usize) -> Result<Folded> {
        let (mut records, has_full) = self.records()?;
        if !has_full {
            records.retain(|(key, _)| keep(*key));
            return Ok(Folded { pieces: records, ..Default::default() });
        }
        let (k, face, _) = self.key;
        let shift = self.block_bits.min(k);
        let side = 1usize << shift;
        let (bx, by) = self.origin();
        let cell = |ix: u32, iy: u32| (ix - bx) as usize * side + (iy - by) as usize;
        let key_of = |c: usize| (k, face, bx + (c / side) as u32, by + (c % side) as u32);

        // A tile's class: 0 with nothing yet; NONE when not kept; OWN with other pieces than
        // squares; else a number for the squares it has, by the records they are from.
        const NONE: u32 = u32::MAX;
        const OWN: u32 = u32::MAX - 1;
        let mut class: Vec<u32> = (0..side * side).map(|c| if keep(key_of(c)) { 0 } else { NONE }).collect();
        records.retain(|((_, _, ix, iy), f)| matches!(f.geom, TileGeom::Full { .. }) || class[cell(*ix, *iy)] != NONE);
        let mut total = 0;
        for ((_, _, ix, iy), f) in &records {
            if !matches!(f.geom, TileGeom::Full { .. }) {
                class[cell(*ix, *iy)] = OWN;
                total += 1;
            }
        }
        let mut next = 1;
        let mut finer: Vec<(u32, u32)> = vec![];
        for ((_, _, ix, iy), f) in &records {
            let TileGeom::Full { nx, ny, .. } = f.geom else { continue };
            finer.clear();
            for x in *ix..ix + nx {
                let from = cell(x, *iy);
                for c in &mut class[from..from + ny as usize] {
                    if *c == NONE {
                        continue;
                    }
                    total += 1;
                    if *c != OWN {
                        *c = match finer.iter().find(|(was, _)| was == c) {
                            Some((_, now)) => *now,
                            None => {
                                finer.push((*c, next));
                                next += 1;
                                next - 1
                            }
                        };
                    }
                }
            }
        }
        let fold = total <= limit;

        // The first tile of each class stands for it.
        let mut first: Vec<u32> = vec![u32::MAX; next as usize];
        let mut same: HashMap<TileKey, Vec<TileKey>> = HashMap::new();
        if fold {
            for (c, &cl) in class.iter().enumerate() {
                if cl == 0 || cl >= OWN {
                    continue;
                }
                let of = &mut first[cl as usize];
                if *of == u32::MAX {
                    *of = c as u32;
                } else {
                    same.entry(key_of(*of as usize)).or_default().push(key_of(c));
                }
            }
        }
        let mut pieces = Vec::with_capacity(records.len());
        for (key, f) in records {
            let TileGeom::Full { nx, ny, m } = f.geom else {
                pieces.push((key, f));
                continue;
            };
            for ix in key.2..key.2 + nx {
                for iy in key.3..key.3 + ny {
                    let c = cell(ix, iy);
                    let cl = class[c];
                    if cl == NONE || (fold && cl != OWN && first[cl as usize] != c as u32) {
                        continue;
                    }
                    pieces.push(((k, face, ix, iy), TileFeature { layer: f.layer, props: f.props, geom: full_square(m) }));
                }
            }
        }
        Ok(Folded { pieces, same })
    }

    /// The bucket's pieces as they were spilled, covered tiles in blocks, and whether any record
    /// is a [`TileGeom::Full`] block.
    fn records(&self) -> Result<(Vec<Piece>, bool)> {
        let file = match &self.path {
            Some(p) => {
                use std::io::Read;
                let mut f = std::fs::File::open(p)?;
                let len = f.metadata().map(|m| m.len() as usize).unwrap_or(0);
                let mut buf = Vec::with_capacity(len);
                f.read_to_end(&mut buf)?;
                advise_evict_read(&f);
                buf
            }
            None => vec![],
        };
        let mut has_full = false;
        let mut out = Vec::with_capacity((file.len() + self.mem.len()) / 32);
        self.decode_into(&file, &mut out, &mut has_full)?;
        self.decode_into(&self.mem, &mut out, &mut has_full)?;
        Ok((out, has_full))
    }

    pub fn block_bits(&self) -> u8 {
        self.block_bits
    }

    /// The lowest `ix` and `iy` of the bucket's tiles.
    fn origin(&self) -> (u32, u32) {
        let (k, _, block) = self.key;
        let shift = self.block_bits.min(k);
        let bits = k - shift;
        ((block >> bits) << shift, (block & ((1u32 << bits) - 1)) << shift)
    }

    fn decode_into(&self, data: &[u8], out: &mut Vec<Piece>, has_full: &mut bool) -> Result<()> {
        if data.is_empty() {
            return Ok(());
        }
        let (k, face, _) = self.key;
        let (bx, by) = self.origin();
        #[cfg(target_arch = "x86_64")]
        if std::is_x86_feature_detected!("avx2") {
            // SAFETY: AVX2 verified once per bucket; all inner calls stay in AVX2 target.
            return unsafe { decode_into_avx2(data, out, has_full, k, face, bx, by) };
        }
        let mut pos = 0;
        while pos < data.len() {
            let p = decode(data, &mut pos, k, face, bx, by)?;
            if matches!(p.1.geom, TileGeom::Full { .. }) {
                *has_full = true;
            }
            out.push(p);
        }
        Ok(())
    }
}

/// A size in bytes, with an optional unit K, M or G (powers of 1024).
pub fn parse_size(s: &str) -> Result<usize> {
    let s = s.trim();
    let (num, shift) = match s.chars().last().map(|c| c.to_ascii_uppercase()) {
        Some('K') => (&s[..s.len() - 1], 10),
        Some('M') => (&s[..s.len() - 1], 20),
        Some('G') => (&s[..s.len() - 1], 30),
        _ => (s, 0),
    };
    let n: usize = num.parse().map_err(|_| anyhow::anyhow!("not a size: {s:?} (e.g. 512M, 40G)"))?;
    Ok(n << shift)
}

fn put_u32(b: &mut Vec<u8>, v: u32) {
    b.extend_from_slice(&v.to_le_bytes());
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
unsafe fn fits_i16_avx2(pts: &[[i32; 2]]) -> bool {
    use std::arch::x86_64::*;
    let ptr = pts.as_ptr() as *const i32;
    let total = pts.len() * 2;
    let lo = _mm256_set1_epi32(i16::MIN as i32);
    let hi = _mm256_set1_epi32(i16::MAX as i32);
    let mut i = 0usize;
    while i + 8 <= total {
        let v = unsafe { _mm256_loadu_si256(ptr.add(i) as *const __m256i) };
        let too_hi = _mm256_cmpgt_epi32(v, hi);
        let too_lo = _mm256_cmpgt_epi32(lo, v);
        if _mm256_movemask_epi8(_mm256_or_si256(too_hi, too_lo)) != 0 {
            return false;
        }
        i += 8;
    }
    while i < total {
        let v = unsafe { *ptr.add(i) };
        if v < i16::MIN as i32 || v > i16::MAX as i32 {
            return false;
        }
        i += 1;
    }
    true
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
unsafe fn pack_i16_avx2(pts: &[[i32; 2]], dst: *mut u8) {
    use std::arch::x86_64::*;
    let src = pts.as_ptr() as *const i32;
    let total = pts.len() * 2;
    let mut i = 0usize;
    while i + 16 <= total {
        let v0 = unsafe { _mm256_loadu_si256(src.add(i) as *const __m256i) };
        let v1 = unsafe { _mm256_loadu_si256(src.add(i + 8) as *const __m256i) };
        // `_mm256_packs_epi32` packs lane-wise; permute64x4 fixes the lane order to [0,1,2,3].
        let packed = _mm256_permute4x64_epi64(_mm256_packs_epi32(v0, v1), 0xD8);
        unsafe { _mm256_storeu_si256(dst.add(i * 2) as *mut __m256i, packed) };
        i += 16;
    }
    while i < total {
        let bytes = unsafe { (*src.add(i) as i16).to_le_bytes() };
        unsafe {
            *dst.add(i * 2) = bytes[0];
            *dst.add(i * 2 + 1) = bytes[1];
        }
        i += 1;
    }
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
unsafe fn decode_pts_i16_avx2(raw: &[u8], n: usize) -> Vec<[i32; 2]> {
    use std::arch::x86_64::*;
    let mut out: Vec<[i32; 2]> = Vec::with_capacity(n);
    let src = raw.as_ptr();
    let dst = out.as_mut_ptr() as *mut i32;
    let total_i16 = n * 2;
    let mut i = 0usize;
    while i + 8 <= total_i16 {
        let v16 = unsafe { _mm_loadu_si128(src.add(i * 2) as *const __m128i) };
        let v32 = _mm256_cvtepi16_epi32(v16);
        unsafe { _mm256_storeu_si256(dst.add(i) as *mut __m256i, v32) };
        i += 8;
    }
    while i < total_i16 {
        let b0 = unsafe { *src.add(i * 2) };
        let b1 = unsafe { *src.add(i * 2 + 1) };
        unsafe { *dst.add(i) = i16::from_le_bytes([b0, b1]) as i32 };
        i += 1;
    }
    unsafe { out.set_len(n) };
    out
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
unsafe fn get_pts_avx2(d: &[u8], pos: &mut usize) -> Result<Vec<[i32; 2]>> {
    let n = get_u32(d, pos)? as usize;
    match get_u8(d, pos)? {
        0 => {
            let raw = take(d, pos, n * 4)?;
            Ok(unsafe { decode_pts_i16_avx2(raw, n) })
        }
        1 => {
            let raw = take(d, pos, n * 8)?;
            let mut out: Vec<[i32; 2]> = Vec::with_capacity(n);
            unsafe {
                std::ptr::copy_nonoverlapping(raw.as_ptr(), out.as_mut_ptr() as *mut u8, n * 8);
                out.set_len(n);
            }
            Ok(out)
        }
        t => bail!("unknown coord tag {t} in spilled pieces"),
    }
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
unsafe fn decode_into_avx2(data: &[u8], out: &mut Vec<Piece>, has_full: &mut bool, k: u8, face: u8, bx: u32, by: u32) -> Result<()> {
    let mut pos = 0;
    while pos < data.len() {
        let dx = get_u8(data, &mut pos)? as u32;
        let dy = get_u8(data, &mut pos)? as u32;
        let key = (k, face, bx | dx, by | dy);
        let layer = get_u8(data, &mut pos)?;
        let props = get_u32(data, &mut pos)?;
        let geom = match get_u8(data, &mut pos)? {
            0 => {
                let raw = take(data, &mut pos, 8)?;
                TileGeom::Point([i32::from_le_bytes(raw[..4].try_into().unwrap()), i32::from_le_bytes(raw[4..].try_into().unwrap())])
            }
            4 => {
                let raw = take(data, &mut pos, 4)?;
                TileGeom::Point([i16::from_le_bytes([raw[0], raw[1]]) as i32, i16::from_le_bytes([raw[2], raw[3]]) as i32])
            }
            5 => {
                let n = get_u32(data, &mut pos)? as usize;
                let raw = take(data, &mut pos, n * 8)?;
                let mut pts: Vec<[i32; 2]> = Vec::with_capacity(n);
                unsafe {
                    std::ptr::copy_nonoverlapping(raw.as_ptr(), pts.as_mut_ptr() as *mut u8, n * 8);
                    pts.set_len(n);
                }
                TileGeom::Points(pts)
            }
            1 => {
                let n = get_u32(data, &mut pos)? as usize;
                let mut lines = Vec::with_capacity(n);
                for _ in 0..n {
                    lines.push(unsafe { get_pts_avx2(data, &mut pos)? });
                }
                TileGeom::Lines(lines)
            }
            3 => {
                *has_full = true;
                let (nx, ny) = (get_u8(data, &mut pos)? as u32 + 1, get_u8(data, &mut pos)? as u32 + 1);
                TileGeom::Full { nx, ny, m: i32::from_le_bytes(take(data, &mut pos, 4)?.try_into()?) }
            }
            2 => {
                let n = get_u32(data, &mut pos)? as usize;
                let mut polys = Vec::with_capacity(n);
                for _ in 0..n {
                    let r = get_u32(data, &mut pos)? as usize;
                    let mut rings = Vec::with_capacity(r);
                    for _ in 0..r {
                        rings.push(unsafe { get_pts_avx2(data, &mut pos)? });
                    }
                    polys.push(rings);
                }
                TileGeom::Polygons(polys)
            }
            t => bail!("unknown geometry tag {t} in spilled pieces"),
        };
        out.push((key, TileFeature { layer, props, geom }));
    }
    Ok(())
}

fn put_pts(b: &mut Vec<u8>, pts: &[[i32; 2]]) {
    put_u32(b, pts.len() as u32);
    #[cfg(target_arch = "x86_64")]
    let fits_i16 = if pts.len() >= 4 && std::is_x86_feature_detected!("avx2") {
        // SAFETY: AVX2 support verified at runtime; `pts` is a valid slice of `[i32; 2]`.
        unsafe { fits_i16_avx2(pts) }
    } else {
        pts.iter().all(|p| i16::try_from(p[0]).is_ok() && i16::try_from(p[1]).is_ok())
    };
    #[cfg(not(target_arch = "x86_64"))]
    let fits_i16 = pts.iter().all(|p| i16::try_from(p[0]).is_ok() && i16::try_from(p[1]).is_ok());

    if fits_i16 {
        b.push(0);
        let byte_len = pts.len() * 4;
        b.reserve(byte_len);
        #[cfg(target_arch = "x86_64")]
        if pts.len() >= 8 && std::is_x86_feature_detected!("avx2") {
            let old = b.len();
            // SAFETY: reserved `byte_len` bytes, AVX2 verified, little-endian x86_64.
            unsafe {
                pack_i16_avx2(pts, b.as_mut_ptr().add(old));
                b.set_len(old + byte_len);
            }
            return;
        }
        for p in pts {
            b.extend_from_slice(&(p[0] as i16).to_le_bytes());
            b.extend_from_slice(&(p[1] as i16).to_le_bytes());
        }
    } else {
        b.push(1);
        let byte_len = pts.len() * 8;
        b.reserve(byte_len);
        #[cfg(target_endian = "little")]
        {
            let old = b.len();
            // SAFETY: `[i32; 2]` has no padding and is little-endian; `byte_len` bytes reserved.
            unsafe {
                std::ptr::copy_nonoverlapping(pts.as_ptr() as *const u8, b.as_mut_ptr().add(old), byte_len);
                b.set_len(old + byte_len);
            }
        }
        #[cfg(not(target_endian = "little"))]
        for p in pts {
            b.extend_from_slice(&p[0].to_le_bytes());
            b.extend_from_slice(&p[1].to_le_bytes());
        }
    }
}

fn encode(b: &mut Vec<u8>, block_bits: u8, key: (u8, u8, u32, u32), f: &TileFeature) {
    let shift = block_bits.min(key.0);
    let mask = (1u32 << shift) - 1;
    b.push((key.2 & mask) as u8);
    b.push((key.3 & mask) as u8);
    b.push(f.layer);
    put_u32(b, f.props);
    match &f.geom {
        TileGeom::Point(p) => {
            if let (Ok(x), Ok(y)) = (i16::try_from(p[0]), i16::try_from(p[1])) {
                b.push(4);
                b.extend_from_slice(&x.to_le_bytes());
                b.extend_from_slice(&y.to_le_bytes());
            } else {
                b.push(0);
                b.extend_from_slice(&p[0].to_le_bytes());
                b.extend_from_slice(&p[1].to_le_bytes());
            }
        }
        TileGeom::Points(ps) => {
            b.push(5);
            put_u32(b, ps.len() as u32);
            for v in ps.iter().flatten() {
                b.extend_from_slice(&v.to_le_bytes());
            }
        }
        TileGeom::Lines(ls) => {
            b.push(1);
            put_u32(b, ls.len() as u32);
            for l in ls {
                put_pts(b, l);
            }
        }
        TileGeom::Polygons(ps) => {
            b.push(2);
            put_u32(b, ps.len() as u32);
            for rings in ps {
                put_u32(b, rings.len() as u32);
                for r in rings {
                    put_pts(b, r);
                }
            }
        }
        // Within a bucket: up to 256 tiles each way, written less one.
        TileGeom::Full { nx, ny, m } => {
            b.push(3);
            b.push((nx - 1) as u8);
            b.push((ny - 1) as u8);
            b.extend_from_slice(&m.to_le_bytes());
        }
    }
}

fn take<'a>(d: &'a [u8], pos: &mut usize, n: usize) -> Result<&'a [u8]> {
    if *pos + n > d.len() {
        bail!("spilled pieces cut short");
    }
    let s = &d[*pos..*pos + n];
    *pos += n;
    Ok(s)
}

fn get_u8(d: &[u8], pos: &mut usize) -> Result<u8> {
    Ok(take(d, pos, 1)?[0])
}

fn get_u32(d: &[u8], pos: &mut usize) -> Result<u32> {
    Ok(u32::from_le_bytes(take(d, pos, 4)?.try_into()?))
}

fn get_pts(d: &[u8], pos: &mut usize) -> Result<Vec<[i32; 2]>> {
    let n = get_u32(d, pos)? as usize;
    match get_u8(d, pos)? {
        0 => {
            let raw = take(d, pos, n * 4)?;
            #[cfg(target_arch = "x86_64")]
            if n >= 4 && std::is_x86_feature_detected!("avx2") {
                // SAFETY: AVX2 verified at runtime; `raw.len() == n * 4`.
                return Ok(unsafe { decode_pts_i16_avx2(raw, n) });
            }
            let mut out = Vec::with_capacity(n);
            for c in raw.chunks_exact(4) {
                out.push([i16::from_le_bytes([c[0], c[1]]) as i32, i16::from_le_bytes([c[2], c[3]]) as i32]);
            }
            Ok(out)
        }
        1 => {
            let raw = take(d, pos, n * 8)?;
            #[cfg(target_endian = "little")]
            {
                let mut out: Vec<[i32; 2]> = Vec::with_capacity(n);
                // SAFETY: `[i32; 2]` has no padding and is little-endian; `raw.len() == n * 8`.
                unsafe {
                    std::ptr::copy_nonoverlapping(raw.as_ptr(), out.as_mut_ptr() as *mut u8, n * 8);
                    out.set_len(n);
                }
                Ok(out)
            }
            #[cfg(not(target_endian = "little"))]
            Ok(raw.chunks_exact(8).map(|c| [i32::from_le_bytes(c[..4].try_into().unwrap()), i32::from_le_bytes(c[4..].try_into().unwrap())]).collect())
        }
        t => bail!("unknown coord tag {t} in spilled pieces"),
    }
}

fn decode(d: &[u8], pos: &mut usize, k: u8, face: u8, bx: u32, by: u32) -> Result<Piece> {
    let dx = get_u8(d, pos)? as u32;
    let dy = get_u8(d, pos)? as u32;
    let key = (k, face, bx | dx, by | dy);
    let layer = get_u8(d, pos)?;
    let props = get_u32(d, pos)?;
    let geom = match get_u8(d, pos)? {
        0 => {
            let raw = take(d, pos, 8)?;
            TileGeom::Point([i32::from_le_bytes(raw[..4].try_into().unwrap()), i32::from_le_bytes(raw[4..].try_into().unwrap())])
        }
        4 => {
            let raw = take(d, pos, 4)?;
            TileGeom::Point([i16::from_le_bytes([raw[0], raw[1]]) as i32, i16::from_le_bytes([raw[2], raw[3]]) as i32])
        }
        5 => {
            let n = get_u32(d, pos)? as usize;
            let raw = take(d, pos, n * 8)?;
            let v = |b: &[u8]| i32::from_le_bytes(b.try_into().unwrap());
            TileGeom::Points(raw.chunks_exact(8).map(|c| [v(&c[..4]), v(&c[4..])]).collect())
        }
        1 => {
            let n = get_u32(d, pos)?;
            TileGeom::Lines((0..n).map(|_| get_pts(d, pos)).collect::<Result<_>>()?)
        }
        3 => {
            let (nx, ny) = (get_u8(d, pos)? as u32 + 1, get_u8(d, pos)? as u32 + 1);
            TileGeom::Full { nx, ny, m: i32::from_le_bytes(take(d, pos, 4)?.try_into()?) }
        }
        2 => {
            let n = get_u32(d, pos)?;
            TileGeom::Polygons(
                (0..n)
                    .map(|_| {
                        let r = get_u32(d, pos)?;
                        (0..r).map(|_| get_pts(d, pos)).collect::<Result<Vec<_>>>()
                    })
                    .collect::<Result<_>>()?,
            )
        }
        t => bail!("unknown geometry tag {t} in spilled pieces"),
    };
    Ok((key, TileFeature { layer, props, geom }))
}

/// Remove scratch files that runs no longer alive left in `cache` (a run that was killed cannot
/// clean up after itself). Names carry the process ID: nodes-PID-*, pieces-PID-*, face*-PID.tiles.
pub fn sweep(cache: &Path) -> Result<u64> {
    let mut removed = 0;
    let Ok(entries) = std::fs::read_dir(cache) else { return Ok(0) };
    for e in entries {
        let e = e?;
        let name = e.file_name().to_string_lossy().to_string();
        let pid = if let Some(rest) =
            name.strip_prefix("nodes-").or_else(|| name.strip_prefix("pieces-")).or_else(|| name.strip_prefix("members-")).or_else(|| name.strip_prefix("coasts-"))
        {
            rest.split('-').next().and_then(|p| p.parse::<u32>().ok())
        } else if name.starts_with("face") && name.ends_with(".tiles") {
            name.trim_end_matches(".tiles").rsplit('-').next().and_then(|p| p.parse::<u32>().ok())
        } else {
            None
        };
        let Some(pid) = pid else { continue };
        if crate::os::alive(pid) {
            continue;
        }
        let p = e.path();
        if p.is_dir() {
            std::fs::remove_dir_all(&p)?
        } else {
            std::fs::remove_file(&p)?
        }
        removed += 1;
    }
    Ok(removed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn put_get_pts_i16_and_i32_roundtrip() {
        for len in 0..=33usize {
            let pts_i16: Vec<[i32; 2]> = (0..len)
                .map(|i| {
                    let v = match i % 5 {
                        0 => i16::MIN as i32,
                        1 => i16::MAX as i32,
                        2 => 0,
                        3 => -((i as i32) * 37),
                        _ => (i as i32) * 113,
                    };
                    [v, -v.saturating_add(1).clamp(i16::MIN as i32, i16::MAX as i32)]
                })
                .collect();
            let mut buf = Vec::new();
            put_pts(&mut buf, &pts_i16);
            assert_eq!(buf[4], 0, "expected i16 tag for len={len}");
            let mut pos = 0;
            let got = get_pts(&buf, &mut pos).unwrap();
            assert_eq!(pos, buf.len());
            assert_eq!(got, pts_i16);

            if len > 0 {
                for &edge in &[i16::MIN as i32 - 1, i16::MAX as i32 + 1, i32::MIN, i32::MAX] {
                    let mut pts_i32 = pts_i16.clone();
                    pts_i32[len - 1][1] = edge;
                    let mut buf32 = Vec::new();
                    put_pts(&mut buf32, &pts_i32);
                    assert_eq!(buf32[4], 1, "expected i32 tag for len={len}, edge={edge}");
                    let mut pos32 = 0;
                    let got32 = get_pts(&buf32, &mut pos32).unwrap();
                    assert_eq!(pos32, buf32.len());
                    assert_eq!(got32, pts_i32);
                }
            }
        }
    }
}
