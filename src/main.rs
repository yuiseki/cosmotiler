//! equaltiles-builder-rs <in.osm.pbf> <out_dir> [--min-order 4] [--max-order 12]
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::time::Instant;

use anyhow::{Context, Result, bail};
use equaltiles_builder_rs::{archive, osm, tiler};
use rayon::prelude::*;

const ATTRIBUTION: &str = "OpenStreetMap・© OpenStreetMap contributors・ODbL";

fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut pos = vec![];
    let (mut min, mut max) = (4u8, 12u8);
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--min-order" => { min = args.get(i + 1).context("--min-order N")?.parse()?; i += 1; }
            "--max-order" => { max = args.get(i + 1).context("--max-order N")?.parse()?; i += 1; }
            a => pos.push(a.to_string()),
        }
        i += 1;
    }
    let [input, out] = pos.as_slice() else { bail!("usage: equaltiles-builder-rs <in.osm.pbf> <out_dir> [--min-order 4] [--max-order 12]") };
    let (input, out) = (PathBuf::from(input), PathBuf::from(out));
    std::fs::create_dir_all(&out)?;

    let t = Instant::now();
    let (features, st) = osm::read(&input)?;
    eprintln!("read: {} nodes, {} ways, {} relations -> {} features ({} relations not closed, {} coastline ways) in {:.2?}", st.nodes, st.ways, st.relations, features.len(), st.broken_relations, st.coastlines, t.elapsed());

    let t = Instant::now();
    let (ff, props, ps) = tiler::project(features);
    eprintln!("project: {} face features ({} rings across faces left out) in {:.2?}", ff.len(), ps.across_faces, t.elapsed());

    let t = Instant::now();
    let tiled = tiler::tile(&ff, &props, min, max);
    eprintln!("tile: {} tiles, {} features in {:.2?}", tiled.tiles.len(), tiled.tiles.values().map(Vec::len).sum::<usize>(), t.elapsed());

    let t = Instant::now();
    let encoded: Vec<(tiler::TileKey, Vec<u8>)> = tiled
        .tiles
        .par_iter()
        .map(|(key, fs)| Ok((*key, archive::gzip(&tiler::encode(fs, &tiled.props)?)?)))
        .collect::<Result<_>>()?;
    let mut faces: BTreeMap<u8, BTreeMap<(u8, u32, u32), Vec<u8>>> = BTreeMap::new();
    for ((k, face, ix, iy), data) in encoded {
        faces.entry(face).or_default().insert((k, ix, iy), data);
    }
    eprintln!("encode: {:.2?}", t.elapsed());

    let t = Instant::now();
    let mut summary = vec![];
    for (face, ts) in &faces {
        summary.push(archive::write_face(&out, *face, ts, min, max, ATTRIBUTION)?);
    }
    let source = format!("{} (equaltiles-builder-rs {})", input.file_name().unwrap().to_string_lossy(), env!("CARGO_PKG_VERSION"));
    archive::write_index(&out, &summary, min, max, &source, ATTRIBUTION)?;
    eprintln!("write: {} faces, {} bytes in {:.2?}", summary.len(), summary.iter().map(|f| f.bytes).sum::<u64>(), t.elapsed());
    Ok(())
}
