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
const MAX_CHUNKS_PER_PAGE: usize = 32;

#[inline]
fn encode_zigzag_varint(v: i32, out: &mut Vec<u8>) {
    let mut z = ((v << 1) ^ (v >> 31)) as u32;
    while z >= 0x80 {
        out.push((z as u8) | 0x80);
        z >>= 7;
    }
    out.push(z as u8);
}

#[inline]
fn decode_zigzag_varint(buf: &[u8], pos: &mut usize) -> i32 {
    let mut b = buf[*pos];
    *pos += 1;
    let mut z = (b & 0x7f) as u32;
    if b >= 0x80 {
        let mut shift = 7u32;
        loop {
            b = buf[*pos];
            *pos += 1;
            z |= ((b & 0x7f) as u32) << shift;
            if b < 0x80 {
                break;
            }
            shift += 7;
        }
    }
    ((z >> 1) as i32) ^ -((z & 1) as i32)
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

impl NodeStore {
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

    /// Look up all node IDs in `refs`, writing `[lon, lat]` (1e-7 deg) into `out`.
    /// Reuses the decoded chunk state across consecutive IDs in the same 64-ID chunk (very common
    /// for building rings and roads), avoiding repeated index binary searches and ZigZag re-decodes.
    /// Returns `false` if any node ID is missing.
    pub fn get_raw_into(&self, refs: &[i64], out: &mut Vec<[i32; 2]>) -> bool {
        out.clear();
        let Some(map) = self.map.as_ref() else {
            return refs.is_empty();
        };
        out.reserve(refs.len());
        // Cached state for the currently decoded 64-ID chunk.
        let mut cur_chunk: i64 = i64::MIN;
        let mut cur_mask: u64 = 0;
        let mut cur_chunk_start: usize = 0;
        let mut cur_bit: u32 = 64;
        let mut cur_pos: usize = 0;
        let mut cur_lon: i32 = 0;
        let mut cur_lat: i32 = 0;

        for &id in refs {
            let chunk = id.div_euclid(64);
            let bit = id.rem_euclid(64) as u32;
            if chunk != cur_chunk {
                let Some(page) = self.index.partition_point(|&c| c <= chunk).checked_sub(1) else {
                    return false;
                };
                let base_chunk = self.index[page];
                let off = page << 12;
                let Ok(delta) = chunk.checked_sub(base_chunk).ok_or(()).and_then(|d| u32::try_from(d).map_err(|_| ())) else {
                    return false;
                };
                let p = &map[off..];
                let count = u16::from_le_bytes([p[0], p[1]]) as usize;
                let deltas_start = 2;
                let masks_start = deltas_start + count * 4;
                let offsets_start = masks_start + count * 8;
                let coords_start = offsets_start + count * 2;
                let deltas = &p[deltas_start..masks_start];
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
                let mask = u64::from_le_bytes(p[masks_start + ci * 8..masks_start + (ci + 1) * 8].try_into().unwrap());
                if (mask >> bit) & 1 == 0 {
                    return false;
                }
                let base_byte = u16::from_le_bytes([p[offsets_start + ci * 2], p[offsets_start + ci * 2 + 1]]) as usize;
                cur_chunk = chunk;
                cur_mask = mask;
                cur_chunk_start = off + coords_start + base_byte;
                let mut pos = cur_chunk_start;
                let mut lon = i32::from_le_bytes(map[pos..pos + 4].try_into().unwrap());
                let mut lat = i32::from_le_bytes(map[pos + 4..pos + 8].try_into().unwrap());
                pos += 8;
                let rank = (mask & ((1u64 << bit) - 1)).count_ones();
                for _ in 0..rank {
                    lon = lon.wrapping_add(decode_zigzag_varint(map, &mut pos));
                    lat = lat.wrapping_add(decode_zigzag_varint(map, &mut pos));
                }
                cur_bit = bit;
                cur_pos = pos;
                cur_lon = lon;
                cur_lat = lat;
                out.push([lon, lat]);
            } else {
                if (cur_mask >> bit) & 1 == 0 {
                    return false;
                }
                if bit == cur_bit {
                    out.push([cur_lon, cur_lat]);
                } else if bit > cur_bit {
                    // Advance incrementally from cur_bit to bit without restarting the chunk.
                    let between_mask = ((1u64 << bit) - 1) & !((1u64 << cur_bit) | ((1u64 << cur_bit) - 1));
                    let steps = (cur_mask & between_mask).count_ones() + 1;
                    for _ in 0..steps {
                        cur_lon = cur_lon.wrapping_add(decode_zigzag_varint(map, &mut cur_pos));
                        cur_lat = cur_lat.wrapping_add(decode_zigzag_varint(map, &mut cur_pos));
                    }
                    cur_bit = bit;
                    out.push([cur_lon, cur_lat]);
                } else {
                    // Earlier bit in the same chunk: restart from cur_chunk_start without index search.
                    let mut pos = cur_chunk_start;
                    let mut lon = i32::from_le_bytes(map[pos..pos + 4].try_into().unwrap());
                    let mut lat = i32::from_le_bytes(map[pos + 4..pos + 8].try_into().unwrap());
                    pos += 8;
                    let rank = (cur_mask & ((1u64 << bit) - 1)).count_ones();
                    for _ in 0..rank {
                        lon = lon.wrapping_add(decode_zigzag_varint(map, &mut pos));
                        lat = lat.wrapping_add(decode_zigzag_varint(map, &mut pos));
                    }
                    cur_bit = bit;
                    cur_pos = pos;
                    cur_lon = lon;
                    cur_lat = lat;
                    out.push([lon, lat]);
                }
            }
        }
        true
    }

    /// Raw longitude and latitude of a node, in 1e-7 degrees.
    pub fn get_raw(&self, id: i64) -> Option<[i32; 2]> {
        let map = self.map.as_ref()?;
        let chunk = id.div_euclid(64);
        let bit = id.rem_euclid(64) as u32;
        let page = self.index.partition_point(|&c| c <= chunk).checked_sub(1)?;
        let base_chunk = self.index[page];
        let off = page << 12;
        let delta = u32::try_from(chunk.checked_sub(base_chunk)?).ok()?;

        let p = &map[off..];
        let count = u16::from_le_bytes([p[0], p[1]]) as usize;
        let deltas_start = 2;
        let masks_start = deltas_start + count * 4;
        let offsets_start = masks_start + count * 8;
        let coords_start = offsets_start + count * 2;

        let deltas = &p[deltas_start..masks_start];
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
        let ci = found?;
        let mask = u64::from_le_bytes(p[masks_start + ci * 8..masks_start + (ci + 1) * 8].try_into().unwrap());
        if (mask >> bit) & 1 == 0 {
            return None;
        }
        let rank = (mask & ((1u64 << bit) - 1)).count_ones() as usize;
        let base_byte = u16::from_le_bytes([p[offsets_start + ci * 2], p[offsets_start + ci * 2 + 1]]) as usize;
        let mut pos = coords_start + base_byte;
        let mut lon = i32::from_le_bytes(p[pos..pos + 4].try_into().unwrap());
        let mut lat = i32::from_le_bytes(p[pos + 4..pos + 8].try_into().unwrap());
        pos += 8;
        for _ in 0..rank {
            lon = lon.wrapping_add(decode_zigzag_varint(p, &mut pos));
            lat = lat.wrapping_add(decode_zigzag_varint(p, &mut pos));
        }
        Some([lon, lat])
    }

    /// Longitude and latitude of a node, in degrees.
    pub fn get(&self, id: i64) -> Option<Pt> {
        self.get_raw(id).map(|[lon, lat]| [lon as f64 * 1e-7, lat as f64 * 1e-7])
    }
}

impl NodeWriter {
    fn flush_chunk(&mut self) -> Result<()> {
        let Some(chunk) = self.cur_chunk.take() else { return Ok(()) };
        self.cur_encoded.clear();
        let first = self.cur_coords[0];
        self.cur_encoded.extend_from_slice(&first[0].to_le_bytes());
        self.cur_encoded.extend_from_slice(&first[1].to_le_bytes());
        let (mut prev_lon, mut prev_lat) = (first[0], first[1]);
        for &[lon, lat] in &self.cur_coords[1..] {
            encode_zigzag_varint(lon.wrapping_sub(prev_lon), &mut self.cur_encoded);
            encode_zigzag_varint(lat.wrapping_sub(prev_lat), &mut self.cur_encoded);
            prev_lon = lon;
            prev_lat = lat;
        }
        if !self.page_deltas.is_empty() {
            let delta_fits = chunk.checked_sub(self.page_base_chunk).and_then(|d| u32::try_from(d).ok()).is_some();
            let next_len = 2 + (self.page_deltas.len() + 1) * CHUNK_HEADER_BYTES + self.page_bytes.len() + self.cur_encoded.len();
            if self.page_deltas.len() >= MAX_CHUNKS_PER_PAGE || !delta_fits || next_len > OS_PAGE_BYTES {
                self.flush_page(true)?;
            }
        }
        if self.page_deltas.is_empty() {
            self.page_base_chunk = chunk;
        }
        let delta = (chunk - self.page_base_chunk) as u32;
        self.page_deltas.push(delta);
        self.page_masks.push(self.cur_mask);
        self.page_byte_offsets.push(self.page_bytes.len() as u16);
        self.page_bytes.extend_from_slice(&self.cur_encoded);
        self.cur_mask = 0;
        self.cur_coords.clear();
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
            0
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
