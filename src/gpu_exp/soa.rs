//! Step 1: In-memory flat Structure-of-Arrays (SoA) line dataset (8 bytes/vertex)
//! extracted from `.osm.pbf` (via `NodeStore`) or generated synthetically.

use std::path::Path;

use anyhow::Result;
use osmpbf::{BlobReader, Element};
use rayon::prelude::*;

use crate::vector::sources::nodes::NodeStore;

/// Flat, pointer-free SoA representation of line geometries ready for GPU upload.
/// Coordinates are quantized lon/lat in `1e-7` degrees (8 bytes/vertex total).
#[derive(Debug, Clone)]
pub struct SoaLines {
    pub coords_x: Vec<i32>,
    pub coords_y: Vec<i32>,
    /// Length = `num_lines + 1`. Line `l` occupies vertices `line_offsets[l]..line_offsets[l+1]`.
    pub line_offsets: Vec<u32>,
    /// Length = `num_lines`. External identifier for each line.
    pub line_ids: Vec<u32>,
}

impl SoaLines {
    pub fn num_vertices(&self) -> usize {
        self.coords_x.len()
    }

    pub fn num_lines(&self) -> usize {
        self.line_ids.len()
    }

    pub fn num_edges(&self) -> usize {
        self.num_vertices().saturating_sub(self.num_lines())
    }

    /// Extract real line geometries (non-closed ways with >= 2 vertices) from an `.osm.pbf` file
    /// using `cosmotiler`'s existing `NodeWriter`/`NodeStore`.
    pub fn from_osm_pbf(path: &Path, max_vertices: Option<usize>) -> Result<Self> {
        let tmp = tempfile::tempdir()?;
        let mut nw = NodeStore::create(tmp.path())?;

        // Pass A: stream dense/sparse nodes into NodeStore, collect raw way node-ref blocks.
        let reader = BlobReader::from_path(path)?;
        let mut blobs = Vec::new();
        for blob in reader {
            blobs.push(blob?);
        }

        // Decode node blobs in parallel in batches, writing in order to NodeWriter.
        let mut way_blobs_idx = Vec::new();
        let batch_size = 64usize;
        let mut b_idx = 0usize;
        while b_idx < blobs.len() {
            let end = (b_idx + batch_size).min(blobs.len());
            let decoded: Vec<(usize, Vec<(i64, i32, i32)>, bool)> = (b_idx..end)
                .into_par_iter()
                .map(|i| {
                    let mut nodes = Vec::new();
                    let mut has_ways = false;
                    if let Ok(osmpbf::BlobDecode::OsmData(block)) = blobs[i].decode() {
                        for group in block.groups() {
                            for dn in group.dense_nodes() {
                                nodes.push((
                                    dn.id(),
                                    (dn.decimicro_lon()) as i32,
                                    (dn.decimicro_lat()) as i32,
                                ));
                            }
                            for n in group.nodes() {
                                nodes.push((
                                    n.id(),
                                    n.decimicro_lon() as i32,
                                    n.decimicro_lat() as i32,
                                ));
                            }
                            if group.ways().next().is_some() {
                                has_ways = true;
                            }
                        }
                    }
                    (i, nodes, has_ways)
                })
                .collect();

            let encoded: Vec<_> = decoded
                .into_par_iter()
                .map(|(i, nodes, has_ways)| {
                    let enc = if nodes.is_empty() {
                        None
                    } else {
                        Some(NodeStore::encode_block(&nodes))
                    };
                    (i, enc, has_ways)
                })
                .collect();

            for (i, enc, has_ways) in encoded {
                if let Some(res) = enc {
                    nw.append_encoded(res?)?;
                }
                if has_ways {
                    way_blobs_idx.push(i);
                }
            }
            b_idx = end;
        }

        let node_store: NodeStore = nw.finish()?;

        // Pass B: resolve open ways (line geometries) into flat SoA arrays.
        let mut coords_x = Vec::new();
        let mut coords_y = Vec::new();
        let mut line_offsets = vec![0u32];
        let mut line_ids = Vec::new();

        let cap = max_vertices.unwrap_or(usize::MAX);
        let mut raw_buf: Vec<[i32; 2]> = Vec::new();
        let mut refs_buf: Vec<i64> = Vec::new();

        'outer: for &i in &way_blobs_idx {
            let Ok(osmpbf::BlobDecode::OsmData(block)) = blobs[i].decode() else {
                continue;
            };
            for el in block.elements() {
                let Element::Way(way) = el else { continue };
                refs_buf.clear();
                refs_buf.extend(way.refs());
                if refs_buf.len() < 2 {
                    continue;
                }
                // Filter to open ways (lines) so we match line-geometry scope.
                if refs_buf.first() == refs_buf.last() {
                    continue;
                }
                // Keep only ways with at least one tag (roads, rails, rivers, etc.).
                if way.tags().next().is_none() {
                    continue;
                }
                raw_buf.clear();
                if !node_store.get_raw_into(&refs_buf, &mut raw_buf) {
                    continue;
                }
                if raw_buf.len() < 2 {
                    continue;
                }
                if coords_x.len() + raw_buf.len() > cap && !line_ids.is_empty() {
                    break 'outer;
                }
                for &[lon_e7, lat_e7] in &raw_buf {
                    coords_x.push(lon_e7);
                    coords_y.push(lat_e7);
                }
                line_offsets.push(coords_x.len() as u32);
                line_ids.push(line_ids.len() as u32);
            }
        }

