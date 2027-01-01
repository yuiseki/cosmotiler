//! Node locations on disk: the RAM holds a small page index, the OS page cache the pages in use,
//! and the SSD the rest.
//!
//! Nodes (appended in increasing ID order) are grouped into 64-ID bitmap chunks (`chunk = id / 64`,
//! `bit = id % 64`) and packed into compact pages of up to 8 chunks (~1.5-2.5 KB, fitting inside a
//! single 4 KB OS page). Within each chunk, the first node is stored as raw `[i32; 2]` (1e-7 deg)
//! and subsequent nodes are delta-encoded with ZigZag varints (~3.5-4.5 bytes/node on planet data,
//! cutting `nodes.bin` roughly in half compared to raw 8-byte coordinates so far more of the file
//! fits in the OS page cache).
//! The file is removed when the store is dropped.

use std::fs::File;
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};

use anyhow::{Result, bail};
use memmap2::{Advice, Mmap};

use crate::geom::Pt;

// Pack as many 64-ID chunks as fit into a single 4 KB OS page (4096-byte aligned) so no chunk
// header or payload ever straddles two 4 KB OS pages under random mmap lookups.
const OS_PAGE_BYTES: usize = 4096;
const CHUNK_HEADER_BYTES: usize = 4 + 8 + 2; // delta (u32) + mask (u64) + byte_offset (u16)
const MAX_CHUNKS_PER_PAGE: usize = 48;
/// Trailing zero bytes per page so 64-bit unaligned bit-reads never overrun the page buffer.
const BIT_PAD_BYTES: usize = 8;

/// LSB-first bit writer for compact, branch-light adaptive delta encoding of node coordinates.
struct BitWriter<'a> {
    out: &'a mut Vec<u8>,
    acc: u64,
    bits: u32,
}

impl<'a> BitWriter<'a> {
    fn new(out: &'a mut Vec<u8>) -> Self {
        Self { out, acc: 0, bits: 0 }
    }

    #[inline]
    fn write(&mut self, val: u32, n: u32) {
        self.acc |= (val as u64) << self.bits;
        self.bits += n;
        while self.bits >= 8 {
            self.out.push(self.acc as u8);
            self.acc >>= 8;
            self.bits -= 8;
        }
    }

    fn finish(self) {
        if self.bits > 0 {
            self.out.push(self.acc as u8);
        }
    }
}

#[inline]
fn zigzag_enc(v: i32) -> u32 {
    ((v << 1) ^ (v >> 31)) as u32
}

#[inline]
fn zigzag_dec(z: u32) -> i32 {
    ((z >> 1) as i32) ^ -((z & 1) as i32)
}

/// Choose base bit-width `k in 0..=15` minimizing total bits for a chunk's ZigZag deltas under
/// 2-bit width selector coding (`00`: `k`, `01`: `k+4`, `10`: `k+8`, `11`: `32`), using a 1-pass
/// bit-length histogram.
fn best_k(vals: &[u32]) -> u8 {
    let mut hist = [0u16; 33];
    for &z in vals {
        hist[(32 - z.leading_zeros()) as usize] += 1;
    }
    // Prefix sums: cum[b] = count of values with bit_len <= b.
    let mut cum = [0u16; 33];
    let mut acc = 0u16;
    for b in 0..=32 {
        acc += hist[b];
        cum[b] = acc;
    }
    let total_n = acc as u32;
    let mut best_k = 8u8;
    let mut best_bits = u32::MAX;
    for k in 0u8..=15u8 {
        let ku = k as usize;
        let c0 = cum[ku] as u32;
        let c1 = (cum[ku + 4] as u32) - c0;
        let c2 = (cum[ku + 8] as u32) - (cum[ku + 4] as u32);
        let c3 = total_n - (cum[ku + 8] as u32);
        let bits = c0 * (k as u32) + c1 * (k as u32 + 4) + c2 * (k as u32 + 8) + c3 * 32;
        if bits < best_bits {
            best_bits = bits;
            best_k = k;
        }
    }
    best_k
}

