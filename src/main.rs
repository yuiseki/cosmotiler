//! equaltiles-builder-rs <in.osm.pbf|in.geojson|in.geojsonl> <out_dir> [--min-order 4] [--max-order 12] [--layer landuse] [--kind KIND] [--attribution TEXT] [--cache DIR]
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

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
    let mut profile = false;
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
            "--profile" => { profile = true; }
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

    let t_total = Instant::now();
    let t = Instant::now();
    let mut spill = Spill::create(&cache)?;
    let mut osm_timings: Option<osm::Timings> = None;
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
        osm_timings = Some(st.timings);
        props
    };
    let t_sf = Instant::now();
    let buckets = spill.finish()?;
    let d_spill_finish = t_sf.elapsed();
    let biggest = buckets.iter().map(|b| b.bytes()).max().unwrap_or(0);
    eprintln!("{} buckets, the largest {} MB {}", buckets.len(), biggest >> 20, equaltiles_builder_rs::mem());

    // A few buckets at a time: grouped, merged, encoded and compressed in parallel, then written.
    let t = Instant::now();
    let mut writers = archive::FaceWriters::new(&out, &cache, min, max, &attribution)?;
    let (mut tiles, mut features) = (0usize, 0usize);
    let (ns_bread, ns_group, ns_encode, ns_gzip) = (AtomicU64::new(0), AtomicU64::new(0), AtomicU64::new(0), AtomicU64::new(0));
    let mut d_par_stage = Duration::ZERO;
    let mut d_writers_add = Duration::ZERO;
    let list: Vec<_> = buckets.iter().collect();
    for chunk in list.chunks(rayon::current_num_threads().max(1)) {
        let t_par = Instant::now();
        let done: Vec<(Vec<(tiler::TileKey, Vec<u8>)>, usize)> = chunk
            .par_iter()
            .map(|b| {
                let t0 = Instant::now();
                let raw = b.read()?;
                ns_bread.fetch_add(t0.elapsed().as_nanos() as u64, Ordering::Relaxed);
                let t1 = Instant::now();
                let tiled = tiler::group(raw, &props);
                ns_group.fetch_add(t1.elapsed().as_nanos() as u64, Ordering::Relaxed);
                let n = tiled.tiles.values().map(Vec::len).sum();
                let mut enc = Vec::with_capacity(tiled.tiles.len());
                for (key, fs) in &tiled.tiles {
                    let t2 = Instant::now();
                    let mlt = tiler::encode(fs, &tiled.props)?;
                    ns_encode.fetch_add(t2.elapsed().as_nanos() as u64, Ordering::Relaxed);
                    let t3 = Instant::now();
                    let gz = archive::gzip(&mlt)?;
                    ns_gzip.fetch_add(t3.elapsed().as_nanos() as u64, Ordering::Relaxed);
                    enc.push((*key, gz));
                }
                Ok((enc, n))
            })
            .collect::<Result<_>>()?;
        d_par_stage += t_par.elapsed();
        let t_wa = Instant::now();
        for (enc, n) in done {
            features += n;
            tiles += enc.len();
            for ((k, face, ix, iy), data) in enc {
                writers.add(face, k, ix, iy, &data)?;
            }
        }
        d_writers_add += t_wa.elapsed();
    }
    eprintln!("tiles encoded {}", equaltiles_builder_rs::mem());
    let t_wf = Instant::now();
    let summary = writers.finish()?;
    let d_writers_finish = t_wf.elapsed();
    let n_buckets = list.len();
    drop(list);
    drop(buckets);
    eprintln!("group, encode, write: {} buckets, {} tiles, {} features, {} bytes in {:.2?}", n_buckets, tiles, features, summary.iter().map(|f| f.bytes).sum::<u64>(), t.elapsed());
    let source = format!("{} (equaltiles-builder-rs {})", input.file_name().unwrap().to_string_lossy(), env!("CARGO_PKG_VERSION"));
    archive::write_index(&out, &summary, min, max, &source, &attribution)?;
    let d_total = t_total.elapsed();
    if profile {
        let pct = |d: Duration| 100.0 * d.as_secs_f64() / d_total.as_secs_f64().max(1e-9);
        eprintln!("=== PROFILE (wall total: {:.3}s) ===", d_total.as_secs_f64());
        if let Some(ot) = osm_timings {
            for (name, d) in [
                ("osm.pass1_relations", ot.pass1_relations),
                ("osm.pass2_read_decode", ot.pass2_read_decode),
                ("osm.pass2_nodes_extract", ot.pass2_nodes_extract),
                ("osm.pass2_nodes_write", ot.pass2_nodes_write),
                ("osm.pass2_ways_cut", ot.pass2_ways_cut),
                ("osm.pass2_ways_spill", ot.pass2_ways_spill),
                ("osm.late_assemble", ot.late_assemble),
                ("osm.late_cut", ot.late_cut),
                ("osm.late_spill", ot.late_spill),
            ] {
                eprintln!("  {name:<26} {:7.3}s ({:5.1}%)", d.as_secs_f64(), pct(d));
            }
        }
        for (name, d) in [
            ("spill.finish", d_spill_finish),
            ("buckets.par_stage (wall)", d_par_stage),
            ("writers.add", d_writers_add),
            ("writers.finish", d_writers_finish),
        ] {
            eprintln!("  {name:<26} {:7.3}s ({:5.1}%)", d.as_secs_f64(), pct(d));
        }
        let cpu_sum = |ns: &AtomicU64| Duration::from_nanos(ns.load(Ordering::Relaxed));
        let (cb, cg, ce, cz) = (cpu_sum(&ns_bread), cpu_sum(&ns_group), cpu_sum(&ns_encode), cpu_sum(&ns_gzip));
        let ctot = (cb + cg + ce + cz).as_secs_f64().max(1e-9);
        eprintln!("  --- buckets.par_stage thread-time breakdown ---");
        for (name, d) in [("bucket.read", cb), ("tiler.group", cg), ("tiler.encode (MLT)", ce), ("archive.gzip", cz)] {
            eprintln!("    {name:<24} {:7.3}s ({:5.1}% of par_stage)", d.as_secs_f64(), 100.0 * d.as_secs_f64() / ctot);
        }
    }
    eprintln!("done {}", equaltiles_builder_rs::mem());
    Ok(())
}
