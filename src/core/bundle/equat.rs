//! Clustered .equat v0.1 output from the existing, precompressed face scratch files.
use std::cmp::Reverse;
use std::collections::{BinaryHeap, HashMap};
use std::io::{BufReader, BufWriter, Read, Seek, Write};
use std::path::Path;

use anyhow::{Context, Result, ensure};
use pmtiles::{TileCoord, TileId};
use rayon::prelude::*;
use serde_json::json;

use super::{FaceSummary, FaceWriters, TILE_LEN_MASK, TileEntry, TileKind, catalog, gzip};

const HEADER_LEN: usize = 144;
const ROOT_LIMIT: usize = 16_384 - HEADER_LEN;
const LEAF_ENTRIES: usize = 2_048;

#[derive(Clone, Copy)]
struct Entry {
    id: u64,
    offset: u64,
    len: u32,
    run: u32,
}

impl FaceWriters {
    pub fn finish_equat(mut self, output: &Path, source: &str) -> Result<u64> {
        ensure!(
            self.xyz.is_none(),
            ".equat needs EqualTiles face coordinates"
        );
        let TileKind::VectorMlt { layers, extent } = &self.spec.kind else {
            anyhow::bail!(".equat output currently supports vector MLT");
        };
        ensure!(
            self.spec.authalic.is_some(),
            ".equat holds tiles cut by authalic latitude only"
        );
        ensure!(!self.open.is_empty(), ".equat output has no tiles");

        let mut summaries = Vec::new();
        let mut reusable = HashMap::new();
        for (&face, scratch) in &mut self.open {
            scratch.out.flush()?;
            for (off, _) in std::mem::take(&mut scratch.dedup)
                .into_values()
                .chain(std::mem::take(&mut scratch.ptr_dedup).into_values())
            {
                reusable.insert((face, off), None);
            }
            scratch.chunks.par_iter_mut().try_for_each(|chunk| -> Result<()> {
                for entry in chunk.iter_mut() {
                    let tile = TileCoord::from(TileId::new(entry.id)?);
                    entry.id = tile_id(face, tile.z(), tile.x(), tile.y());
                }
                chunk.sort_unstable_by_key(|entry| entry.id);
                Ok(())
            })?;
            summaries.push(FaceSummary {
                face,
                file: String::new(),
                tiles: scratch.tile_count,
                bytes: scratch.len,
            });
        }

        let mut dirs = Directory::new(&self.scratch)?;
        let mut pending: Option<Entry> = None;
        let mut tile_count = 0;
        let mut content_count = 0;
        let mut data_len = 0;
        let mut min_order = None;
        let mut max_order = 0;
        let mut previous = None;
        let mut mask = 0u16;
        for order in self.spec.min_order..=self.spec.max_order {
            for (&face, scratch) in &mut self.open {
                let mut merge = Merge::new(&scratch.chunks, face, order);
                while let Some((chunk, i)) = merge.next(&scratch.chunks) {
                    let tile = &mut scratch.chunks[chunk][i];
                    let (id, offset, len) = (tile.id, tile.off() as u64, tile.len() as u32);
                    ensure!(
                        previous.is_none_or(|last| id > last),
                        "duplicate .equat tile {id}"
                    );
                    previous = Some(id);
                    min_order.get_or_insert(order);
                    max_order = order;
                    mask |= 1 << face;
                    tile_count += 1;

                    let slot = reusable.get_mut(&(face, offset));
                    let data_offset = slot.as_ref().and_then(|slot| **slot);
                    let entry = Entry {
                        id,
                        offset: data_offset.unwrap_or(data_len),
                        len,
                        run: 1,
                    };
                    if data_offset.is_some() {
                        tile.off_len &= !TILE_LEN_MASK; // Length 0: this record refers to payload already written by an earlier tile.
                    } else {
                        if let Some(slot) = slot {
                            *slot = Some(data_len);
                        }
                        data_len += u64::from(len);
                        content_count += 1;
                    }

                    if let Some(last) = pending.as_mut() {
                        if last.id + u64::from(last.run) == entry.id
                            && last.offset == entry.offset
                            && last.len == entry.len
                            && last.run < u32::MAX
                        {
                            last.run += 1;
                            continue;
                        }
                    }
                    if let Some(last) = pending.replace(entry) {
                        dirs.push(last)?;
                    }
                }
            }
        }
        ensure!(
            tile_count == summaries.iter().map(|face| face.tiles).sum::<u64>(),
            "a tile falls outside the .equat bundle's order range"
        );
        dirs.push(pending.context("no tile in the requested order range")?)?;
        let min_order = min_order.unwrap();
        let root = dirs.finish()?;

        let mut metadata = catalog(&summaries, &self.spec, source)?;
        metadata["faces"] = json!(
            summaries
                .iter()
                .map(|f| json!({"face": f.face, "tiles": f.tiles, "bytes": f.bytes}))
                .collect::<Vec<_>>()
        );
        metadata["minOrder"] = json!(min_order);
        metadata["maxOrder"] = json!(max_order);
        metadata["vector_layers"] = json!(
            layers
                .iter()
                .map(|layer| json!({
                    "id": layer, "fields": {}, "minzoom": min_order, "maxzoom": max_order
                }))
                .collect::<Vec<_>>()
        );
        metadata["equaltiles"] = json!({"spec": "0.1", "extent": extent, "tileY": "up"});
        let metadata = gzip(&serde_json::to_vec(&metadata)?)?;

        let mut header = [0u8; HEADER_LEN];
        header[..5].copy_from_slice(b"equat");
        header[7] = 1;
        let meta_offset = (HEADER_LEN + root.len()) as u64;
        let leaf_offset = meta_offset + metadata.len() as u64;
        let data_offset = leaf_offset + dirs.leaf_len;
        for (i, value) in [
            HEADER_LEN as u64,
            root.len() as u64,
            meta_offset,
            metadata.len() as u64,
            leaf_offset,
            dirs.leaf_len,
            data_offset,
            data_len,
            tile_count,
            dirs.entries,
            content_count,
        ]
        .into_iter()
        .enumerate()
        {
            header[8 + i * 8..16 + i * 8].copy_from_slice(&value.to_le_bytes());
        }
        // Clustered, gzip directories and tile data, MLT.
        header[96..102].copy_from_slice(&[1, 2, 2, 6, min_order, max_order]);
        for (i, bound) in [-1_800_000_000i32, -900_000_000, 1_800_000_000, 900_000_000]
            .into_iter()
            .enumerate()
        {
            header[102 + i * 4..106 + i * 4].copy_from_slice(&bound.to_le_bytes());
        }
        header[118] = min_order;
        header[127..129].copy_from_slice(&mask.to_le_bytes());

        let parent = output
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        let mut builder = tempfile::Builder::new();
        builder.prefix(".equat-output-");
        // A temporary file is its owner's alone, which persisting keeps: ask for the permissions
        // of any other file (less the umask), so that a web server can read the archive.
        #[cfg(unix)]
        builder.permissions(std::os::unix::fs::PermissionsExt::from_mode(0o666));
        let mut staged = builder.tempfile_in(parent)?;
        {
            let mut out = BufWriter::with_capacity(4 << 20, staged.as_file_mut());
            out.write_all(&header)?;
            out.write_all(&root)?;
            out.write_all(&metadata)?;
            dirs.leaves.rewind()?;
            std::io::copy(&mut dirs.leaves, &mut out)?;
            let mut readers: HashMap<_, _> = self
                .open
                .keys()
                .map(|&face| -> Result<_> {
                    let file = std::fs::File::open(self.scratch_path(face))?;
                    Ok((face, (BufReader::with_capacity(64 << 10, file), 0u64)))
                })
                .collect::<Result<_>>()?;
            let mut payload = Vec::new();
            for order in min_order..=max_order {
                for (face, scratch) in &self.open {
                    let mut merge = Merge::new(&scratch.chunks, *face, order);
                    let (reader, position) =
                        readers.get_mut(face).expect("scratch reader for each face");
                    while let Some((chunk, i)) = merge.next(&scratch.chunks) {
                        let tile = scratch.chunks[chunk][i];
                        let (offset, len) = (tile.off() as u64, tile.len());
                        if len > 0 {
                            reader.seek_relative(
                                i64::try_from(offset)? - i64::try_from(*position)?,
                            )?;
                            payload.resize(len, 0);
                            reader.read_exact(&mut payload)?;
                            out.write_all(&payload)?;
                            *position = offset + len as u64;
                        }
                    }
                }
            }
            out.flush()?;
        }
        staged.as_file().sync_all()?;
        staged.persist(output)?;
        Ok(data_offset + data_len)
    }
}

