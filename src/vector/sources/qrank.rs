//! Wikidata's QRank (<https://qrank.toolforge.org/>, CC0): how often each item's Wikipedia
//! pages are read, from `qrank.csv.gz` (`Entity,QRank` lines). The Protomaps basemap brings some
//! POIs to earlier zooms by it.

use std::path::Path;

use anyhow::{Context, Result, bail};
use rayon::prelude::*;

/// Ranks by item number, of the items ranked at least as high as asked.
#[derive(Debug, Clone, Default)]
pub struct QRank {
    ranks: Vec<(u64, u64)>,
}

#[inline]
fn parse_u64_ascii(b: &[u8]) -> Option<u64> {
    if b.is_empty() {
        return None;
    }
    let mut v = 0u64;
    for &c in b {
        let d = c.wrapping_sub(b'0');
        if d > 9 {
            return None;
        }
        v = v.checked_mul(10)?.checked_add(d as u64)?;
    }
    Some(v)
}

fn parse_chunk(chunk: &[u8], min: u64, base_line: usize) -> Result<Vec<(u64, u64)>> {
    let mut out = Vec::new();
    let mut line_no = base_line;
    for raw in chunk.split(|&b| b == b'\n') {
        line_no += 1;
        let line = raw.strip_suffix(b"\r").unwrap_or(raw);
        if line.is_empty() {
            continue;
        }
        let Some(comma) = line.iter().position(|&b| b == b',') else {
            let s = std::str::from_utf8(line).unwrap_or("");
            bail!("line {line_no} of QRank: {s:?}");
        };
        let q = &line[..comma];
        let q_num = q.strip_prefix(b"Q").unwrap_or(q);
        let mut r = &line[comma + 1..];
        while let Some(&first) = r.first() {
            if first.is_ascii_whitespace() {
                r = &r[1..];
            } else {
                break;
            }
        }
        while let Some(&last) = r.last() {
            if last.is_ascii_whitespace() {
                r = &r[..r.len() - 1];
            } else {
                break;
            }
        }
        let Some(rank) = parse_u64_ascii(r) else {
            let s = std::str::from_utf8(line).unwrap_or("");
            bail!("line {line_no} of QRank: {s:?}");
        };
        if rank >= min {
            let Some(id) = parse_u64_ascii(q_num) else {
                let s = std::str::from_utf8(line).unwrap_or("");
                bail!("line {line_no} of QRank: {s:?}");
            };
            out.push((id, rank));
        } else if parse_u64_ascii(q_num).is_none() {
            let s = std::str::from_utf8(line).unwrap_or("");
            bail!("line {line_no} of QRank: {s:?}");
        }
    }
    Ok(out)
}

impl QRank {
    /// From `Entity,QRank` lines (a header first), keeping ranks of at least `min`.
    pub fn from_csv(text: &str, min: u64) -> Result<QRank> {
        let bytes = text.as_bytes();
        let Some(first_nl) = bytes.iter().position(|&b| b == b'\n') else {
            return Ok(QRank { ranks: vec![] });
        };
        let body = &bytes[first_nl + 1..];
        if body.is_empty() {
            return Ok(QRank { ranks: vec![] });
        }
        let mut ranks = if body.len() < 1 << 20 {
            parse_chunk(body, min, 1)?
        } else {
            let n_chunks = (rayon::current_num_threads() * 4).max(4);
            let step = (body.len() / n_chunks).max(1);
            let mut ranges = Vec::with_capacity(n_chunks);
            let mut start = 0;
            while start < body.len() {
                let mut end = (start + step).min(body.len());
                if end < body.len() {
                    if let Some(nl) = body[end..].iter().position(|&b| b == b'\n') {
                        end += nl + 1;
                    } else {
                        end = body.len();
                    }
                }
                ranges.push((start, end));
                start = end;
            }
            let parts: Vec<Vec<(u64, u64)>> = ranges.into_par_iter().map(|(a, b)| parse_chunk(&body[a..b], min, 1)).collect::<Result<_>>()?;
            let total: usize = parts.iter().map(Vec::len).sum();
            let mut all = Vec::with_capacity(total);
            for p in parts {
                all.extend(p);
            }
            all
        };
        ranks.par_sort_unstable();
        Ok(QRank { ranks })
    }

    /// From a `qrank.csv.gz` file, keeping ranks of at least `min`.
    pub fn read(path: &Path, min: u64) -> Result<QRank> {
        let gz = std::fs::read(path).with_context(|| format!("reading {}", path.display()))?;
        if gz.len() < 18 || gz[0] != 0x1f || gz[1] != 0x8b {
            bail!("{} is not gzip", path.display());
        }
        let size = u32::from_le_bytes(gz[gz.len() - 4..].try_into().unwrap()) as usize;
        // Deflate makes at most 1032 bytes of one.
        if size > gz.len() * 1032 {
            bail!("{}: {size} bytes of {}", path.display(), gz.len());
        }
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