#[inline]
fn write_adaptive(bw: &mut BitWriter<'_>, z: u32, k: u32) {
    let m0 = if k == 0 { 0 } else { (1u32 << k) - 1 };
    if z <= m0 {
        bw.write(0, 2);
        if k > 0 {
            bw.write(z, k);
        }
    } else if z < (1u32 << (k + 4)) {
        bw.write(1, 2);
        bw.write(z, k + 4);
    } else if z < (1u32 << (k + 8)) {
        bw.write(2, 2);
        bw.write(z, k + 8);
    } else {
        bw.write(3, 2);
        bw.write(z, 32);
    }
}

/// Single-load branchless decode of 2-bit width selector + up to 32-bit ZigZag delta
/// (max `7 + 2 + 32 = 41 <= 64` bits, always fits in one unaligned `u64` read).
#[inline]
fn read_adaptive(buf: &[u8], bit_pos: &mut usize, k: u32) -> i32 {
    let byte = *bit_pos >> 3;
    let shift = *bit_pos & 7;
    let w = u64::from_le_bytes(buf[byte..byte + 8].try_into().unwrap()) >> shift;
    let sel = (w & 3) as u32;
    let n = if sel == 3 { 32 } else { k + (sel << 2) };
    *bit_pos += 2 + n as usize;
    let mask = if n == 32 { u32::MAX as u64 } else { (1u64 << n) - 1 };
    zigzag_dec(((w >> 2) & mask) as u32)
}

pub struct NodeWriter {
    path: PathBuf,
    out: Option<BufWriter<File>>,
    done: bool,
    /// First chunk ID of each 4 KB OS-aligned page; page `i` starts at byte offset `i << 12`.
    index: Vec<i64>,
    count: u64,
    last: Option<i64>,
    // Current page accumulator.
    page_base_chunk: i64,
    page_deltas: Vec<u32>,
    page_masks: Vec<u64>,
    page_byte_offsets: Vec<u16>,
    page_bytes: Vec<u8>,
    // Current 64-ID chunk accumulator.
    cur_chunk: Option<i64>,
    cur_mask: u64,
    cur_coords: Vec<[i32; 2]>,
    cur_encoded: Vec<u8>,
}

pub struct NodeStore {
    path: PathBuf,
    map: Option<Mmap>,
    /// First chunk ID of each 4 KB OS-aligned page; page `i` starts at byte offset `i << 12`.
    index: Vec<i64>,
    count: u64,
}

/// Pre-encoded nodes from one PBF block: interior 64-ID chunks are bit-packed in parallel on
/// Rayon workers, while boundary chunks (`head`, `tail`) stay raw so `NodeWriter` can merge
/// chunks that straddle block boundaries.
pub struct EncodedNodeBlock {
    pub count: u64,
    pub bounds: crate::vector::geom::Rect,
    head: Vec<(i64, i32, i32)>,
    chunks: Vec<(i64, u64, Vec<u8>)>,
    tail: Vec<(i64, i32, i32)>,
}

fn encode_chunk_coords(coords: &[[i32; 2]], out: &mut Vec<u8>) {
    out.clear();
    let first = coords[0];
    out.extend_from_slice(&first[0].to_le_bytes());
    out.extend_from_slice(&first[1].to_le_bytes());
    let n_rest = coords.len() - 1;
    if n_rest > 0 {
        let mut dlons = [0u32; 63];
        let mut dlats = [0u32; 63];
        let (mut prev_lon, mut prev_lat) = (first[0], first[1]);
        for (i, &[lon, lat]) in coords[1..].iter().enumerate() {
            dlons[i] = zigzag_enc(lon.wrapping_sub(prev_lon));
            dlats[i] = zigzag_enc(lat.wrapping_sub(prev_lat));
            prev_lon = lon;
            prev_lat = lat;
        }
        let k_lon = best_k(&dlons[..n_rest]);
        let k_lat = best_k(&dlats[..n_rest]);
        out.push(k_lon | (k_lat << 4));
        let mut bw = BitWriter::new(out);
        for i in 0..n_rest {
            write_adaptive(&mut bw, dlons[i], k_lon as u32);
            write_adaptive(&mut bw, dlats[i], k_lat as u32);
        }
        bw.finish();
    } else {
        out.push(0);
    }
}

