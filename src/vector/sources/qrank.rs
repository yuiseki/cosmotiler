//! Wikidata's QRank (<https://qrank.toolforge.org/>, CC0): how often each item's Wikipedia
//! pages are read, from `qrank.csv.gz` (`Entity,QRank` lines). The Protomaps basemap brings some
//! POIs to earlier zooms by it.

use std::path::Path;

use anyhow::{Context, Result, bail};

/// Ranks by item number, of the items ranked at least as high as asked.
#[derive(Debug, Clone, Default)]
pub struct QRank {
    ranks: Vec<(u64, u64)>,
}

impl QRank {
    /// From `Entity,QRank` lines (a header first), keeping ranks of at least `min`.
    pub fn from_csv(text: &str, min: u64) -> Result<QRank> {
        let mut ranks = vec![];
        for (i, line) in text.lines().enumerate().skip(1) {
            if line.is_empty() {
                continue;
            }
            let (q, r) = line.split_once(',').with_context(|| format!("line {} of QRank: {line:?}", i + 1))?;
            let id: u64 = q.strip_prefix('Q').unwrap_or(q).parse().with_context(|| format!("line {} of QRank: {line:?}", i + 1))?;
            let rank: u64 = r.trim().parse().with_context(|| format!("line {} of QRank: {line:?}", i + 1))?;
            if rank >= min {
                ranks.push((id, rank));
            }
        }
        ranks.sort_unstable();
        Ok(QRank { ranks })
    }

    /// From a `qrank.csv.gz` file, keeping ranks of at least `min`.
    pub fn read(path: &Path, min: u64) -> Result<QRank> {
        let gz = std::fs::read(path).with_context(|| format!("reading {}", path.display()))?;
        if gz.len() < 18 || gz[0] != 0x1f || gz[1] != 0x8b {
            bail!("{} is not gzip", path.display());
        }
        let size = u32::from_le_bytes(gz[gz.len() - 4..].try_into().unwrap()) as usize;
        let mut out = vec![0u8; size];
        let n = libdeflater::Decompressor::new().gzip_decompress(&gz, &mut out).map_err(|e| anyhow::anyhow!("{}: {e:?}", path.display()))?;
        out.truncate(n);
        QRank::from_csv(std::str::from_utf8(&out).context("QRank is not UTF-8")?, min)
    }

    /// The rank of an item by number, 0 if unknown.
    pub fn get(&self, id: u64) -> u64 {
        self.ranks.binary_search_by_key(&id, |r| r.0).map_or(0, |i| self.ranks[i].1)
    }

    /// The rank of an OpenStreetMap `wikidata` value (`Q42`, the first of a list), 0 if unknown.
    pub fn get_osm(&self, value: &str) -> u64 {
        let first = value.split(';').next().unwrap_or("");
        first.get(1..).and_then(|n| n.parse().ok()).map_or(0, |id| self.get(id))
    }

    pub fn len(&self) -> usize {
        self.ranks.len()
    }

    pub fn is_empty(&self) -> bool {
        self.ranks.is_empty()
    }
}
