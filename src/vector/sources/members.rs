//! Disk-backed stores for relation member ways and coastlines during OSM Pass 2.
//!
//! Storing coordinates as `[i32; 2]` (1e-7 degrees, exact OSM precision) in append-only scratch
//! files keeps anonymous RAM small on planet-scale builds: `MemberStore` holds only a compact
//! sorted index `(way_id, point_offset, point_len)` in memory and reads coordinates via mmap
//! during relation assembly; `CoastStore` streams coastline chains sequentially to disk and reads
//! them back once `NodeStore` has been dropped.

use std::fs::File;
use std::io::{BufReader, BufWriter, Read, Write};
use std::path::{Path, PathBuf};

use anyhow::Result;
use memmap2::{Advice, Mmap};

use crate::vector::geom::Pt;

const PT_BYTES: usize = 8;
const EVICT_EVERY_BYTES: u64 = 64 << 20;

#[cfg(target_os = "linux")]
fn evict_file_cache(f: &File) {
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
        let _ = sync_file_range(fd, 0, 0, SYNC_FILE_RANGE_WAIT_BEFORE | SYNC_FILE_RANGE_WRITE | SYNC_FILE_RANGE_WAIT_AFTER);
        let _ = posix_fadvise(fd, 0, 0, POSIX_FADV_DONTNEED);
    }
}

#[cfg(not(target_os = "linux"))]
fn evict_file_cache(_f: &File) {}

/// Append-only writer for relation member way coordinates (`[i32; 2]` in 1e-7 degrees).
pub struct MemberWriter {
    path: PathBuf,
    out: Option<BufWriter<File>>,
    done: bool,
    index: Vec<(i64, u64, u32)>,
    points: u64,
    evicted_bytes: u64,
}

/// Read-only mmap-backed lookup for relation member ways by way ID.
pub struct MemberStore {
    path: PathBuf,
    map: Option<Mmap>,
    index: Vec<(i64, u64, u32)>,
    points: u64,
}

impl MemberStore {
    /// Create a new empty member-way store in `dir` (a fast disk).
    pub fn create(dir: &Path) -> Result<MemberWriter> {
        std::fs::create_dir_all(dir)?;
        let path = dir.join(format!("members-{}-{}.bin", std::process::id(), unique()));
        let out = BufWriter::with_capacity(1 << 22, File::create(&path)?);
        Ok(MemberWriter { path, out: Some(out), done: false, index: vec![], points: 0, evicted_bytes: 0 })
    }

    pub fn len(&self) -> usize {
        self.index.len()
    }

    pub fn is_empty(&self) -> bool {
        self.index.is_empty()
    }

    pub fn points(&self) -> u64 {
        self.points
    }

    /// Look up a member way's coordinates in degrees.
    pub fn get(&self, id: i64) -> Option<Vec<Pt>> {
        let map = self.map.as_ref()?;
        let pos = self.index.binary_search_by_key(&id, |e| e.0).ok()?;
        let (_, start, len) = self.index[pos];
        let byte_start = (start as usize) * PT_BYTES;
        let byte_end = byte_start + (len as usize) * PT_BYTES;
        let raw = &map[byte_start..byte_end];
        let mut pts = Vec::with_capacity(len as usize);
        for c in raw.chunks_exact(PT_BYTES) {
            let lon = i32::from_le_bytes(c[0..4].try_into().unwrap());
            let lat = i32::from_le_bytes(c[4..8].try_into().unwrap());
            pts.push([lon as f64 * 1e-7, lat as f64 * 1e-7]);
        }
        Some(pts)
    }
}

impl MemberWriter {
    pub fn len(&self) -> usize {
        self.index.len()
    }

    pub fn is_empty(&self) -> bool {
        self.index.is_empty()
    }

    pub fn points(&self) -> u64 {
        self.points
    }

    /// Append a member way's raw coordinates (`[decimicro_lon, decimicro_lat]`).
    pub fn append(&mut self, id: i64, pts: &[[i32; 2]]) -> Result<()> {
        let start = self.points;
        let out = self.out.as_mut().unwrap();
        for &[lon, lat] in pts {
            out.write_all(&lon.to_le_bytes())?;
            out.write_all(&lat.to_le_bytes())?;
        }
        self.index.push((id, start, pts.len() as u32));
        self.points += pts.len() as u64;
        let written = self.points * PT_BYTES as u64;
        if written.saturating_sub(self.evicted_bytes) >= EVICT_EVERY_BYTES {
            out.flush()?;
            evict_file_cache(out.get_ref());
            self.evicted_bytes = written;
        }
        Ok(())
    }