fn tile_id(face: u8, order: u8, x: u32, y: u32) -> u64 {
    fn spread(value: u32) -> u64 {
        let mut v = u64::from(value);
        for (shift, mask) in [
            (16, 0x0000_ffff_0000_ffff),
            (8, 0x00ff_00ff_00ff_00ff),
            (4, 0x0f0f_0f0f_0f0f_0f0f),
            (2, 0x3333_3333_3333_3333),
            (1, 0x5555_5555_5555_5555),
        ] {
            v = (v | (v << shift)) & mask;
        }
        v
    }
    let area = 1u64 << (2 * order);
    4 * (area - 1) + u64::from(face) * area + (spread(x) | (spread(y) << 1))
}

/// The tiles of one face and order in tile ID order, from chunks that are each sorted by ID.
struct Merge {
    /// The next and the last (exclusive) index in each chunk.
    ranges: Vec<(usize, usize)>,
    heap: BinaryHeap<Reverse<(u64, usize)>>,
}

impl Merge {
    fn new(chunks: &[Vec<TileEntry>], face: u8, order: u8) -> Self {
        let first = tile_id(face, order, 0, 0);
        let end = first + (1u64 << (2 * order));
        let ranges: Vec<_> = chunks
            .iter()
            .map(|chunk| {
                (
                    chunk.partition_point(|entry| entry.id < first),
                    chunk.partition_point(|entry| entry.id < end),
                )
            })
            .collect();
        let heap = ranges
            .iter()
            .enumerate()
            .filter(|(_, (next, end))| next < end)
            .map(|(chunk, (next, _))| Reverse((chunks[chunk][*next].id, chunk)))
            .collect();
        Self { ranges, heap }
    }