impl NodeStore {
    /// Pre-encode a single PBF block's sorted nodes into an [`EncodedNodeBlock`] on a worker thread.
    pub fn encode_block(nodes: &[(i64, i32, i32)]) -> Result<EncodedNodeBlock> {
        let mut b = crate::vector::geom::Rect { x0: f64::MAX, y0: f64::MAX, x1: f64::MIN, y1: f64::MIN };
        if nodes.is_empty() {
            return Ok(EncodedNodeBlock { count: 0, bounds: b, head: vec![], chunks: vec![], tail: vec![] });
        }
        let mut prev_id = i64::MIN;
        for &(id, lon, lat) in nodes {
            if prev_id != i64::MIN && id <= prev_id {
                bail!("node IDs not in increasing order: {id} after {prev_id}");
            }
            prev_id = id;
            let (x, y) = (lon as f64 * 1e-7, lat as f64 * 1e-7);
            b.x0 = b.x0.min(x);
            b.y0 = b.y0.min(y);
            b.x1 = b.x1.max(x);
            b.y1 = b.y1.max(y);
        }
        let first_chunk = nodes[0].0.div_euclid(64);
        let last_chunk = nodes[nodes.len() - 1].0.div_euclid(64);
        if first_chunk == last_chunk {
            return Ok(EncodedNodeBlock { count: nodes.len() as u64, bounds: b, head: nodes.to_vec(), chunks: vec![], tail: vec![] });
        }
        let head_end = nodes.partition_point(|&(id, _, _)| id.div_euclid(64) == first_chunk);
        let tail_start = nodes.partition_point(|&(id, _, _)| id.div_euclid(64) < last_chunk);
        let head = nodes[..head_end].to_vec();
        let tail = nodes[tail_start..].to_vec();
        let mid = &nodes[head_end..tail_start];
        let mut chunks = Vec::with_capacity(mid.len() / 40 + 4);
        let mut coords: Vec<[i32; 2]> = Vec::with_capacity(64);
        let mut i = 0;
        while i < mid.len() {
            let chunk = mid[i].0.div_euclid(64);
            let mut mask = 0u64;
            coords.clear();
            while i < mid.len() && mid[i].0.div_euclid(64) == chunk {
                let (id, lon, lat) = mid[i];
                mask |= 1u64 << (id.rem_euclid(64) as u32);
                coords.push([lon, lat]);
                i += 1;
            }
            let mut enc = Vec::with_capacity(coords.len() * 4 + 12);
            encode_chunk_coords(&coords, &mut enc);
            chunks.push((chunk, mask, enc));
        }
        Ok(EncodedNodeBlock { count: nodes.len() as u64, bounds: b, head, chunks, tail })
    }

    /// A new, empty store in `dir` (a fast disk).
    pub fn create(dir: &Path) -> Result<NodeWriter> {
        std::fs::create_dir_all(dir)?;
        let path = dir.join(format!("nodes-{}-{}.bin", std::process::id(), unique()));
        let out = BufWriter::with_capacity(1 << 22, File::create(&path)?);
        Ok(NodeWriter {
            path,
            out: Some(out),
            done: false,
            index: vec![],
            count: 0,
            last: None,
            page_base_chunk: 0,
            page_deltas: Vec::with_capacity(MAX_CHUNKS_PER_PAGE),
            page_masks: Vec::with_capacity(MAX_CHUNKS_PER_PAGE),
            page_byte_offsets: Vec::with_capacity(MAX_CHUNKS_PER_PAGE),
            page_bytes: Vec::with_capacity(OS_PAGE_BYTES),
            cur_chunk: None,
            cur_mask: 0,
            cur_coords: Vec::with_capacity(64),
            cur_encoded: Vec::with_capacity(640),
        })
    }

    pub fn len(&self) -> u64 {
        self.count
    }

    pub fn is_empty(&self) -> bool {
        self.count == 0
    }

    pub fn index_bytes(&self) -> usize {
        self.index.len() * std::mem::size_of::<i64>()
    }

    pub fn file_bytes(&self) -> usize {
        self.map.as_ref().map_or(0, |m| m.len())
    }

