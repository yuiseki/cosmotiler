//! equaltiles-builder-rs <in.osm.pbf|in.geojson|in.geojsonl> <out_dir> [--min-order 4] [--max-order 12] [--layer landuse] [--kind KIND] [--attribution TEXT] [--cache DIR]
use std::path::PathBuf;
use std::time::Instant;

use anyhow::{Context, Result, bail};
use equaltiles_builder_rs::spill::Spill;
use equaltiles_builder_rs::{archive, geojson, osm, tiler};
use rayon::prelude::*;

// glibc's malloc kept gigabytes of freed memory in its per-thread arenas after the read.
#[global_allocator]
static GLOBAL: mimalloc::MiMalloc = mimalloc::MiMalloc;

const OSM_ATTRIBUTION: &str = "OpenStreetMap・© OpenStreetMap contributors・ODbL";

fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut pos = vec![];
    let (mut min, mut max) = (4u8, 12u8);
    let mut layer_opt: Option<String> = None;
    let mut kind_opt: Option<String> = None;
    let mut attribution_opt: Option<String> = None;
    // Node locations go here: a fast disk (SSD). Default: $XDG_CACHE_HOME or ~/.cache.
    let mut cache = std::env::var_os("XDG_CACHE_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".cache")))
        .context("no cache directory: give --cache DIR")?
        .join("equaltiles-builder-rs");
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--min-order" => { min = args.get(i + 1).context("--min-order N")?.parse()?; i += 1; }
            "--max-order" => { max = args.get(i + 1).context("--max-order N")?.parse()?; i += 1; }
            "--layer" => { layer_opt = Some(args.get(i + 1).context("--layer NAME")?.clone()); i += 1; }
            "--kind" => { kind_opt = Some(args.get(i + 1).context("--kind NAME")?.clone()); i += 1; }
            "--attribution" => { attribution_opt = Some(args.get(i + 1).context("--attribution TEXT")?.clone()); i += 1; }
            "--cache" => { cache = PathBuf::from(args.get(i + 1).context("--cache DIR")?); i += 1; }
            a => pos.push(a.to_string()),
        }
        i += 1;
    }
    let [input, out] = pos.as_slice() else {
        bail!("usage: equaltiles-builder-rs <in.osm.pbf|in.geojson|in.geojsonl> <out_dir> [--min-order 4] [--max-order 12] [--layer landuse] [--kind KIND] [--attribution TEXT] [--cache DIR]")
    };
    let (input, out) = (PathBuf::from(input), PathBuf::from(out));
    std::fs::create_dir_all(&out)?;

    let swept = equaltiles_builder_rs::spill::sweep(&cache)?;
    if swept > 0 {
        eprintln!("removed {swept} scratch files of earlier runs from {}", cache.display());
    }
    let is_geojson = geojson::is_geojson_path(&input);
    let attribution = attribution_opt.unwrap_or_else(|| if is_geojson { String::new() } else { OSM_ATTRIBUTION.to_string() });

    let t = Instant::now();
    let mut spill = Spill::create(&cache)?;
    let props = if is_geojson {
        let layer = match layer_opt.as_deref() {
            Some(name) => geojson::layer_id(name).with_context(|| format!("unknown --layer {name:?} (expected one of: {})", equaltiles_builder_rs::schema::LAYERS.join(", ")))?,
            None => equaltiles_builder_rs::schema::LANDUSE,
        };
        let opts = geojson::Options { layer, kind: kind_opt };
        let (props, st) = geojson::read(&input, min, max, &opts, &mut spill)?;
        eprintln!(
            "read and cut (geojson): {} features ({} skipped) -> {} pieces ({} MB spilled), {} property sets ({} polygons cut at face edges) in {:.2?}",
            st.features_in, st.skipped, spill.pieces, spill.bytes >> 20, st.features, st.across_faces, t.elapsed()
        );
        props
    } else {
        let (props, st) = osm::read(&input, &cache, min, max, &mut spill)?;
        eprintln!(
            "read and cut: {} nodes, {} ways, {} relations -> {} pieces ({} MB spilled), {} property sets ({} relations not closed, {} ways missing nodes, {} coastline ways, {} polygons cut at face edges) in {:.2?}",
            st.nodes, st.ways, st.relations, spill.pieces, spill.bytes >> 20, st.features, st.broken_relations, st.missing_nodes, st.coastlines, st.across_faces, t.elapsed()
        );
        props
    };
    let buckets = spill.finish()?;
    let biggest = buckets.iter().map(|b| b.bytes()).max().unwrap_or(0);
    eprintln!("{} buckets, the largest {} MB {}", buckets.len(), biggest >> 20, equaltiles_builder_rs::mem());

    // A few buckets at a time: grouped, merged, encoded and compressed in parallel, then written.
    let t = Instant::now();
    let mut writers = archive::FaceWriters::new(&out, &cache, min, max, &attribution)?;
    let (mut tiles, mut features) = (0usize, 0usize);
    let list: Vec<_> = buckets.iter().collect();
    for chunk in list.chunks(rayon::current_num_threads().max(1)) {
        let done: Vec<(Vec<(tiler::TileKey, Vec<u8>)>, usize)> = chunk
            .par_iter()
            .map(|b| {
                let tiled = tiler::group(b.read()?, &props);
                let n = tiled.tiles.values().map(Vec::len).sum();
                let enc = tiled
                    .tiles
                    .iter()
                    .map(|(key, fs)| Ok((*key, archive::gzip(&tiler::encode(fs, &tiled.props)?)?)))
                    .collect::<Result<Vec<_>>>()?;
                Ok((enc, n))
            })
            .collect::<Result<_>>()?;
        for (enc, n) in done {
            features += n;
            tiles += enc.len();
            for ((k, face, ix, iy), data) in enc {
                writers.add(face, k, ix, iy, &data)?;
            }
        }
    }
    eprintln!("tiles encoded {}", equaltiles_builder_rs::mem());
    let summary = writers.finish()?;
    let n_buckets = list.len();
    drop(list);
    drop(buckets);
    eprintln!("group, encode, write: {} buckets, {} tiles, {} features, {} bytes in {:.2?}", n_buckets, tiles, features, summary.iter().map(|f| f.bytes).sum::<u64>(), t.elapsed());
    let source = format!("{} (equaltiles-builder-rs {})", input.file_name().unwrap().to_string_lossy(), env!("CARGO_PKG_VERSION"));
    archive::write_index(&out, &summary, min, max, &source, &attribution)?;
    eprintln!("done {}", equaltiles_builder_rs::mem());
    Ok(())
}