        Ok(Self {
            coords_x,
            coords_y,
            line_offsets,
            line_ids,
        })
    }

    /// Scale an existing real `SoaLines` dataset to approximately `target_vertices` by slicing
    /// or repeating lines (with sequential `line_id`s), preserving real-world vertex/segment
    /// length and tile-crossing distributions.
    pub fn scale_to_vertices(&self, target_vertices: usize) -> Self {
        assert!(!self.line_ids.is_empty(), "base SoaLines must not be empty");
        let mut coords_x = Vec::with_capacity(target_vertices + 1024);
        let mut coords_y = Vec::with_capacity(target_vertices + 1024);
        let mut line_offsets = Vec::with_capacity((target_vertices / 4).max(16));
        let mut line_ids = Vec::with_capacity((target_vertices / 4).max(16));
        line_offsets.push(0);

        let n_src = self.num_lines();
        let mut src_idx = 0usize;
        while coords_x.len() < target_vertices {
            let s = self.line_offsets[src_idx] as usize;
            let e = self.line_offsets[src_idx + 1] as usize;
            coords_x.extend_from_slice(&self.coords_x[s..e]);
            coords_y.extend_from_slice(&self.coords_y[s..e]);
            line_offsets.push(coords_x.len() as u32);
            line_ids.push(line_ids.len() as u32);
            src_idx += 1;
            if src_idx == n_src {
                src_idx = 0;
            }
        }

        Self {
            coords_x,
            coords_y,
            line_offsets,
            line_ids,
        }
    }

    /// Deterministic synthetic Tokyo-area line dataset covering single-tile lines, multi-tile
    /// crossings, diagonal crossings, short sub-pixel edges, and duplicate consecutive vertices.
    pub fn synthetic_tokyo(target_vertices: usize) -> Self {
        let mut coords_x = Vec::with_capacity(target_vertices + 64);
        let mut coords_y = Vec::with_capacity(target_vertices + 64);
        let mut line_offsets = vec![0u32];
        let mut line_ids = Vec::new();

        // Simple deterministic LCG for reproducibility.
        let mut state: u64 = 0x9E37_79B9_7F4A_7C15;
        let mut next_u32 = || -> u32 {
            state = state.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            (state >> 32) as u32
        };

        // Tokyo region: lon 139.50..139.90, lat 35.55..35.85 (in 1e-7 deg)
        let base_lon: i32 = 1_395_000_000;
        let base_lat: i32 = 355_500_000;

        while coords_x.len() < target_vertices {
            let line_len = 2 + (next_u32() % 24) as usize;
            let mut lon = base_lon + (next_u32() % 4_000_000) as i32;
            let mut lat = base_lat + (next_u32() % 3_000_000) as i32;
            let is_long = (next_u32() % 8) == 0; // ~12.5% multi-tile highways
            let step_scale: i32 = if is_long { 120_000 } else { 8_000 };

            for k in 0..line_len {
                if k > 0 {
                    // Occasionally insert a duplicate or sub-pixel step to stress compaction.
                    if (next_u32() % 20) != 0 {
                        let dlon = (next_u32() % (2 * step_scale as u32)) as i32 - step_scale;
                        let dlat = (next_u32() % (2 * step_scale as u32)) as i32 - step_scale;
                        lon = (lon + dlon).clamp(1_390_000_000, 1_405_000_000);
                        lat = (lat + dlat).clamp(350_000_000, 365_000_000);
                    }
                }
                coords_x.push(lon);
                coords_y.push(lat);
            }
            line_offsets.push(coords_x.len() as u32);
            line_ids.push(line_ids.len() as u32);
        }

        Self {
            coords_x,
            coords_y,
            line_offsets,
            line_ids,
        }
    }
}