    /// Create a reusable stack-local cursor (~640 B) that caches the last visited 4 KB page and
    /// lazily decoded 64-ID chunk across consecutive way lookups.
    pub fn cursor(&self) -> NodeCursor<'_> {
        NodeCursor {
            store: self,
            page_base_chunk: 0,
            page_next_chunk: 0,
            page_off: 0,
            page_count: 0,
            cur_chunk: i64::MIN,
            cur_mask: 0,
            cur_k_lon: 0,
            cur_k_lat: 0,
            cur_bit_pos: 0,
            decoded_len: 0,
            coords: [[0; 2]; 64],
        }
    }

    /// The pages that hold the nodes `refs`, in the file's order and each once. A node that is not
    /// in the store may name the page it would be in.
    pub fn pages_of(&self, refs: &[i64], pages: &mut Vec<u32>) {
        pages.clear();
        // Nodes that follow each other are mostly in one page: it is looked up once.
        let (mut from, mut to) = (0, 0);
        for id in refs {
            let chunk = id.div_euclid(64);
            if chunk >= from && chunk < to {
                continue;
            }
            let Some(page) = self.index.partition_point(|&c| c <= chunk).checked_sub(1) else { continue };
            from = self.index[page];
            to = self.index.get(page + 1).copied().unwrap_or(i64::MAX);
            pages.push(page as u32);
        }
        pages.sort_unstable();
        pages.dedup();
    }

    /// Ask the kernel for the pages that hold the nodes `refs`, all at once and without waiting,
    /// so that looking the nodes up does not wait for the disk one page after the other. Does
    /// nothing while the pages are in memory anyway. `pages` is a buffer to use again.
    pub fn read_ahead(&self, refs: &[i64], pages: &mut Vec<u32>) {
        pages.clear();
        #[cfg(target_os = "linux")]
        if let Some(map) = self.map.as_ref()
            && !self.mostly_in_memory(map, refs)
        {
            self.pages_of(refs, pages);
            for run in pages.chunk_by(|a, b| a + 1 == *b) {
                let start = run[0] as usize * OS_PAGE_BYTES;
                let len = (run.len() * OS_PAGE_BYTES).min(map.len() - start);
                // Only advice: without it the pages are read when they are touched.
                let _ = map.advise_range(Advice::WillNeed, start, len);
            }
        }
    }

    /// Whether the pages of a sample of `refs` are in the page cache but for a few. To ask for a
    /// page costs a search and a system call, which are lost where the file fits into memory.
    #[cfg(target_os = "linux")]
    fn mostly_in_memory(&self, map: &Mmap, refs: &[i64]) -> bool {
        const SAMPLE: usize = 32;
        unsafe extern "C" {
            fn mincore(addr: *mut std::ffi::c_void, length: usize, vec: *mut u8) -> i32;
        }
        let (mut asked, mut absent) = (0, 0);
        for id in refs.iter().step_by(refs.len().div_ceil(SAMPLE).max(1)) {
            let Some(page) = self.index.partition_point(|&c| c <= id.div_euclid(64)).checked_sub(1) else { continue };
            let mut state = 0u8;
            // Safety: the address is that of a page of the map, and one page needs one byte of state.
            let failed = unsafe { mincore(map.as_ptr().add(page * OS_PAGE_BYTES) as *mut _, 1, &mut state) } != 0;
            asked += 1;
            absent += usize::from(failed || state & 1 == 0);
        }
        absent * 16 <= asked
    }

    /// Look up all node IDs in `refs`, writing `[lon, lat]` (1e-7 deg) into `out`.
    /// Reuses the decoded chunk state across consecutive IDs in the same 64-ID chunk (very common
    /// for building rings and roads), avoiding repeated index binary searches and re-decodes.
    /// Returns `false` if any node ID is missing.
    pub fn get_raw_into(&self, refs: &[i64], out: &mut Vec<[i32; 2]>) -> bool {
        self.cursor().get_raw_into(refs, out)
    }

    /// Raw longitude and latitude of a node, in 1e-7 degrees.
    pub fn get_raw(&self, id: i64) -> Option<[i32; 2]> {
        let mut out = Vec::with_capacity(1);
        if self.get_raw_into(&[id], &mut out) { Some(out[0]) } else { None }
    }

    /// Longitude and latitude of a node, in degrees.
    pub fn get(&self, id: i64) -> Option<Pt> {
        self.get_raw(id).map(|[lon, lat]| [lon as f64 * 1e-7, lat as f64 * 1e-7])
    }
}