    /// The chunk and the index in it of the next tile.
    fn next(&mut self, chunks: &[Vec<TileEntry>]) -> Option<(usize, usize)> {
        let Reverse((_, chunk)) = self.heap.pop()?;
        let (next, end) = &mut self.ranges[chunk];
        let i = *next;
        *next += 1;
        if *next < *end {
            self.heap.push(Reverse((chunks[chunk][*next].id, chunk)));
        }
        Some((chunk, i))
    }
}

struct Directory {
    buffer: Vec<Entry>,
    pointers: Vec<Entry>,
    leaves: tempfile::NamedTempFile,
    leaf_len: u64,
    entries: u64,
}

impl Directory {
    fn new(scratch: &Path) -> Result<Self> {
        Ok(Self {
            buffer: Vec::with_capacity(LEAF_ENTRIES),
            pointers: Vec::new(),
            leaves: tempfile::Builder::new()
                .prefix("equat-leaves-")
                .tempfile_in(scratch)?,
            leaf_len: 0,
            entries: 0,
        })
    }

    fn push(&mut self, entry: Entry) -> Result<()> {
        if self.buffer.len() == LEAF_ENTRIES {
            self.flush()?;
        }
        self.buffer.push(entry);
        self.entries += 1;
        Ok(())
    }

    fn append_leaf(&mut self, id: u64, bytes: &[u8]) -> Result<()> {
        self.pointers.push(Entry {
            id,
            offset: self.leaf_len,
            len: u32::try_from(bytes.len())?,
            run: 0,
        });
        self.leaves.write_all(bytes)?;
        self.leaf_len += bytes.len() as u64;
        Ok(())
    }

    fn flush(&mut self) -> Result<()> {
        if let Some(first) = self.buffer.first() {
            self.append_leaf(first.id, &encode(&self.buffer)?)?;
            self.buffer.clear();
        }
        Ok(())
    }

    fn finish(&mut self) -> Result<Vec<u8>> {
        if self.pointers.is_empty() {
            let root = encode(&self.buffer)?;
            if root.len() <= ROOT_LIMIT {
                return Ok(root);
            }
        }
        self.flush()?;
        loop {
            let root = encode(&self.pointers)?;
            if root.len() <= ROOT_LIMIT {
                return Ok(root);
            }
            for chunk in std::mem::take(&mut self.pointers).chunks(LEAF_ENTRIES) {
                self.append_leaf(chunk[0].id, &encode(chunk)?)?;
            }
        }
    }
}

fn encode(entries: &[Entry]) -> Result<Vec<u8>> {
    fn varint(bytes: &mut Vec<u8>, mut value: u64) {
        while value >= 128 {
            bytes.push((value as u8) | 128);
            value >>= 7;
        }
        bytes.push(value as u8);
    }
    let mut bytes = Vec::new();
    varint(&mut bytes, entries.len() as u64);
    let mut id = 0;
    for entry in entries {
        varint(&mut bytes, entry.id - id);
        id = entry.id;
    }
    for entry in entries {
        varint(&mut bytes, u64::from(entry.run));
    }
    for entry in entries {
        varint(&mut bytes, u64::from(entry.len));
    }
    let mut end = None;
    for entry in entries {
        varint(
            &mut bytes,
            if end == Some(entry.offset) {
                0
            } else {
                entry.offset + 1
            },
        );
        end = Some(entry.offset + u64::from(entry.len));
    }
    gzip(&bytes)
}

#[cfg(test)]
mod tests {
    use std::io::Read;

    use flate2::read::GzDecoder;

    use super::{FaceWriters, HEADER_LEN, Merge, TileEntry, gzip, tile_id};
    use crate::core::body::Grs80;
    use crate::core::bundle::BundleSpec;
    use crate::core::projection::{Healpix, HealpixAuthalic, TileProjection};

    fn writers(dir: &std::path::Path, max: u8, proj: &dyn TileProjection) -> anyhow::Result<FaceWriters> {
        FaceWriters::with_spec(dir, dir, BundleSpec::vector_mlt(0, max, "test").with_projection(proj))
    }