    /// Flush, sort the index if needed, and mmap the coordinate file for parallel reads.
    pub fn finish(mut self) -> Result<MemberStore> {
        let file = self.out.take().unwrap().into_inner().map_err(|e| e.into_error())?;
        drop(file);
        if !self.index.windows(2).all(|w| w[0].0 <= w[1].0) {
            self.index.sort_unstable_by_key(|e| e.0);
        }
        let map = if self.points > 0 {
            // Safety: the file is ours, written above and not changed while mapped.
            let m = unsafe { Mmap::map(&File::open(&self.path)?)? };
            let _ = m.advise(Advice::Random);
            Some(m)
        } else {
            None
        };
        self.done = true;
        Ok(MemberStore { path: self.path.clone(), map, index: std::mem::take(&mut self.index), points: self.points })
    }
}

impl Drop for MemberStore {
    fn drop(&mut self) {
        self.map = None;
        let _ = std::fs::remove_file(&self.path);
    }
}

impl Drop for MemberWriter {
    fn drop(&mut self) {
        if !self.done {
            let _ = std::fs::remove_file(&self.path);
        }
    }
}

/// Append-only disk store for coastline ways during Pass 2.
pub struct CoastStore;

pub struct CoastWriter {
    path: PathBuf,
    out: Option<BufWriter<File>>,
    count: usize,
    points: u64,
}

impl CoastStore {
    /// Create a new empty coastline scratch file in `dir`.
    pub fn create(dir: &Path) -> Result<CoastWriter> {
        std::fs::create_dir_all(dir)?;
        let path = dir.join(format!("coasts-{}-{}.bin", std::process::id(), unique()));
        let out = BufWriter::with_capacity(1 << 22, File::create(&path)?);
        Ok(CoastWriter { path, out: Some(out), count: 0, points: 0 })
    }
}

impl CoastWriter {
    pub fn len(&self) -> usize {
        self.count
    }

    pub fn is_empty(&self) -> bool {
        self.count == 0
    }

    pub fn points(&self) -> u64 {
        self.points
    }

    /// Append a coastline way's raw coordinates (`[decimicro_lon, decimicro_lat]`).
    pub fn append(&mut self, pts: &[[i32; 2]]) -> Result<()> {
        let out = self.out.as_mut().unwrap();
        out.write_all(&(pts.len() as u32).to_le_bytes())?;
        for &[lon, lat] in pts {
            out.write_all(&lon.to_le_bytes())?;
            out.write_all(&lat.to_le_bytes())?;
        }
        self.count += 1;
        self.points += pts.len() as u64;
        Ok(())
    }

    /// Flush, read all coastline chains back as degree coordinates, and remove the scratch file.
    pub fn read_all(mut self) -> Result<Vec<Vec<Pt>>> {
        let file = self.out.take().unwrap().into_inner().map_err(|e| e.into_error())?;
        drop(file);
        let mut chains = Vec::with_capacity(self.count);
        if self.count > 0 {
            let mut r = BufReader::with_capacity(1 << 22, File::open(&self.path)?);
            let mut len_buf = [0u8; 4];
            let mut raw = Vec::new();
            for _ in 0..self.count {
                r.read_exact(&mut len_buf)?;
                let n = u32::from_le_bytes(len_buf) as usize;
                raw.resize(n * PT_BYTES, 0);
                r.read_exact(&mut raw)?;
                let mut pts = Vec::with_capacity(n);
                for c in raw.chunks_exact(PT_BYTES) {
                    let lon = i32::from_le_bytes(c[0..4].try_into().unwrap());
                    let lat = i32::from_le_bytes(c[4..8].try_into().unwrap());
                    pts.push([lon as f64 * 1e-7, lat as f64 * 1e-7]);
                }
                chains.push(pts);
            }
        }
        Ok(chains)
    }
}

impl Drop for CoastWriter {
    fn drop(&mut self) {
        self.out = None;
        let _ = std::fs::remove_file(&self.path);
    }
}

fn unique() -> u64 {
    use std::sync::atomic::{AtomicU64, Ordering};
    static N: AtomicU64 = AtomicU64::new(0);
    N.fetch_add(1, Ordering::Relaxed)
}