/// Reusable per-worker lookup cursor over a [`NodeStore`].
/// Caches the last visited 4 KB OS page (up to 48 chunks / 3,072 node IDs) and lazily decodes
/// the active 64-ID chunk into a 512-byte stack array so descending IDs, repeated nodes, closed
/// rings, and adjacent ways in the same PBF block avoid repeated index binary searches and
/// redundant bit-decoding.
pub struct NodeCursor<'a> {
    store: &'a NodeStore,
    page_base_chunk: i64,
    page_next_chunk: i64,
    page_off: usize,
    page_count: usize,
    cur_chunk: i64,
    cur_mask: u64,
    cur_k_lon: u32,
    cur_k_lat: u32,
    cur_bit_pos: usize,
    decoded_len: u32,
    coords: [[i32; 2]; 64],
}

impl<'a> NodeCursor<'a> {
    /// Look up all node IDs in `refs`, writing `[lon, lat]` (1e-7 deg) into `out`.
    /// Returns `false` if any node ID is missing.
    pub fn get_raw_into(&mut self, refs: &[i64], out: &mut Vec<[i32; 2]>) -> bool {
        out.clear();
        let Some(map) = self.store.map.as_ref() else {
            return refs.is_empty();
        };
        if refs.is_empty() {
            return true;
        }
        out.reserve(refs.len());

        // Closed rings (~70-80% of OSM ways) repeat their first node at the end; skip the
        // redundant closing lookup and copy `out[0]` once the ring prefix succeeds.
        let closed_dup = refs.len() >= 2 && refs[refs.len() - 1] == refs[0];
        let lookup_refs = if closed_dup { &refs[..refs.len() - 1] } else { refs };

        for &id in lookup_refs {
            let chunk = id.div_euclid(64);
            let bit = id.rem_euclid(64) as u32;
            if chunk != self.cur_chunk {
                if !self.load_chunk(map, chunk, bit) {
                    return false;
                }
            } else if (self.cur_mask >> bit) & 1 == 0 {
                return false;
            }
            let rank = (self.cur_mask & ((1u64 << bit) - 1)).count_ones() as usize;
            if rank >= self.decoded_len as usize {
                let [mut lon, mut lat] = self.coords[self.decoded_len as usize - 1];
                let mut bit_pos = self.cur_bit_pos;
                let k_lon = self.cur_k_lon;
                let k_lat = self.cur_k_lat;
                for r in self.decoded_len as usize..=rank {
                    lon = lon.wrapping_add(read_adaptive(map, &mut bit_pos, k_lon));
                    lat = lat.wrapping_add(read_adaptive(map, &mut bit_pos, k_lat));
                    self.coords[r] = [lon, lat];
                }
                self.cur_bit_pos = bit_pos;
                self.decoded_len = (rank + 1) as u32;
            }
            out.push(self.coords[rank]);
        }

        if closed_dup {
            out.push(out[0]);
        }
        true
    }