    #[test]
    fn uses_global_morton_tile_ids() {
        assert_eq!(tile_id(11, 0, 0, 0), 11);
        assert_eq!(tile_id(0, 1, 0, 0), 12);
        assert_eq!(tile_id(0, 1, 1, 0), 13);
        assert_eq!(tile_id(11, 1, 1, 1), 59);
        assert_eq!(tile_id(0, 2, 0, 0), 60);
    }

    #[test]
    fn merges_sorted_chunks_of_one_face_and_order() -> anyhow::Result<()> {
        let chunk = |ids: &[u64]| ids.iter().map(|&id| TileEntry::new(id, id, 1)).collect::<anyhow::Result<Vec<_>>>();
        // Face 1 of order 1 has the IDs 16 to 19.
        let chunks = [chunk(&[12, 16, 19])?, vec![], chunk(&[17, 18, 20, 60])?, chunk(&[1])?];
        let mut merge = Merge::new(&chunks, 1, 1);
        let mut ids = vec![];
        while let Some((chunk, i)) = merge.next(&chunks) {
            ids.push(chunks[chunk][i].id);
        }
        assert_eq!(ids, [16, 17, 18, 19]);
        Ok(())
    }

    #[test]
    fn writes_clustered_payloads_and_reuses_duplicates() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let output = dir.path().join("small.equat");
        let mut writer = writers(dir.path(), 2, &HealpixAuthalic::new(&Grs80))?;
        let first = gzip(b"first tile")?;
        let second = gzip(b"second tile")?;
        writer.add(1, 1, 0, 0, &second)?;
        writer.add(0, 0, 0, 0, &first)?;
        writer.add(0, 1, 0, 0, &first)?;
        writer.finish_equat(&output, "test")?;

        let bytes = std::fs::read(&output)?;
        let value = |offset| u64::from_le_bytes(bytes[offset..offset + 8].try_into().unwrap());
        assert_eq!(&bytes[..8], b"equat\0\0\x01");
        assert_eq!(value(8), HEADER_LEN as u64);
        assert_eq!(value(72), 3);
        assert_eq!(value(88), 2);
        assert_eq!(&bytes[96..102], &[1, 2, 2, 6, 0, 1]);
        assert_eq!(&bytes[127..129], &[3, 0]);
        assert_eq!(&bytes[value(56) as usize..], [first, second].concat());

        let mut metadata = String::new();
        GzDecoder::new(&bytes[value(24) as usize..value(40) as usize])
            .read_to_string(&mut metadata)?;
        let metadata: serde_json::Value = serde_json::from_str(&metadata)?;
        assert_eq!(metadata["maxOrder"], 1);
        assert_eq!(metadata["equaltiles"]["tileY"], "up");
        assert_eq!(metadata["lat"], "authalic");
        assert_eq!(metadata["ellipsoid"], "GRS80");
        assert_eq!(metadata.get("kind"), None);
        assert_eq!(metadata["faces"][0].get("file"), None);
        assert!(!dir.path().join("face0.pmtiles").exists());
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn has_the_permissions_of_any_other_file() -> anyhow::Result<()> {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir()?;
        let (output, plain) = (dir.path().join("a.equat"), dir.path().join("plain"));
        std::fs::write(&plain, b"")?;
        let mut writer = writers(dir.path(), 0, &HealpixAuthalic::new(&Grs80))?;
        writer.add(0, 0, 0, 0, b"one")?;
        writer.finish_equat(&output, "test")?;
        let mode = |p| std::fs::metadata(p).map(|m| m.permissions().mode());
        assert_eq!(mode(&output)?, mode(&plain)?);
        Ok(())
    }

    #[test]
    fn tiles_cut_by_geodetic_latitude_are_refused() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let output = dir.path().join("a.equat");
        let mut writer = writers(dir.path(), 0, &Healpix)?;
        writer.add(0, 0, 0, 0, b"one")?;
        assert!(writer.finish_equat(&output, "test").unwrap_err().to_string().contains("authalic"));
        assert!(!output.exists());
        Ok(())
    }

    #[test]
    fn duplicate_addresses_leave_the_existing_archive() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let output = dir.path().join("existing.equat");
        std::fs::write(&output, b"existing")?;
        let mut writer = writers(dir.path(), 0, &HealpixAuthalic::new(&Grs80))?;
        writer.add(0, 0, 0, 0, b"one")?;
        writer.add(0, 0, 0, 0, b"two")?;
        assert!(
            writer
                .finish_equat(&output, "test")
                .unwrap_err()
                .to_string()
                .contains("duplicate")
        );
        assert_eq!(std::fs::read(&output)?, b"existing");
        assert_eq!(std::fs::read_dir(dir.path())?.count(), 1);
        Ok(())
    }
}
