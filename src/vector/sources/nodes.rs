//! Node locations on disk: the RAM holds a small page index, the OS page cache the pages in use,
//! and the SSD the rest.
//!
//! Nodes (appended in increasing ID order) are grouped into 64-ID bitmap chunks (`chunk = id / 64`,
//! `bit = id % 64`) and packed into compact pages of up to 64 chunks (~8.3 bytes/node for dense
//! planet data, ~40 MB RAM index for 10B+ nodes). Each page stores `count: u16`, `deltas: [u32]`,
//! `masks: [u64]`, `coord_offsets: [u16]`, and packed `[lon, lat]` (`[i32; 2]`, 1e-7 degrees).
//! Lookups binary-search the page index in RAM, binary-search at most 64 `u32` deltas in the page,
//! and compute the coordinate slot in O(1) via `popcnt`.
//! The file is removed when the store is dropped.

use std::fs::File;
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};

use anyhow::{Result, bail};
use memmap2::{Advice, Mmap};

use crate::geom::Pt;

const MAX_CHUNKS_PER_PAGE: usize = 64;

pub struct NodeWriter {
    path: PathBuf,
    out: Option<BufWriter<File>>,
    done: bool,
    index: Vec<(i64, u64)>,
    byte_offset: u64,
    count: u64,
    last: Option<i64>,
    // Current page accumulator.
    page_base_chunk: i64,
    page_deltas: Vec<u32>,
    page_masks: Vec<u64>,
    page_coord_offsets: Vec<u16>,
    page_coords: Vec<[i32; 2]>,
    // Current 64-ID chunk accumulator.
    cur_chunk: Option<i64>,
    cur_mask: u64,
    cur_coords: Vec<[i32; 2]>,
}

pub struct NodeStore {
    path: PathBuf,
    map: Option<Mmap>,
    index: Vec<(i64, u64)>,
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
            byte_offset: 0,
            count: 0,
            last: None,
            page_base_chunk: 0,
            page_deltas: Vec::with_capacity(MAX_CHUNKS_PER_PAGE),
            page_masks: Vec::with_capacity(MAX_CHUNKS_PER_PAGE),
            page_coord_offsets: Vec::with_capacity(MAX_CHUNKS_PER_PAGE),
            page_coords: Vec::with_capacity(MAX_CHUNKS_PER_PAGE * 64),
            cur_chunk: None,
            cur_mask: 0,
            cur_coords: Vec::with_capacity(64),
        })
    }

    pub fn len(&self) -> u64 {
        self.count
    }

    pub fn is_empty(&self) -> bool {
        self.count == 0
    }

    /// Raw longitude and latitude of a node, in 1e-7 degrees.
    pub fn get_raw(&self, id: i64) -> Option<[i32; 2]> {
        let map = self.map.as_ref()?;
        let chunk = id.div_euclid(64);
        let bit = id.rem_euclid(64) as u32;
        let page = self.index.partition_point(|&(c, _)| c <= chunk).checked_sub(1)?;
        let (base_chunk, off) = self.index[page];
        let delta = u32::try_from(chunk.checked_sub(base_chunk)?).ok()?;

        let p = &map[off as usize..];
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
        let base_pt = u16::from_le_bytes([p[offsets_start + ci * 2], p[offsets_start + ci * 2 + 1]]) as usize;
        let pt_off = coords_start + (base_pt + rank) * 8;
        let lon = i32::from_le_bytes(p[pt_off..pt_off + 4].try_into().unwrap());
        let lat = i32::from_le_bytes(p[pt_off + 4..pt_off + 8].try_into().unwrap());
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
        if !self.page_deltas.is_empty() {
            let delta_fits = chunk.checked_sub(self.page_base_chunk).and_then(|d| u32::try_from(d).ok()).is_some();
            if self.page_deltas.len() >= MAX_CHUNKS_PER_PAGE || !delta_fits {
                self.flush_page()?;
            }
        }
        if self.page_deltas.is_empty() {
            self.page_base_chunk = chunk;
        }
        let delta = (chunk - self.page_base_chunk) as u32;
        self.page_deltas.push(delta);
        self.page_masks.push(self.cur_mask);
        self.page_coord_offsets.push(self.page_coords.len() as u16);
        self.page_coords.extend_from_slice(&self.cur_coords);
        self.cur_mask = 0;
        self.cur_coords.clear();
        Ok(())
    }

    fn flush_page(&mut self) -> Result<()> {
        if self.page_deltas.is_empty() {
            return Ok(());
        }
        let count = self.page_deltas.len();
        self.index.push((self.page_base_chunk, self.byte_offset));
        let out = self.out.as_mut().unwrap();
        out.write_all(&(count as u16).to_le_bytes())?;
        for &d in &self.page_deltas {
            out.write_all(&d.to_le_bytes())?;
        }
        for &m in &self.page_masks {
            out.write_all(&m.to_le_bytes())?;
        }
        for &o in &self.page_coord_offsets {
            out.write_all(&o.to_le_bytes())?;
        }
        for &[lon, lat] in &self.page_coords {
            out.write_all(&lon.to_le_bytes())?;
            out.write_all(&lat.to_le_bytes())?;
        }
        let written = 2 + count * 4 + count * 8 + count * 2 + self.page_coords.len() * 8;
        self.byte_offset += written as u64;
        self.page_deltas.clear();
        self.page_masks.clear();
        self.page_coord_offsets.clear();
        self.page_coords.clear();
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
        self.flush_page()?;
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