    #[inline]
    fn load_chunk(&mut self, map: &[u8], chunk: i64, bit: u32) -> bool {
        // Fast path: reuse the cached 4 KB page if `chunk` falls within [page_base_chunk, page_next_chunk).
        if self.page_count == 0 || chunk < self.page_base_chunk || chunk >= self.page_next_chunk {
            let Some(page) = self.store.index.partition_point(|&c| c <= chunk).checked_sub(1) else {
                return false;
            };
            self.page_base_chunk = self.store.index[page];
            self.page_next_chunk = self.store.index.get(page + 1).copied().unwrap_or(i64::MAX);
            self.page_off = page << 12;
            self.page_count = u16::from_le_bytes([map[self.page_off], map[self.page_off + 1]]) as usize;
        }
        let Ok(delta) = chunk.checked_sub(self.page_base_chunk).ok_or(()).and_then(|d| u32::try_from(d).map_err(|_| ())) else {
            return false;
        };
        let p = &map[self.page_off..];
        let count = self.page_count;
        let deltas_start = 2;
        let masks_start = deltas_start + count * 4;
        let offsets_start = masks_start + count * 8;
        let coords_start = offsets_start + count * 2;
        let deltas = &p[deltas_start..masks_start];

        // O(1) direct probe for dense pages where chunk deltas are 0, 1, 2, ...
        let du = delta as usize;
        let ci = if du < count && u32::from_le_bytes(deltas[du * 4..du * 4 + 4].try_into().unwrap()) == delta {
            du
        } else {
            let (mut lo, mut hi) = (0usize, count);
            let mut found = None;
            while lo < hi {
                let mid = (lo + hi) / 2;
                let d = u32::from_le_bytes(deltas[mid * 4..mid * 4 + 4].try_into().unwrap());
                if d < delta {
                    lo = mid + 1;
                } else if d > delta {
                    hi = mid;
                } else {
                    found = Some(mid);
                    break;
                }
            }
            let Some(ci) = found else { return false };
            ci
        };

        let mask = u64::from_le_bytes(p[masks_start + ci * 8..masks_start + (ci + 1) * 8].try_into().unwrap());
        if (mask >> bit) & 1 == 0 {
            return false;
        }
        let base_byte = u16::from_le_bytes([p[offsets_start + ci * 2], p[offsets_start + ci * 2 + 1]]) as usize;
        let chunk_start = self.page_off + coords_start + base_byte;
        let lon0 = i32::from_le_bytes(map[chunk_start..chunk_start + 4].try_into().unwrap());
        let lat0 = i32::from_le_bytes(map[chunk_start + 4..chunk_start + 8].try_into().unwrap());
        let kb = map[chunk_start + 8];

        self.cur_chunk = chunk;
        self.cur_mask = mask;
        self.cur_k_lon = (kb & 0x0f) as u32;
        self.cur_k_lat = (kb >> 4) as u32;
        self.cur_bit_pos = (chunk_start + 9) * 8;
        self.coords[0] = [lon0, lat0];
        self.decoded_len = 1;
        true
    }
}

impl NodeWriter {
    fn flush_chunk(&mut self) -> Result<()> {
        let Some(chunk) = self.cur_chunk.take() else { return Ok(()) };
        encode_chunk_coords(&self.cur_coords, &mut self.cur_encoded);
        let mask = self.cur_mask;
        self.cur_mask = 0;
        self.cur_coords.clear();
        let enc = std::mem::take(&mut self.cur_encoded);
        self.push_encoded_chunk(chunk, mask, &enc)?;
        self.cur_encoded = enc;
        Ok(())
    }

    fn push_encoded_chunk(&mut self, chunk: i64, mask: u64, enc: &[u8]) -> Result<()> {
        if !self.page_deltas.is_empty() {
            let delta_fits = chunk.checked_sub(self.page_base_chunk).and_then(|d| u32::try_from(d).ok()).is_some();
            let next_len = 2 + (self.page_deltas.len() + 1) * CHUNK_HEADER_BYTES + self.page_bytes.len() + enc.len() + BIT_PAD_BYTES;
            if self.page_deltas.len() >= MAX_CHUNKS_PER_PAGE || !delta_fits || next_len > OS_PAGE_BYTES {
                self.flush_page(true)?;
            }
        }
        if self.page_deltas.is_empty() {
            self.page_base_chunk = chunk;
        }
        let delta = (chunk - self.page_base_chunk) as u32;
        self.page_deltas.push(delta);
        self.page_masks.push(mask);
        self.page_byte_offsets.push(self.page_bytes.len() as u16);
        self.page_bytes.extend_from_slice(enc);
        Ok(())
    }

