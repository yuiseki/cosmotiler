//! Tile pieces spilled to disk in buckets, so that only one bucket at a time is in memory.
//!
//! A bucket holds whole tiles: Norder, face and the top bits of ix and iy pick it. Pieces are
//! appended to the bucket's file as they come, in a compact binary form, and read back by bucket.

use std::collections::BTreeMap;
use std::fs::File;
use std::io::{BufReader, BufWriter, Read, Write};
use std::path::{Path, PathBuf};

use anyhow::{Result, bail};

use crate::tiler::{Piece, TileFeature, TileGeom};

/// Bits of ix and iy that pick a bucket within a face and Norder: up to 4^3 = 64 buckets.
const SPLIT_BITS: u8 = 3;

pub struct Spill {
    dir: PathBuf,
    files: BTreeMap<(u8, u8, u32), BufWriter<File>>,
    done: bool,
    pub pieces: u64,
    pub bytes: u64,
}

pub struct Bucket {
    pub key: (u8, u8, u32),
    path: PathBuf,
}

/// The buckets on disk; removed when dropped.
pub struct Buckets {
    dir: PathBuf,
    list: Vec<Bucket>,
}

fn bucket_of(k: u8, face: u8, ix: u32, iy: u32) -> (u8, u8, u32) {
    let bits = SPLIT_BITS.min(k);
    let shift = k - bits;
    (k, face, ((ix >> shift) << bits) | (iy >> shift))
}

impl Spill {
    pub fn create(cache: &Path) -> Result<Spill> {
        static N: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let n = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let dir = cache.join(format!("pieces-{}-{n}", std::process::id()));
        std::fs::create_dir_all(&dir)?;
        Ok(Spill { dir, files: BTreeMap::new(), done: false, pieces: 0, bytes: 0 })
    }

    pub fn add(&mut self, pieces: Vec<Piece>) -> Result<()> {
        let mut buf = vec![];
        for ((k, face, ix, iy), f) in pieces {
            buf.clear();
            encode(&mut buf, (k, face, ix, iy), &f);
            let b = bucket_of(k, face, ix, iy);
            let w = match self.files.get_mut(&b) {
                Some(w) => w,
                None => {
                    let path = self.dir.join(format!("{}-{}-{}.bin", b.0, b.1, b.2));
                    self.files.entry(b).or_insert(BufWriter::with_capacity(1 << 16, File::create(path)?))
                }
            };
            w.write_all(&buf)?;
            self.pieces += 1;
            self.bytes += buf.len() as u64;
        }
        Ok(())
    }

    pub fn finish(mut self) -> Result<Buckets> {
        let mut list = vec![];
        for (key, mut w) in std::mem::take(&mut self.files) {
            w.flush()?;
            list.push(Bucket { key, path: self.dir.join(format!("{}-{}-{}.bin", key.0, key.1, key.2)) });
        }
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
            self.files.clear();
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }
}

impl Bucket {
    pub fn read(&self) -> Result<Vec<Piece>> {
        let mut r = BufReader::with_capacity(1 << 20, File::open(&self.path)?);
        let mut out = vec![];
        let mut data = vec![];
        r.read_to_end(&mut data)?;
        let mut pos = 0;
        while pos < data.len() {
            out.push(decode(&data, &mut pos)?);
        }
        Ok(out)
    }
}

fn put_u32(b: &mut Vec<u8>, v: u32) {
    b.extend_from_slice(&v.to_le_bytes());
}

fn put_pts(b: &mut Vec<u8>, pts: &[[i32; 2]]) {
    put_u32(b, pts.len() as u32);
    for p in pts {
        b.extend_from_slice(&p[0].to_le_bytes());
        b.extend_from_slice(&p[1].to_le_bytes());
    }
}

fn encode(b: &mut Vec<u8>, key: (u8, u8, u32, u32), f: &TileFeature) {
    b.push(key.0);
    b.push(key.1);
    put_u32(b, key.2);
    put_u32(b, key.3);
    b.push(f.layer);
    put_u32(b, f.props);
    match &f.geom {
        TileGeom::Point(p) => {
            b.push(0);
            put_pts(b, &[*p]);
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
    let raw = take(d, pos, n * 8)?;
    Ok(raw.chunks_exact(8).map(|c| [i32::from_le_bytes(c[..4].try_into().unwrap()), i32::from_le_bytes(c[4..].try_into().unwrap())]).collect())
}

fn decode(d: &[u8], pos: &mut usize) -> Result<Piece> {
    let key = (get_u8(d, pos)?, get_u8(d, pos)?, get_u32(d, pos)?, get_u32(d, pos)?);
    let layer = get_u8(d, pos)?;
    let props = get_u32(d, pos)?;
    let geom = match get_u8(d, pos)? {
        0 => TileGeom::Point(get_pts(d, pos)?[0]),
        1 => {
            let n = get_u32(d, pos)?;
            TileGeom::Lines((0..n).map(|_| get_pts(d, pos)).collect::<Result<_>>()?)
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
