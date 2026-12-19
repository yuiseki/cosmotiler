//! Node locations on disk: the RAM holds a small index, the OS page cache the pages in use, and
//! the SSD the rest.
//!
//! Records of 16 bytes (ID i64, longitude and latitude in 1e-7 degrees as i32, little-endian) are
//! appended in ID order to a file, then read through a memory map. Every 256th ID (one 4 KiB page)
//! is kept in memory, so a lookup is a binary search in RAM and one in a single page.
//! The file is removed when the store is dropped.

use std::fs::File;
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};

use anyhow::{Result, bail};
use memmap2::Mmap;

use crate::geom::Pt;

const REC: usize = 16;
const STEP: usize = 256;

pub struct NodeWriter {
    path: PathBuf,
    out: Option<BufWriter<File>>,
    done: bool,
    index: Vec<i64>,
    count: u64,
    last: Option<i64>,
}

pub struct NodeStore {
    path: PathBuf,
    map: Option<Mmap>,
    index: Vec<i64>,
    count: u64,
}

impl NodeStore {
    /// A new, empty store in `dir` (a fast disk).
    pub fn create(dir: &Path) -> Result<NodeWriter> {
        std::fs::create_dir_all(dir)?;
        let path = dir.join(format!("nodes-{}-{}.bin", std::process::id(), unique()));
        let out = BufWriter::with_capacity(1 << 22, File::create(&path)?);
        Ok(NodeWriter { path, out: Some(out), done: false, index: vec![], count: 0, last: None })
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
        // The last index entry not above id: its page holds id if anything does.
        let page = self.index.partition_point(|&x| x <= id).checked_sub(1)?;
        let start = page * STEP;
        let end = ((page + 1) * STEP).min(self.count as usize);
        let recs = &map[start * REC..end * REC];
        let (mut lo, mut hi) = (0usize, end - start);
        while lo < hi {
            let mid = (lo + hi) / 2;
            let r = &recs[mid * REC..mid * REC + REC];
            let mid_id = i64::from_le_bytes(r[..8].try_into().unwrap());
            if mid_id < id {
                lo = mid + 1;
            } else if mid_id > id {
                hi = mid;
            } else {
                let lon = i32::from_le_bytes(r[8..12].try_into().unwrap());
                let lat = i32::from_le_bytes(r[12..16].try_into().unwrap());
                return Some([lon, lat]);
            }
        }
        None
    }

    /// Longitude and latitude of a node, in degrees.
    pub fn get(&self, id: i64) -> Option<Pt> {
        self.get_raw(id).map(|[lon, lat]| [lon as f64 * 1e-7, lat as f64 * 1e-7])
    }
}

impl NodeWriter {
    /// Append nodes (ID, longitude and latitude in 1e-7 degrees), in increasing ID order.
    pub fn append(&mut self, nodes: &[(i64, i32, i32)]) -> Result<()> {
        for &(id, lon, lat) in nodes {
            if self.last.is_some_and(|l| id <= l) {
                bail!("node IDs not in increasing order: {} after {}", id, self.last.unwrap());
            }
            if self.count as usize % STEP == 0 {
                self.index.push(id);
            }
            let out = self.out.as_mut().unwrap();
            out.write_all(&id.to_le_bytes())?;
            out.write_all(&lon.to_le_bytes())?;
            out.write_all(&lat.to_le_bytes())?;
            self.count += 1;
            self.last = Some(id);
        }
        Ok(())
    }

    pub fn finish(mut self) -> Result<NodeStore> {
        let file = self.out.take().unwrap().into_inner().map_err(|e| e.into_error())?;
        file.sync_data().ok();
        drop(file);
        let map = if self.count > 0 {
            // Safety: the file is ours, written above and not changed while mapped.
            Some(unsafe { Mmap::map(&File::open(&self.path)?)? })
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