    /// Append a pre-encoded block from [`NodeStore::encode_block`].
    pub fn append_encoded(&mut self, blk: EncodedNodeBlock) -> Result<()> {
        if blk.count == 0 {
            return Ok(());
        }
        self.append(&blk.head)?;
        if !blk.chunks.is_empty() {
            self.flush_chunk()?;
            for (chunk, mask, enc) in blk.chunks {
                let first_bit = mask.trailing_zeros() as i64;
                let last_bit = (63 - mask.leading_zeros()) as i64;
                let first_id = chunk * 64 + first_bit;
                let last_id = chunk * 64 + last_bit;
                if self.last.is_some_and(|l| first_id <= l) {
                    bail!("node IDs not in increasing order: {} after {}", first_id, self.last.unwrap());
                }
                self.push_encoded_chunk(chunk, mask, &enc)?;
                self.count += mask.count_ones() as u64;
                self.last = Some(last_id);
            }
        }
        self.append(&blk.tail)?;
        Ok(())
    }

    fn flush_page(&mut self, align_next: bool) -> Result<()> {
        if self.page_deltas.is_empty() {
            return Ok(());
        }
        let count = self.page_deltas.len();
        self.index.push(self.page_base_chunk);
        let out = self.out.as_mut().unwrap();
        out.write_all(&(count as u16).to_le_bytes())?;
        for &d in &self.page_deltas {
            out.write_all(&d.to_le_bytes())?;
        }
        for &m in &self.page_masks {
            out.write_all(&m.to_le_bytes())?;
        }
        for &o in &self.page_byte_offsets {
            out.write_all(&o.to_le_bytes())?;
        }
        out.write_all(&self.page_bytes)?;
        let written = 2 + count * CHUNK_HEADER_BYTES + self.page_bytes.len();
        let pad = if align_next {
            let rem = written % OS_PAGE_BYTES;
            if rem == 0 { 0 } else { OS_PAGE_BYTES - rem }
        } else {
            BIT_PAD_BYTES
        };
        if pad > 0 {
            const ZEROS: [u8; OS_PAGE_BYTES] = [0u8; OS_PAGE_BYTES];
            out.write_all(&ZEROS[..pad])?;
        }
        self.page_deltas.clear();
        self.page_masks.clear();
        self.page_byte_offsets.clear();
        self.page_bytes.clear();
        Ok(())
    }

    /// Append nodes (ID, longitude and latitude in 1e-7 degrees), in increasing ID order.
    pub fn append(&mut self, nodes: &[(i64, i32, i32)]) -> Result<()> {
        for &(id, lon, lat) in nodes {
            if self.last.is_some_and(|l| id <= l) {
                bail!("node IDs not in increasing order: {} after {}", id, self.last.unwrap());
            }
            let chunk = id.div_euclid(64);
            let bit = id.rem_euclid(64) as u32;
            if self.cur_chunk != Some(chunk) {
                self.flush_chunk()?;
                self.cur_chunk = Some(chunk);
            }
            self.cur_mask |= 1u64 << bit;
            self.cur_coords.push([lon, lat]);
            self.count += 1;
            self.last = Some(id);
        }
        Ok(())
    }

    pub fn finish(mut self) -> Result<NodeStore> {
        self.flush_chunk()?;
        self.flush_page(false)?;
        let file = self.out.take().unwrap().into_inner().map_err(|e| e.into_error())?;
        file.sync_data().ok();
        drop(file);
        let map = if self.count > 0 {
            // Safety: the file is ours, written above and not changed while mapped.
            let m = unsafe { Mmap::map(&File::open(&self.path)?)? };
            let _ = m.advise(Advice::Random);
            Some(m)
        } else {
            None
        };
        self.done = true;
        Ok(NodeStore { path: self.path.clone(), map, index: std::mem::take(&mut self.index), count: self.count })
    }
}

impl Drop for NodeStore {
    fn drop(&mut self) {
        self.map = None;
        let _ = std::fs::remove_file(&self.path);
    }
}

impl Drop for NodeWriter {
    fn drop(&mut self) {
        // Removed here only if never finished; `finish` hands the file to the store.
        if !self.done {
            let _ = std::fs::remove_file(&self.path);
        }
    }
}

fn unique() -> u64 {
    use std::sync::atomic::{AtomicU64, Ordering};
    static N: AtomicU64 = AtomicU64::new(0);
    N.fetch_add(1, Ordering::Relaxed)
}
