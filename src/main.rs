//! cosmotiler: build map tiles from Vector (OSM PBF / GeoJSON), Imagery (GeoTIFF / equirectangular images), or DEM (GeoTIFF).
//!
//! Usage:
//!   cosmotiler [vector] <in.osm.pbf|in.geojson|in.geojsonl> <out.pmtiles|out_dir> [options]
//!   cosmotiler imagery <in1.tif> [in2.tif ...] <out.pmtiles|out_dir> [--projection mercator|healpix] [--latitude authalic|geodetic] [--ellipsoid wgs84|grs80] [--equaltiles-spec latest] [--min-zoom 0] [--max-zoom 4] [--format png|webp|jpg] [--tile-size 256] [--resampling bilinear|nearest] [--attribution TEXT] [--cache DIR]
//!   cosmotiler dem <in1.tif> [in2.tif ...] <out.pmtiles|out_dir> [--projection mercator|healpix] [--latitude authalic|geodetic] [--ellipsoid wgs84|grs80] [--equaltiles-spec latest] [--min-zoom 0] [--max-zoom 4] [--encoding terrarium|mapbox] [--tile-size 256] [--resampling bilinear|nearest] [--attribution TEXT] [--cache DIR]

use std::cell::RefCell;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use cosmotiler::core::body::{self, ReferenceBody};
use cosmotiler::core::bundle::{self, DemEncoding, DemFormat, ImageFormat};
use cosmotiler::core::equaltiles::{self, Spec};
use cosmotiler::core::projection::{Healpix, HealpixAuthalic, TileProjection, WebMercator};
use cosmotiler::raster::geotiff::{OverviewTarget, TiledGeoTiff, geotiff_dimensions, read_dem_geotiff_on, read_imagery_file_for_zoom_on, read_imagery_file_on};
use cosmotiler::raster::grid::{BoxedImageryMosaic, DemMosaic, DemSource, ImageryMosaic, ImagerySource, Resampling};
use cosmotiler::raster::hpxd;
use cosmotiler::raster::tiler::{RasterOptions, build_dem_with, build_hpxd, build_imagery_with};
use cosmotiler::vector::geom::Rect;
use cosmotiler::vector::props::Props;
use cosmotiler::vector::schema::{self as schemas, Schema, TileProps};
use cosmotiler::vector::sources::{geojson, osm, overture, overture_release};
use cosmotiler::vector::spill::Spill;
use cosmotiler::vector::tiler::{self, TileFeature, TileGeom};
use rayon::prelude::*;

mod geojson_passthrough;
mod imagery_options;

// glibc's malloc kept gigabytes of freed memory in its per-thread arenas after the read.
#[global_allocator]
static GLOBAL: mimalloc::MiMalloc = mimalloc::MiMalloc;

/// Compressed tile payload sent from worker threads to the archive writer thread.
enum TileBytes {
    Owned(Vec<u8>),
    Shared(Arc<[u8]>),
}

/// An encoded tile, and the ids of the tiles that have the same features.
struct MadeTile {
    id: u64,
    key: tiler::TileKey,
    data: TileBytes,
    same: Vec<u64>,
}

/// Exact canonical key for simple tiles (<= 2 features, <= 16 total vertices) such as full-tile
/// ocean, land, water, forest, or single-feature tiles. Exact `Eq` prevents any hash-collision
/// deduplication errors.
#[derive(Hash, PartialEq, Eq)]
struct SimpleTileKey {
    feats: Vec<(u8, TileGeom, Props)>,
}

const SIMPLE_TILE_CACHE_MAX: usize = 16384;

const FULL_SQUARE_CCW: [[i32; 2]; 5] = [[0, 0], [4096, 0], [4096, 4096], [0, 4096], [0, 0]];
const FULL_SQUARE_XYZ_CW: [[i32; 2]; 5] = [[0, 4096], [0, 0], [4096, 0], [4096, 4096], [0, 4096]];

#[inline]
fn is_full_square(g: &TileGeom) -> Option<u8> {
    if let TileGeom::Polygons(ps) = g {
        if ps.len() == 1 && ps[0].len() == 1 {
            let r = ps[0][0].as_slice();
            if r == FULL_SQUARE_XYZ_CW {
                return Some(1);
            }
            if r == FULL_SQUARE_CCW {
                return Some(2);
            }
        }
    }
    None
}

thread_local! {
    static TLS_SIMPLE_TILES: RefCell<HashMap<SimpleTileKey, Arc<[u8]>>> = RefCell::new(HashMap::new());
    /// Zero-geometry-clone cache for single-feature full-tile squares (ocean, land, forest, etc.):
    /// keyed by `(layer, winding_kind, Props)`, with a 1-entry MRU for zero-clone consecutive hits.
    static TLS_FULL_SQUARES: RefCell<(Option<(u8, u8, Props, Arc<[u8]>)>, HashMap<(u8, u8, Props), Arc<[u8]>>)> =
        RefCell::new((None, HashMap::new()));
}

fn geom_vertex_count(g: &TileGeom) -> usize {
    match g {
        TileGeom::Point(_) => 1,
        TileGeom::Full { .. } => 5,
        TileGeom::Points(ps) => ps.len(),
        TileGeom::Lines(ls) => ls.iter().map(|l| l.len()).sum(),
        TileGeom::Polygons(ps) => ps.iter().flat_map(|r| r.iter()).map(|ring| ring.len()).sum(),
    }
}

fn simple_tile_key(fs: &[TileFeature], props: &TileProps<'_>) -> Option<SimpleTileKey> {
    if fs.len() > 4 {
        return None;
    }
    let verts: usize = fs.iter().map(|f| geom_vertex_count(&f.geom)).sum();
    if verts > 32 {
        return None;
    }
    let feats = fs.iter().map(|f| (f.layer, f.geom.clone(), props.get(f.props).clone())).collect();
    Some(SimpleTileKey { feats })
}

const OSM_ATTRIBUTION: &str = "OpenStreetMap・© OpenStreetMap contributors・ODbL";
const OVERTURE_ATTRIBUTION: &str = "© OpenStreetMap contributors, Overture Maps Foundation";

fn default_cache() -> Result<PathBuf> {
    Ok(std::env::var_os("XDG_CACHE_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".cache")))
        .context("no cache directory: give --cache DIR")?
        .join("cosmotiler"))
}

fn main() -> Result<()> {
    cosmotiler::os::allow_open_files();
    let raw_args: Vec<String> = std::env::args().skip(1).collect();
    match raw_args.first().map(String::as_str) {
        Some("vector") => run_vector(&raw_args[1..]),
        Some("imagery") => run_imagery(&raw_args[1..]),
        Some("dem") => run_dem(&raw_args[1..]),
        Some("-h" | "--help") | None => {
            eprintln!(
                "usage:\n  \
                 cosmotiler [vector] <in.osm.pbf|in.geojson|in.geojsonl|overture_dir|overture:RELEASE> <out.pmtiles|out.equat|out_dir> [--schema shortbread|openmaptiles|protomaps|equaltiles|overture] [--projection mercator|healpix] [--latitude authalic|geodetic] [--ellipsoid wgs84|grs80] [--equaltiles-spec latest] [--min-zoom 4] [--max-zoom 14 (up to 16)] [--order-step 1] [--layer LAYER] [--kind KIND] [--geojson-passthrough] [--attribution TEXT] [--cache DIR] [--natural-earth DIR|FILE.gpkg[.zip]|none] [--landcover FILE.gpkg|none] [--qrank qrank.csv.gz|none] [--bounds W,S,E,N] [--water-polygons water_polygons.parquet|none] [--lake-centerlines lake_centerline.parquet|none] [--download] [--sources DIR] [--spill-memory SIZE] [--mlt-profile fast|web] [--join-features] [--profile]\n  \
                 {}\n  \
                 cosmotiler dem <in1.tif> [in2.tif ...] <out.pmtiles|out_dir> [--projection mercator|healpix] [--latitude authalic|geodetic] [--ellipsoid wgs84|grs80] [--equaltiles-spec latest] [--body wgs84|grs80|earth|moon|mercury|venus|mars] [--min-zoom 0] [--max-zoom 4] [--format webp|png|hpxd] [--encoding terrarium|mapbox|hpxd-v4|hpxd-v3] [--height-step 1] [--tolerance 0] [--order-step 1] [--tile-size 512] [--resampling bilinear|nearest] [--attribution TEXT] [--cache DIR]",
                imagery_options::USAGE
            );
            Ok(())
        }
        // Backwards-compatible default: treat positional input directly as vector mode.
        _ => run_vector(&raw_args),
    }
}

/// What the schema draws from Natural Earth, at `path`; an error when it reads it and nothing is
/// said of it.
fn read_natural_earth(schema: &dyn Schema, path: Option<&str>, cache: &std::path::Path, within: Option<Rect>) -> Result<Vec<cosmotiler::vector::geom::Feature>> {
    match (schema.natural_earth_tables().is_empty(), path) {
        (true, _) | (false, Some("none")) => Ok(vec![]),
        (false, None) => bail!(
            "the {} schema draws low zooms from Natural Earth: give --natural-earth DIR (the folder of its ne_*.zip files: {}) or --natural-earth natural_earth_vector.gpkg (or .gpkg.zip), --natural-earth none to go without, or --download to fetch it",
            schema.name(),
            schema.natural_earth_tables().join(", ")
        ),
        (false, Some(path)) => {
            let t_ne = Instant::now();
            let path = cosmotiler::natural_earth::unzipped_gpkg(std::path::Path::new(path), &cache.join("natural-earth"))?;
            let (fs, records) = cosmotiler::natural_earth::read_for(schema, &path, within)?;
            eprintln!("natural earth: {} tables, {records} records -> {} features in {:.2?}", schema.natural_earth_tables().len(), fs.len(), t_ne.elapsed());
            Ok(fs)
        }
    }
}

/// Gives the schema Wikidata's QRank, at `path`; an error when it reads it and nothing is said of it.
fn read_qrank(schema: &dyn Schema, path: Option<&str>) -> Result<()> {
    match (schema.reads_qrank(), path) {
        (false, _) | (true, Some("none")) => {}
        (true, None) => bail!("the {} schema ranks POIs by Wikidata's QRank: give --qrank qrank.csv.gz, --qrank none to go without, or --download to fetch it", schema.name()),
        (true, Some(path)) => {
            let t_q = Instant::now();
            // The lowest rank the schemas grade by.
            let q = cosmotiler::qrank::QRank::read(std::path::Path::new(path), 2500)?;
            eprintln!("qrank: {} items ranked 2500 or more in {:.2?}", q.len(), t_q.elapsed());
            schema.keep_qrank(q);
        }
    }
    Ok(())
}

/// `west,south,east,north` in degrees.
fn parse_bounds(s: &str) -> Result<Rect> {
    let v: Vec<f64> = s.split(',').map(|x| x.trim().parse()).collect::<Result<_, _>>().with_context(|| format!("--bounds {s:?}: expected west,south,east,north"))?;
    match v[..] {
        [x0, y0, x1, y1] if (-180.0..x1).contains(&x0) && (-90.0..y1).contains(&y0) && x1 <= 180.0 && y1 <= 90.0 => Ok(Rect { x0, y0, x1, y1 }),
        _ => bail!("--bounds {s:?}: expected west,south,east,north in degrees, west below east and south below north"),
    }
}

/// The highest zoom (Norder) vector tiles are written at, as in Planetiler.
const MAX_VECTOR_ZOOM: u8 = 16;

fn run_vector(args: &[String]) -> Result<()> {
    let mut pos = vec![];
    // Zoom 14 by default, as Planetiler; up to 16 when asked.
    let (mut min, mut max) = (4u8, 14u8);
    let mut layer_opt: Option<String> = None;
    let mut kind_opt: Option<String> = None;
    let mut attribution_opt: Option<String> = None;
    let mut profile = false;
    let mut mercator = true;
    let mut latitude: Option<String> = None;
    let mut ellipsoid: Option<String> = None;
    let mut eq_spec: &'static Spec = equaltiles::latest();
    let mut center: Option<(f64, f64, Option<u8>)> = None;
    let mut mlt_profile = tiler::MltProfile::default();
    let mut schema_opt: Option<&'static dyn Schema> = None;
    let mut geojson_passthrough = false;
    let mut spill_memory = 0usize;
    let mut order_step = 1u8;
    let mut join_features = false;
    let mut natural_earth: Option<String> = None;
    let mut landcover: Option<String> = None;
    let mut qrank: Option<String> = None;
    let mut water_polygons: Option<String> = None;
    let mut lake_centerlines: Option<String> = None;
    let mut download = false;
    let mut bounds: Option<Rect> = None;
    let mut sources: Option<PathBuf> = None;
    let mut cache = default_cache()?;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--min-order" | "--min-zoom" => {
                min = args.get(i + 1).context("--min-zoom N")?.parse()?;
                i += 1;
            }
            "--max-order" | "--max-zoom" => {
                max = args.get(i + 1).context("--max-zoom N")?.parse()?;
                i += 1;
            }
            "--order-step" => {
                order_step = args.get(i + 1).context("--order-step N")?.parse()?;
                i += 1;
            }
            "--layer" => {
                layer_opt = Some(args.get(i + 1).context("--layer NAME")?.clone());
                i += 1;
            }
            "--kind" => {
                kind_opt = Some(args.get(i + 1).context("--kind NAME")?.clone());
                i += 1;
            }
            "--attribution" => {
                attribution_opt = Some(args.get(i + 1).context("--attribution TEXT")?.clone());
                i += 1;
            }
            "--cache" => {
                cache = PathBuf::from(args.get(i + 1).context("--cache DIR")?);
                i += 1;
            }
            "--profile" => {
                profile = true;
            }
            "--join-features" => {
                join_features = true;
            }
            "--natural-earth" => {
                natural_earth = Some(args.get(i + 1).context("--natural-earth DIR|FILE.gpkg|none")?.clone());
                i += 1;
            }
            "--landcover" => {
                landcover = Some(args.get(i + 1).context("--landcover FILE.gpkg|none")?.clone());
                i += 1;
            }
            "--water-polygons" => {
                water_polygons = Some(args.get(i + 1).context("--water-polygons FILE.parquet|none")?.clone());
                i += 1;
            }
            "--lake-centerlines" => {
                lake_centerlines = Some(args.get(i + 1).context("--lake-centerlines FILE.parquet|none")?.clone());
                i += 1;
            }
            "--bounds" => {
                bounds = Some(parse_bounds(args.get(i + 1).context("--bounds W,S,E,N")?)?);
                i += 1;
            }
            "--download" => {
                download = true;
            }
            "--sources" => {
                sources = Some(PathBuf::from(args.get(i + 1).context("--sources DIR")?));
                i += 1;
            }
            "--qrank" => {
                qrank = Some(args.get(i + 1).context("--qrank qrank.csv.gz|none")?.clone());
                i += 1;
            }
            "--geojson-passthrough" => {
                geojson_passthrough = true;
            }
            "--schema" => {
                let name = args.get(i + 1).context("--schema NAME")?;
                let known = || schemas::all().iter().map(|s| s.name()).collect::<Vec<_>>().join(", ");
                schema_opt = Some(schemas::by_name(name).with_context(|| format!("unknown --schema {name:?} (expected one of: {})", known()))?);
                i += 1;
            }
            "--mlt-profile" => {
                mlt_profile = match args.get(i + 1).context("--mlt-profile fast|web")?.as_str() {
                    "web" => tiler::MltProfile::Web,
                    "fast" => tiler::MltProfile::Fast,
                    other => bail!("unknown --mlt-profile {other:?} (expected web or fast)"),
                };
                i += 1;
            }
            "--spill-memory" => {
                spill_memory = cosmotiler::vector::spill::parse_size(args.get(i + 1).context("--spill-memory SIZE (e.g. 40G)")?)?;
                i += 1;
            }
            "--latitude" => {
                latitude = Some(args.get(i + 1).context("--latitude authalic|geodetic")?.clone());
                i += 1;
            }
            "--ellipsoid" => {
                ellipsoid = Some(args.get(i + 1).context("--ellipsoid wgs84|grs80")?.clone());
                i += 1;
            }
            "--equaltiles-spec" => {
                eq_spec = parse_spec(args.get(i + 1).context("--equaltiles-spec latest|YYYY-MM-DD")?)?;
                i += 1;
            }
            "--center" => {
                center = Some(parse_center(args.get(i + 1).context("--center lon,lat[,zoom]")?)?);
                i += 1;
            }
            "--projection" => {
                mercator = match args.get(i + 1).context("--projection mercator|healpix")?.as_str() {
                    "healpix" | "equaltiles" => false,
                    "mercator" | "webmercator" | "xyz" => true,
                    other => bail!("unknown --projection {other:?} (expected mercator or healpix)"),
                };
                i += 1;
            }
            a if a.starts_with("--") => bail!("unknown option {a}"),
            a => pos.push(a.to_string()),
        }
        i += 1;
    }
    let [input, out] = pos.as_slice() else {
        bail!(
            "usage: cosmotiler [vector] <in.osm.pbf|in.geojson|in.geojsonl|overture_dir|overture:RELEASE> <out.pmtiles|out.equat|out_dir> [--schema shortbread|openmaptiles|protomaps|equaltiles|overture] [--projection mercator|healpix] [--latitude authalic|geodetic] [--ellipsoid wgs84|grs80] [--equaltiles-spec latest] [--min-zoom 4] [--max-zoom 14 (up to 16)] [--order-step 1] [--layer LAYER] [--kind KIND] [--geojson-passthrough] [--attribution TEXT] [--cache DIR] [--natural-earth DIR|FILE.gpkg[.zip]|none] [--landcover FILE.gpkg|none] [--qrank qrank.csv.gz|none] [--bounds W,S,E,N] [--water-polygons water_polygons.parquet|none] [--lake-centerlines lake_centerline.parquet|none] [--download] [--sources DIR] [--spill-memory SIZE] [--mlt-profile fast|web] [--join-features] [--profile]"
        )
    };
    if max > MAX_VECTOR_ZOOM {
        bail!("--max-zoom {max}: vector tiles go up to zoom {MAX_VECTOR_ZOOM}");
    }
    if min > max {
        bail!("--min-zoom {min} is above --max-zoom {max}");
    }
    if order_step == 0 || (max - min) % order_step != 0 {
        bail!("--order-step {order_step} does not lead from order {min} to order {max}");
    }
    if order_step > 1 && mercator {
        bail!("--order-step requires --projection healpix");
    }
    if sources.is_some() && !download {
        bail!("--sources is the folder --download uses: give --download too");
    }
    let release = overture_release::named(input);
    let (mut input, out) = (PathBuf::from(input), PathBuf::from(out));
    let equat = out.extension().is_some_and(|ext| ext == "equat");
    if equat && mercator {
        bail!(".equat output requires --projection healpix");
    }
    let proj: &dyn TileProjection = tile_projection(mercator, latitude.as_deref(), ellipsoid.as_deref(), eq_spec, None)?;
    if equat && proj.authalic_body().is_none() {
        bail!(".equat output holds tiles cut by authalic latitude only: leave out --latitude geodetic, or give a directory");
    }
    if geojson_passthrough {
        if mercator || !geojson::is_geojson_path(&input) || schema_opt.is_some() || kind_opt.is_some() {
            bail!("--geojson-passthrough requires GeoJSON and HEALPix, with no --schema or --kind");
        }
        if natural_earth.is_some() || landcover.is_some() || water_polygons.is_some() || lake_centerlines.is_some() || qrank.is_some() || download {
            bail!("--geojson-passthrough does not take schema-specific auxiliary data");
        }
        if bounds.is_some() || center.is_some() {
            bail!("--geojson-passthrough does not take --bounds or --center");
        }
    }
    if equat && out.is_dir() {
        bail!("{} is a directory, not a file to write", out.display());
    }
    if mercator {
        if out.extension().is_none_or(|e| e != "pmtiles") {
            bail!("with --projection mercator the output is one archive: give a path ending in .pmtiles");
        }
        if let Some(d) = out.parent().filter(|d| !d.as_os_str().is_empty()) {
            std::fs::create_dir_all(d)?;
        }
    } else if !equat && !geojson_passthrough {
        std::fs::create_dir_all(&out)?;
    }

    let swept = cosmotiler::vector::spill::sweep(&cache)?;
    if swept > 0 {
        eprintln!("removed {swept} scratch files of earlier runs from {}", cache.display());
    }
    let is_geojson = geojson::is_geojson_path(&input);
    let is_overture = release.is_some() || overture::is_overture_path(&input);
    // Shortbread unless asked otherwise, for OpenStreetMap and GeoJSON alike; Overture Maps as it is.
    let schema = schema_opt.unwrap_or_else(|| if is_overture { &schemas::Overture } else { schemas::default_schema() });
    let reads = |s: &dyn Schema| if is_overture { s.reads_overture() } else { s.reads_osm() };
    if !is_geojson && !reads(schema) {
        let readers: Vec<_> = schemas::all().iter().filter(|s| reads(**s)).map(|s| s.name()).collect();
        bail!("the {} schema does not read {}: give --schema {}", schema.name(), if is_overture { "Overture Maps" } else { "OpenStreetMap" }, readers.join(" or "));
    }
    if let Some(r) = release {
        let Some(within) = bounds else { bail!("overture:{r}: give --bounds W,S,E,N: a release is hundreds of gigabytes") };
        if !download {
            bail!("overture:{r}: give --download to fetch it, or the folder of a release you have");
        }
        let src = cosmotiler::download::Sources::new(sources.clone().unwrap_or_else(|| cache.join("sources")));
        input = src.fetch_overture(schema, r, within)?;
    }
    if bounds.is_some() && !is_overture {
        bail!("--bounds is for Overture Maps: an extract of OpenStreetMap has its bounds in its header");
    }
    let attribution = attribution_opt.unwrap_or_else(|| {
        if is_geojson {
            String::new()
        } else if is_overture {
            OVERTURE_ATTRIBUTION.to_string()
        } else {
            OSM_ATTRIBUTION.to_string()
        }
    });

    // What the schema reads and no option names. GeoJSON is read alone.
    if download && !is_geojson {
        let src = cosmotiler::download::Sources::new(sources.unwrap_or_else(|| cache.join("sources")));
        let text = |p: PathBuf| p.into_os_string().into_string().map_err(|p| anyhow::anyhow!("{p:?} is not UTF-8"));
        if natural_earth.is_none() {
            natural_earth = src.fetch_natural_earth(schema)?.map(text).transpose()?;
        }
        if landcover.is_none() && schema.reads_landcover() && !is_overture {
            landcover = Some(text(src.fetch_landcover()?)?);
        }
        if qrank.is_none() && schema.reads_qrank() {
            qrank = Some(text(src.fetch_qrank()?)?);
        }
        if lake_centerlines.is_none() && schema.reads_lake_centerlines() && !is_overture {
            lake_centerlines = Some(text(src.fetch_lake_centerlines()?)?);
        }
        if water_polygons.is_none() && schema.ocean().is_some() && !is_overture {
            water_polygons = Some(text(src.fetch_water_polygons()?)?);
        }
    }

    let t_total = Instant::now();
    let t = Instant::now();
    let mut spill = if spill_memory > 0 { Spill::in_memory(&cache, spill_memory)? } else { Spill::create(&cache)? }.with_order_step(min, order_step);
    if geojson_passthrough {
        return geojson_passthrough::run(
            &input,
            &out,
            &cache,
            proj,
            spill,
            geojson_passthrough::Options {
                orders: min..=max,
                order_step,
                default_layer: layer_opt.as_deref().unwrap_or("features"),
                attribution,
                profile: mlt_profile,
                equaltiles: eq_spec,
            },
        );
    }
    let d_spill_create = t.elapsed();
    let mut osm_timings: Option<osm::Timings> = None;
    let mut clip_bounds: Option<[f64; 4]> = None;
    let d_read: Duration;
    let props = if is_geojson {
        let mut opts = geojson::Options::for_schema(schema);
        if let Some(name) = layer_opt.as_deref() {
            opts.layer = geojson::layer_id(schema.layers(), name)
                .with_context(|| format!("unknown --layer {name:?} in the {} schema (expected one of: {})", schema.name(), schema.layers().join(", ")))?;
        }
        opts.kind = kind_opt;
        let t_read = Instant::now();
        let (props, st) = geojson::read_with(proj, &input, min, max, &opts, &mut spill)?;
        d_read = t_read.elapsed();
        eprintln!(
            "read and cut (geojson): {} features ({} skipped) -> {} pieces ({} MB spilled), {} property sets ({} polygons cut at face edges) in {:.2?}",
            st.features_in,
            st.skipped,
            spill.pieces,
            spill.bytes >> 20,
            st.features,
            st.across_faces,
            t.elapsed()
        );
        props
    } else if is_overture {
        let t_read = Instant::now();
        // Land cover and water are Overture's own.
        let ne = read_natural_earth(schema, natural_earth.as_deref(), &cache, bounds)?;
        read_qrank(schema, qrank.as_deref())?;
        clip_bounds = bounds.map(|r| [r.x0, r.y0, r.x1, r.y1]);
        let (props, st) = overture::read(schema, proj, &input, min, max, ne, bounds, &mut spill)?;
        d_read = t_read.elapsed();
        eprintln!(
            "read and cut (Overture Maps): {} files, {} rows -> {} pieces ({} MB spilled), {} property sets ({} polygons cut at face edges) in {:.2?} {}",
            st.files,
            st.rows,
            spill.pieces,
            spill.bytes >> 20,
            st.features,
            st.across_faces,
            t.elapsed(),
            cosmotiler::mem()
        );
        props
    } else {
        let t_read = Instant::now();
        // Within the extract's bounds, as Planetiler reads other sources.
        let within = osm::header_bounds(&input)?;
        // Natural Earth first: the schema joins some of it with OpenStreetMap.
        // The ranks have nothing to do with it, and take their time as well.
        let (ne, ranks) = std::thread::scope(|sc| {
            let ranks = sc.spawn(|| read_qrank(schema, qrank.as_deref()));
            let ne = (|| -> Result<_> {
                let mut ne = read_natural_earth(schema, natural_earth.as_deref(), &cache, within)?;
                match (schema.reads_landcover(), landcover.as_deref()) {
                    (false, _) | (true, Some("none")) => {}
                    (true, None) => bail!(
                        "the {} schema draws land cover at low zooms: give --landcover daylight-landcover.gpkg, --landcover none to go without, or --download to fetch it",
                        schema.name()
                    ),
                    (true, Some(path)) => {
                        let t_lc = Instant::now();
                        let (fs, records) = cosmotiler::natural_earth::read_landcover(schema, std::path::Path::new(path), within)?;
                        eprintln!("land cover: {records} records -> {} features in {:.2?}", fs.len(), t_lc.elapsed());
                        ne.extend(fs);
                    }
                }
                Ok(ne)
            })();
            (ne, ranks.join().unwrap_or_else(|e| std::panic::resume_unwind(e)))
        });
        let ne = ne?;
        ranks?;
        // Lake centerlines (Planetiler's lake_centerline.parquet), for the schemas that label
        // waters along them; without, each water has a point.
        match (schema.reads_lake_centerlines(), lake_centerlines.as_deref()) {
            (false, _) | (true, None | Some("none")) => {}
            (true, Some(path)) => {
                let t_cl = Instant::now();
                let (lines, st) = cosmotiler::lake_centerlines::read(std::path::Path::new(path), within)?;
                eprintln!(
                    "lake centerlines: {} of {} row groups read, {} rows -> {} waters in {:.2?}",
                    st.row_groups_read,
                    st.row_groups,
                    st.rows_read,
                    lines.len(),
                    t_cl.elapsed()
                );
                schema.keep_lake_centerlines(lines);
            }
        }
        // The sea from water polygons (Planetiler's water_polygons.parquet), else from the extract's
        // coastlines: those fill land beyond the extract but within its header's box with sea.
        let ocean = match water_polygons.as_deref() {
            None | Some("none") => None,
            Some(_) if schema.ocean().is_none() => None,
            Some(path) => {
                let t_wp = Instant::now();
                // The land is what the sea leaves of the squares the file is split into: those have
                // to be read whole. (Each projection but Web Mercator ends at the bounds.)
                let read_in = if mercator && schema.land().is_some() { within.map(|b| cosmotiler::water_polygons::squares(&b)) } else { within };
                let (polys, st) = cosmotiler::water_polygons::read(std::path::Path::new(path), read_in)?;
                eprintln!(
                    "water polygons: {} of {} row groups read, {} rows -> {} polygons in {:.2?}",
                    st.row_groups_read,
                    st.row_groups,
                    st.rows_read,
                    polys.len(),
                    t_wp.elapsed()
                );
                Some(polys)
            }
        };
        let (props, st) = osm::read_schema_with_ocean(schema, proj, &input, &cache, min, max, ne, ocean, &mut spill)?;
        d_read = t_read.elapsed();
        eprintln!(
            "read and cut: {} nodes, {} ways, {} relations -> {} pieces ({} MB spilled), {} property sets ({} relations not closed, {} ways missing nodes, {} coastline ways, {} polygons cut at face edges) in {:.2?}",
            st.nodes,
            st.ways,
            st.relations,
            spill.pieces,
            spill.bytes >> 20,
            st.features,
            st.broken_relations,
            st.missing_nodes,
            st.coastlines,
            st.across_faces,
            t.elapsed()
        );
        if st.coast_ends_inside > 0 {
            eprintln!(
                "warning: {} coastline ends stop inside the box of land and were taken out to its edge: land there may be wrong. Coastlines from beyond an extract's area are cut away when the file has bounds (osmium extract --set-bounds).",
                st.coast_ends_inside
            );
        }
        osm_timings = Some(st.timings);
        clip_bounds = st.header_bounds.map(|r| [r.x0, r.y0, r.x1, r.y1]);
        props
    };
    let t_sf = Instant::now();
    let buckets = spill.finish()?;
    let d_spill_finish = t_sf.elapsed();
    let biggest = buckets.iter().map(|b| b.bytes()).max().unwrap_or(0);
    eprintln!("{} buckets, the largest {} MB, {} MB in memory {}", buckets.len(), biggest >> 20, buckets.in_memory() >> 20, cosmotiler::mem());

    // A few buckets at a time: grouped, merged, encoded and compressed in parallel, then written.
    let t = Instant::now();
    let mut spec = bundle::BundleSpec::vector_mlt_layers(min, max, attribution.clone(), schema.layers()).with_order_step(order_step).with_projection(proj).with_equaltiles(eq_spec);
    if mercator {
        if let Some(cb) = clip_bounds {
            spec = spec.with_bounds(cb);
        }
        if let Some((lon, lat, cz)) = center {
            spec = spec.with_center(lon, lat, cz);
        }
    } else if center.is_some() {
        bail!("--center is for Web Mercator (--projection mercator), not EqualTiles");
    }
    let writers = if mercator {
        bundle::FaceWriters::xyz(&out, &cache, spec)?
    } else if equat {
        let parent = out.parent().filter(|path| !path.as_os_str().is_empty()).unwrap_or_else(|| std::path::Path::new("."));
        bundle::FaceWriters::with_spec(parent, &cache, spec)?
    } else {
        bundle::FaceWriters::with_spec(&out, &cache, spec)?
    };
    let d_writers_create = t.elapsed();
    let (ns_bread, ns_group, ns_tile_post, ns_encode, ns_gzip, ns_send) =
        (AtomicU64::new(0), AtomicU64::new(0), AtomicU64::new(0), AtomicU64::new(0), AtomicU64::new(0), AtomicU64::new(0));
    let tile_cache_hits = AtomicU64::new(0);
    let mut list: Vec<_> = buckets.iter().collect();
    // Biggest first, so that the last buckets to finish are small ones.
    list.sort_by_cached_key(|b| std::cmp::Reverse(b.bytes()));
    // Buckets in parallel, and the tiles of a bucket too; each bucket's tiles go to a thread that
    // adds them to the archives as they come (the archives sort tiles when they are finished).
    let t_par = Instant::now();
    let (writers, tiles, features, d_writers_add) = std::thread::scope(|sc| -> Result<_> {
        let (tx, rx) = std::sync::mpsc::sync_channel::<(Vec<MadeTile>, usize)>(2 * rayon::current_num_threads());
        let writer = sc.spawn(move || -> Result<_> {
            let mut writers = writers;
            let (mut tiles, mut features, mut d_add) = (0usize, 0usize, Duration::ZERO);
            for (enc, n) in rx {
                let t_wa = Instant::now();
                features += n;
                for MadeTile { id: tid, key: (k, face, ix, iy), data, same } in enc {
                    tiles += 1 + same.len();
                    match &data {
                        TileBytes::Shared(arc) => writers.add_shared(face, tid, k, ix, iy, arc.as_ptr() as usize, arc.as_ref())?,
                        TileBytes::Owned(v) => writers.add_with_id(face, tid, k, ix, iy, v.as_slice())?,
                    }
                    writers.add_same(face, same)?;
                }
                d_add += t_wa.elapsed();
            }
            Ok((writers, tiles, features, d_add))
        });
        // Process huge buckets two at a time on the outer loop with a 1-bucket read-ahead thread
        // so all Rayon workers collaborate on their inner `group_vec` + `tiles.into_par_iter()`
        // while keeping peak RSS bounded on large extracts (US/Planet). Scale the threshold with
        // thread count so concurrent smaller buckets stay within ~128 MB raw (~0.6-1 GB expanded).
        let big_threshold = ((128usize << 20) / rayon::current_num_threads().max(1)).clamp(8 << 20, 32 << 20) as u64;
        let (big, small): (Vec<_>, Vec<_>) = list.iter().copied().partition(|b| b.bytes() >= big_threshold);
        let process_run =
            |tx: &std::sync::mpsc::SyncSender<_>, raw: Vec<tiler::Piece>, same: &HashMap<tiler::TileKey, Vec<tiler::TileKey>>, sorted: bool, par_tiles: bool| -> Result<()> {
                let t1 = Instant::now();
                let (mut tiles, tprops) = tiler::group_vec_with_order(raw, &props, Some(schema), sorted, par_tiles);
                ns_group.fetch_add(t1.elapsed().as_nanos() as u64, Ordering::Relaxed);
                if par_tiles && tiles.len() > 1 {
                    tiles.sort_unstable_by_key(|(_, fs)| std::cmp::Reverse(fs.len()));
                }
                let encode_tile = |(key, mut fs): (tiler::TileKey, Vec<tiler::TileFeature>)| -> Result<_> {
                    let tp0 = Instant::now();
                    // The schema's work across the features of the tile.
                    let mut tile_props = TileProps::new(&tprops);
                    fs = schema.tile(key.0, max, fs, &mut tile_props);
                    if join_features {
                        fs = tiler::merge(fs);
                    }
                    fs = cosmotiler::vector::validity::repair(fs);
                    let count = fs.len();
                    let key = if mercator {
                        let (z, x, y) = tiler::to_xyz(key, &mut fs);
                        (z, 0, x, y)
                    } else {
                        key
                    };
                    let tid = bundle::FaceWriters::tile_id(key.0, key.2, key.3)?;
                    ns_tile_post.fetch_add(tp0.elapsed().as_nanos() as u64, Ordering::Relaxed);
                    // Ultra-fast path for single full-tile squares (ocean, land, forest, water).
                    if fs.len() == 1 {
                        if let Some(wk) = is_full_square(&fs[0].geom) {
                            let layer = fs[0].layer;
                            let p = tile_props.get(fs[0].props);
                            if let Some(hit) = TLS_FULL_SQUARES.with(|c| {
                                let mut state = c.borrow_mut();
                                if let Some((ml, mw, ref mp, ref marc)) = state.0 {
                                    if ml == layer && mw == wk && mp == p {
                                        return Some(Arc::clone(marc));
                                    }
                                }
                                let found = state.1.get(&(layer, wk, p.clone())).cloned();
                                if let Some(ref arc) = found {
                                    state.0 = Some((layer, wk, p.clone(), Arc::clone(arc)));
                                }
                                found
                            }) {
                                tile_cache_hits.fetch_add(1, Ordering::Relaxed);
                                return Ok(((tid, key, TileBytes::Shared(hit)), count));
                            }
                            let t2 = Instant::now();
                            let mlt = tiler::encode_layers(&fs, &tile_props, mlt_profile, schema.layers())?;
                            ns_encode.fetch_add(t2.elapsed().as_nanos() as u64, Ordering::Relaxed);
                            let t3 = Instant::now();
                            let gz = bundle::gzip(&mlt)?;
                            ns_gzip.fetch_add(t3.elapsed().as_nanos() as u64, Ordering::Relaxed);
                            let cached = TLS_FULL_SQUARES.with(|c| {
                                let mut state = c.borrow_mut();
                                if state.1.len() < SIMPLE_TILE_CACHE_MAX {
                                    let arc: Arc<[u8]> = Arc::from(gz.as_slice());
                                    state.0 = Some((layer, wk, p.clone(), Arc::clone(&arc)));
                                    state.1.insert((layer, wk, p.clone()), Arc::clone(&arc));
                                    Some(arc)
                                } else {
                                    None
                                }
                            });
                            return match cached {
                                Some(arc) => Ok(((tid, key, TileBytes::Shared(arc)), count)),
                                None => Ok(((tid, key, TileBytes::Owned(gz)), count)),
                            };
                        }
                    }
                    if let Some(skey) = simple_tile_key(&fs, &tile_props) {
                        if let Some(hit) = TLS_SIMPLE_TILES.with(|c| c.borrow().get(&skey).cloned()) {
                            tile_cache_hits.fetch_add(1, Ordering::Relaxed);
                            return Ok(((tid, key, TileBytes::Shared(hit)), count));
                        }
                        let t2 = Instant::now();
                        let mlt = tiler::encode_layers(&fs, &tile_props, mlt_profile, schema.layers())?;
                        ns_encode.fetch_add(t2.elapsed().as_nanos() as u64, Ordering::Relaxed);
                        let t3 = Instant::now();
                        let gz = bundle::gzip(&mlt)?;
                        ns_gzip.fetch_add(t3.elapsed().as_nanos() as u64, Ordering::Relaxed);
                        let cached = TLS_SIMPLE_TILES.with(|c| {
                            let mut map = c.borrow_mut();
                            if map.len() < SIMPLE_TILE_CACHE_MAX {
                                let arc: Arc<[u8]> = Arc::from(gz.as_slice());
                                map.insert(skey, Arc::clone(&arc));
                                Some(arc)
                            } else {
                                None
                            }
                        });
                        return match cached {
                            Some(arc) => Ok(((tid, key, TileBytes::Shared(arc)), count)),
                            None => Ok(((tid, key, TileBytes::Owned(gz)), count)),
                        };
                    }
                    let t2 = Instant::now();
                    let mlt = tiler::encode_layers(&fs, &tile_props, mlt_profile, schema.layers())?;
                    ns_encode.fetch_add(t2.elapsed().as_nanos() as u64, Ordering::Relaxed);
                    let t3 = Instant::now();
                    let gz = bundle::gzip(&mlt)?;
                    ns_gzip.fetch_add(t3.elapsed().as_nanos() as u64, Ordering::Relaxed);
                    Ok(((tid, key, TileBytes::Owned(gz)), count))
                };
                let make_tile = |tile: (tiler::TileKey, Vec<tiler::TileFeature>)| -> Result<(MadeTile, usize)> {
                    let like = same.get(&tile.0).map_or(&[][..], Vec::as_slice);
                    let ((id, key, data), count) = encode_tile(tile)?;
                    let row = |z: u8, iy: u32| if mercator { (1u32 << z) - 1 - iy } else { iy };
                    let same = like.iter().map(|&(z, _, ix, iy)| bundle::FaceWriters::tile_id(z, ix, row(z, iy))).collect::<Result<Vec<_>>>()?;
                    tile_cache_hits.fetch_add(same.len() as u64, Ordering::Relaxed);
                    let count = count * (1 + same.len());
                    Ok((MadeTile { id, key, data, same }, count))
                };
                let enc =
                    if par_tiles { tiles.into_par_iter().map(make_tile).collect::<Result<Vec<_>>>()? } else { tiles.into_iter().map(make_tile).collect::<Result<Vec<_>>>()? };
                let n: usize = enc.iter().map(|(_, c)| *c).sum();
                let enc: Vec<_> = enc.into_iter().map(|(t, _)| t).collect();
                let ts0 = Instant::now();
                tx.send((enc, n)).map_err(|_| anyhow::anyhow!("the tile writer stopped"))?;
                ns_send.fetch_add(ts0.elapsed().as_nanos() as u64, Ordering::Relaxed);
                Ok(())
            };
        // The features of Overture Maps have long properties, each its own: those of a dense bucket
        // would take many gigabytes at a time. Split into exact RUN-sized batches (preserving exact
        // per-run property ID ordering) and schedule all runs in parallel (heaviest first) so all
        // cores stay busy with no batch barrier while each worker only holds one run's decoded props.
        const RUN: usize = 50_000;
        // A bucket's tiles within the bounds, those alike once. Overture's runs are counted in
        // pieces: a bucket that will be split comes whole, for the same runs.
        let read = |b: &cosmotiler::spill::Bucket| -> Result<cosmotiler::spill::Folded> {
            let within = clip_bounds.filter(|_| mercator).map(|cb| WebMercator::tile_range(b.key.0, cb));
            let keep = |(_, _, ix, iy): tiler::TileKey| within.is_none_or(|(ix0, ix1, iy0, iy1)| (ix0..=ix1).contains(&ix) && (iy0..=iy1).contains(&iy));
            b.read_folded(keep, if is_overture { RUN } else { usize::MAX })
        };
        let process_raw = |tx: &std::sync::mpsc::SyncSender<_>, folded: cosmotiler::spill::Folded| -> Result<()> {
            let (mut raw, same) = (folded.pieces, folded.same);
            if raw.is_empty() {
                return Ok(());
            }
            if !is_overture || raw.len() <= RUN {
                return process_run(tx, raw, &same, false, true);
            }
            raw.par_sort_by_key(|(key, _)| *key);
            let mut runs: Vec<Vec<tiler::Piece>> = Vec::with_capacity(raw.len() / RUN + 1);
            let mut run: Vec<tiler::Piece> = Vec::with_capacity(RUN);
            for piece in raw {
                if run.len() >= RUN && run.last().is_some_and(|l| l.0 != piece.0) {
                    runs.push(std::mem::replace(&mut run, Vec::with_capacity(RUN)));
                }
                run.push(piece);
            }
            if !run.is_empty() {
                runs.push(run);
            }
            if runs.len() == 1 {
                return process_run(tx, runs.pop().unwrap(), &same, true, true);
            }
            runs.sort_unstable_by_key(|r| std::cmp::Reverse(r.len()));
            runs.into_par_iter().with_max_len(1).try_for_each_with(tx.clone(), |tx, r| process_run(tx, r, &same, true, false))
        };
        let ns_bread_ref = &ns_bread;
        let made = (|| -> Result<()> {
            if !big.is_empty() {
                std::thread::scope(|bsc| -> Result<()> {
                    let (btx, brx) = std::sync::mpsc::sync_channel::<Result<cosmotiler::spill::Folded>>(1);
                    let read = &read;
                    let reader = bsc.spawn(move || {
                        for b in big {
                            let t0 = Instant::now();
                            let r = read(b);
                            ns_bread_ref.fetch_add(t0.elapsed().as_nanos() as u64, Ordering::Relaxed);
                            if btx.send(r).is_err() {
                                break;
                            }
                        }
                    });
                    // Two at a time: the last tiles of one leave threads for the next. (The reader is
                    // let go when both have stopped, at an error too.)
                    let brx = std::sync::Arc::new(std::sync::Mutex::new(brx));
                    let work = || {
                        let (brx, tx, process_raw) = (brx.clone(), tx.clone(), &process_raw);
                        move || -> Result<()> {
                            loop {
                                let next = brx.lock().unwrap().recv();
                                let Ok(raw) = next else { return Ok(()) };
                                process_raw(&tx, raw?)?;
                            }
                        }
                    };
                    let (one, two) = (work(), work());
                    drop(brx);
                    let two = bsc.spawn(two);
                    let one = one();
                    let two = two.join().unwrap_or_else(|e| std::panic::resume_unwind(e));
                    let _ = reader.join();
                    one.and(two)
                })?;
            }
            small.par_iter().with_max_len(1).try_for_each_with(tx, |tx, b| {
                let t0 = Instant::now();
                let raw = read(b)?;
                ns_bread_ref.fetch_add(t0.elapsed().as_nanos() as u64, Ordering::Relaxed);
                process_raw(tx, raw)
            })
        })();
        let written = writer.join().unwrap_or_else(|e| std::panic::resume_unwind(e));
        // The writer's own error explains a send that failed.
        let written = written?;
        made?;
        Ok(written)
    })?;
    let d_par_stage = t_par.elapsed();
    let scratch_dedup_hits = writers.scratch_dedup_hits();
    let n_buckets = list.len();
    let t_bf = Instant::now();
    // Free props and spill buckets before `writers.finish()` so sorting and archiving tiles
    // have maximum headroom on large extracts (US/Planet).
    drop(list);
    drop(buckets);
    drop(props);
    let d_buckets_free = t_bf.elapsed();
    eprintln!("tiles encoded {}", cosmotiler::mem());
    let t_wf = Instant::now();
    let source = format!("{} (cosmotiler {})", input.file_name().unwrap().to_string_lossy(), env!("CARGO_PKG_VERSION"));
    let (summary, output_bytes) = if equat {
        (Vec::new(), writers.finish_equat(&out, &source)?)
    } else {
        let summary = writers.finish()?;
        let bytes = summary.iter().map(|face| face.bytes).sum();
        (summary, bytes)
    };
    let d_writers_finish = t_wf.elapsed();
    eprintln!("group, encode, write: {} buckets, {} tiles, {} features, {} bytes in {:.2?}", n_buckets, tiles, features, output_bytes, t.elapsed());
    let t_wi = Instant::now();
    if !mercator && !equat {
        bundle::write_index_with_spec(
            &out,
            &summary,
            &bundle::BundleSpec::vector_mlt_layers(min, max, attribution.clone(), schema.layers()).with_order_step(order_step).with_projection(proj).with_equaltiles(eq_spec),
            &source,
        )?;
    }
    let d_write_index = t_wi.elapsed();
    let d_total = t_total.elapsed();
    if profile {
        let pct = |d: Duration| 100.0 * d.as_secs_f64() / d_total.as_secs_f64().max(1e-9);
        eprintln!("=== PROFILE (wall total: {:.3}s) ===", d_total.as_secs_f64());
        if let Some(ot) = &osm_timings {
            for (name, d) in [
                ("osm.pass1_relations", ot.pass1_relations),
                ("  pass1.seek", ot.pass1_seek),
                ("  pass1.decode", ot.pass1_decode),
                ("osm.pass2_read_decode", ot.pass2_read_decode),
                ("osm.pass2_nodes_extract", ot.pass2_nodes_extract),
                ("osm.pass2_nodes_write", ot.pass2_nodes_write),
                ("osm.pass2_ways_cut", ot.pass2_ways_cut),
                ("osm.pass2_ways_spill", ot.pass2_ways_spill),
                ("osm.late_assemble", ot.late_assemble),
                ("osm.late_cut", ot.late_cut),
                ("osm.late_spill", ot.late_spill),
                ("osm.pass2_setup", ot.pass2_setup),
                ("osm.pass2_free", ot.pass2_free),
                ("osm.pass2_finish", ot.pass2_finish),
                ("osm.late_free", ot.late_free),
                ("osm.props_table", ot.props_table),
            ] {
                eprintln!("  {name:<26} {:7.3}s ({:5.1}%)", d.as_secs_f64(), pct(d));
            }
        }
        let osm_sum = osm_timings.as_ref().map_or(Duration::ZERO, |ot| {
            ot.pass1_relations
                + ot.pass2_read_decode
                + ot.pass2_nodes_extract
                + ot.pass2_nodes_write
                + ot.pass2_ways_cut
                + ot.pass2_ways_spill
                + ot.late_assemble
                + ot.late_cut
                + ot.late_spill
                + ot.pass2_setup
                + ot.pass2_free
                + ot.pass2_finish
                + ot.late_free
                + ot.props_table
        });
        if osm_timings.is_some() {
            let d = d_read.saturating_sub(osm_sum);
            eprintln!("  {:<26} {:7.3}s ({:5.1}%)", "osm.(unaccounted)", d.as_secs_f64(), pct(d));
        }
        let named = d_spill_create + d_read + d_spill_finish + d_writers_create + d_par_stage + d_writers_finish + d_buckets_free + d_write_index;
        for (name, d) in [
            ("read (whole)", d_read),
            ("spill.create", d_spill_create),
            ("spill.finish", d_spill_finish),
            ("writers.create", d_writers_create),
            ("tiles (wall)", d_par_stage),
            ("writers.add (overlapped)", d_writers_add),
            ("writers.finish", d_writers_finish),
            ("buckets.free", d_buckets_free),
            ("write_index", d_write_index),
        ] {
            eprintln!("  {name:<26} {:7.3}s ({:5.1}%)", d.as_secs_f64(), pct(d));
        }
        {
            let d = d_total.saturating_sub(named);
            eprintln!("  {:<26} {:7.3}s ({:5.1}%)", "(unaccounted)", d.as_secs_f64(), pct(d));
        }
        if let Some(ot) = &osm_timings {
            let wt_tot = (ot.pass2_ways_lookup_thread + ot.pass2_ways_classify_thread + ot.pass2_ways_cut_geom_thread).as_secs_f64().max(1e-9);
            eprintln!("  --- pass2_ways_cut: thread time ---");
            for (name, d) in [("way.node_lookup", ot.pass2_ways_lookup_thread), ("way.classify", ot.pass2_ways_classify_thread), ("way.cut_geom", ot.pass2_ways_cut_geom_thread)] {
                eprintln!("    {name:<24} {:7.3}s ({:5.1}% of ways)", d.as_secs_f64(), 100.0 * d.as_secs_f64() / wt_tot);
            }
        }
        let cpu_sum = |ns: &AtomicU64| Duration::from_nanos(ns.load(Ordering::Relaxed));
        let (cb, cg, cp, ce, cz, cs) = (cpu_sum(&ns_bread), cpu_sum(&ns_group), cpu_sum(&ns_tile_post), cpu_sum(&ns_encode), cpu_sum(&ns_gzip), cpu_sum(&ns_send));
        let ctot = (cb + cg + cp + ce + cz + cs).as_secs_f64().max(1e-9);
        eprintln!("  --- tiles: thread time ---");
        for (name, d) in [("bucket.read", cb), ("tiler.group", cg), ("schema.tile+xyz", cp), ("tiler.encode (MLT)", ce), ("archive.gzip", cz), ("writer.send_wait", cs)] {
            eprintln!("    {name:<24} {:7.3}s ({:5.1}% of tiles)", d.as_secs_f64(), 100.0 * d.as_secs_f64() / ctot);
        }
        let pre_hits = tile_cache_hits.load(Ordering::Relaxed);
        let pct_t = |n: u64| 100.0 * n as f64 / (tiles.max(1) as f64);
        eprintln!(
            "  --- tiles: dedup ---\n    pre-MLT cache hits:      {:>10} ({:5.1}% of tiles)\n    scratch dedup hits:      {:>10} ({:5.1}% of tiles)",
            pre_hits,
            pct_t(pre_hits),
            scratch_dedup_hits,
            pct_t(scratch_dedup_hits)
        );
    }
    eprintln!("done {}", cosmotiler::mem());
    Ok(())
}

fn parse_center(s: &str) -> Result<(f64, f64, Option<u8>)> {
    let parts: Vec<&str> = s.split(',').collect();
    if parts.len() != 2 && parts.len() != 3 {
        bail!("invalid --center {s:?} (expected lon,lat or lon,lat,zoom)");
    }
    let lon: f64 = parts[0].trim().parse().with_context(|| format!("invalid longitude in --center {s:?}"))?;
    let lat: f64 = parts[1].trim().parse().with_context(|| format!("invalid latitude in --center {s:?}"))?;
    if !lon.is_finite() || !(-180.0..=180.0).contains(&lon) {
        bail!("longitude {lon} in --center {s:?} is out of range [-180, 180]");
    }
    if !lat.is_finite() || !(-90.0..=90.0).contains(&lat) {
        bail!("latitude {lat} in --center {s:?} is out of range [-90, 90]");
    }
    let zoom = if parts.len() == 3 {
        let z: u8 = parts[2].trim().parse().with_context(|| format!("invalid zoom in --center {s:?}"))?;
        if z > 30 {
            bail!("zoom {z} in --center {s:?} is out of range [0, 30]");
        }
        Some(z)
    } else {
        None
    };
    Ok((lon, lat, zoom))
}

fn parse_resampling(s: &str) -> Result<Resampling> {
    match s {
        "bilinear" => Ok(Resampling::Bilinear),
        "nearest" => Ok(Resampling::Nearest),
        other => bail!("unknown --resampling {other:?} (expected bilinear or nearest)"),
    }
}

fn parse_projection(s: &str) -> Result<bool> {
    match s {
        "healpix" | "equaltiles" => Ok(false),
        "mercator" | "webmercator" | "xyz" => Ok(true),
        other => bail!("unknown --projection {other:?} (expected mercator or healpix)"),
    }
}

/// What rasters map: a built-in body, if it is one, and whether their latitudes are planetocentric.
#[derive(Clone, Copy)]
struct Mapped {
    body: Option<&'static dyn ReferenceBody>,
    centric: bool,
}

/// What the inputs map: the ellipsoid each GeoTIFF names, or else `fallback` (`--body`).
fn mapped(fallback: &'static dyn ReferenceBody, inputs: &[PathBuf]) -> Result<Mapped> {
    let of = |p: &PathBuf| match cosmotiler::raster::geotiff::geotiff_ellipsoid(p) {
        None => Mapped { body: Some(fallback), centric: false },
        Some(e) => {
            let body = body::by_semi_major_axis(e.semi_major);
            // Maps of a flattened planet on a sphere are in planetocentric latitude (as USGS makes
            // them); those of the Earth are in geodetic latitude whatever their sphere.
            let centric = e.flattening() == 0.0 && body.is_some_and(|b| b.name() != "wgs84" && b.flattening() > 0.0);
            Mapped { body, centric }
        }
    };
    let first = of(&inputs[0]);
    let same = |m: &Mapped| {
        m.centric == first.centric
            && match (m.body, first.body) {
                (Some(a), Some(b)) => same_body(a, b),
                (None, None) => true,
                _ => false,
            }
    };
    if let Some(p) = inputs.iter().find(|p| !same(&of(p))) {
        bail!("{} and {} map different bodies, or one in planetocentric latitude: they are not one bundle", inputs[0].display(), p.display());
    }
    Ok(first)
}

/// Whether two ellipsoids are of the same body (WGS84 and GRS80 are).
fn same_body(a: &dyn ReferenceBody, b: &dyn ReferenceBody) -> bool {
    (a.semi_major_axis() - b.semi_major_axis()).abs() < 10_000.0
}

/// The tile projection: Web Mercator, or EqualTiles (HEALPix), which are cut by authalic latitude on
/// `--ellipsoid` (unless given, that of the body mapped; WGS84 for vector data, of which `mapped` is
/// none). With `--latitude geodetic`, and for bodies this revision of the SPEC has no name for, they
/// are cut by the latitude as given, which readers of the SPEC may refuse.
fn tile_projection(mercator: bool, latitude: Option<&str>, ellipsoid: Option<&str>, spec: &Spec, mapped: Option<Mapped>) -> Result<&'static dyn TileProjection> {
    if mercator {
        if let Some(l) = latitude.filter(|l| *l != "geodetic") {
            bail!("--latitude {l} is for EqualTiles (--projection healpix), not Web Mercator");
        }
        if ellipsoid.is_some() {
            bail!("--ellipsoid is for EqualTiles (--projection healpix), not Web Mercator");
        }
        return Ok(&WebMercator);
    }
    let Mapped { body, centric } = mapped.unwrap_or(Mapped { body: Some(body::default_body()), centric: false });
    // The Earth's tiles are cut on WGS84 unless --ellipsoid says otherwise, whatever --body does.
    let body = body.map(|b| if same_body(b, body::default_body()) { body::default_body() } else { b });
    let chosen = match ellipsoid {
        Some(name) => {
            let b = parse_body(name)?;
            if mapped.is_some() && !body.is_some_and(|m| same_body(m, b)) {
                bail!("--ellipsoid {name} is of another body than the map ({})", body.map_or("an unknown one", |b| b.name()));
            }
            Some(b)
        }
        None => body,
    };
    let named = chosen.filter(|b| spec.ellipsoid(b.name()).is_some());
    match latitude.unwrap_or(if named.is_some() || ellipsoid.is_some() { "authalic" } else { "geodetic" }) {
        "geodetic" => {
            if ellipsoid.is_some() {
                bail!("--ellipsoid goes with authalic latitude, not --latitude geodetic");
            }
            if !spec.allows_geodetic {
                eprintln!("note: tiles cut by geodetic latitude are not EqualTiles by its SPEC of {}, and its readers refuse them", spec.revision);
            }
            Ok(&Healpix)
        }
        "authalic" => {
            let Some(b) = named else {
                let names = spec.ellipsoids.iter().map(|e| e.0).collect::<Vec<_>>().join(", ");
                bail!("the EqualTiles SPEC of {} has no name for the ellipsoid of {} (it has: {names})", spec.revision, chosen.map_or("the body mapped", |b| b.name()));
            };
            Ok(Box::leak(Box::new(if centric { HealpixAuthalic::planetocentric(b) } else { HealpixAuthalic::new(b) })))
        }
        other => bail!("unknown --latitude {other:?} (expected authalic or geodetic)"),
    }
}

/// `--equaltiles-spec`: a revision of the SPEC by its date.
fn parse_spec(s: &str) -> Result<&'static Spec> {
    equaltiles::by_name(s).with_context(|| {
        let known = equaltiles::REVISIONS.iter().map(|r| r.revision).collect::<Vec<_>>().join(", ");
        format!("unknown --equaltiles-spec {s:?} (expected latest, or one of: {known})")
    })
}

fn prepare_output(out: &std::path::Path, mercator: bool) -> Result<()> {
    if mercator {
        if out.extension().is_none_or(|e| e != "pmtiles") {
            bail!("with --projection mercator the output is one archive: give a path ending in .pmtiles");
        }
        if let Some(d) = out.parent().filter(|d| !d.as_os_str().is_empty()) {
            std::fs::create_dir_all(d)?;
        }
    } else {
        std::fs::create_dir_all(out)?;
    }
    Ok(())
}

fn parse_body(s: &str) -> Result<&'static dyn ReferenceBody> {
    body::by_name(s).with_context(|| {
        let known = body::all().iter().map(|b| b.name()).collect::<Vec<_>>().join(", ");
        format!("unknown --body {s:?} (expected one of: {known}, or earth)")
    })
}

/// Zooms and tile sizes the raster tiler can make: a tile is halved to make the zoom below.
fn check_tiling(opts: &RasterOptions) -> Result<()> {
    use imagery_options::{TILE_SIZES, ZOOMS};
    if !ZOOMS.contains(&opts.min_order) || !ZOOMS.contains(&opts.max_order) {
        bail!("--min-zoom and --max-zoom go from {} to {}", ZOOMS.start(), ZOOMS.end());
    }
    if !TILE_SIZES.contains(&opts.tile_size) || opts.tile_size % 2 != 0 {
        bail!("--tile-size {} must be an even number from {} to {}", opts.tile_size, TILE_SIZES.start(), TILE_SIZES.end());
    }
    Ok(())
}

fn run_imagery(args: &[String]) -> Result<()> {
    if args.iter().any(|a| a == "--capabilities-json") {
        println!("{:#}", imagery_options::capabilities());
        return Ok(());
    }
    let mut pos = vec![];
    let mut opts = RasterOptions::default();
    let mut format = ImageFormat::Png;
    let mut mercator = true;
    let mut latitude: Option<String> = None;
    let mut ellipsoid: Option<String> = None;
    let mut ref_body: &'static dyn ReferenceBody = body::default_body();
    let mut spill_memory: Option<usize> = None;
    let mut cache = default_cache()?;
    let mut i = 0;
    while i < args.len() {
        imagery_options::check(&args[i])?;
        match args[i].as_str() {
            "--min-order" | "--min-zoom" => {
                opts.min_order = args.get(i + 1).context("--min-zoom N")?.parse()?;
                i += 1;
            }
            "--max-order" | "--max-zoom" => {
                opts.max_order = args.get(i + 1).context("--max-zoom N")?.parse()?;
                i += 1;
            }
            "--tile-size" => {
                opts.tile_size = args.get(i + 1).context("--tile-size N")?.parse()?;
                i += 1;
            }
            "--format" => {
                format = match args.get(i + 1).context("--format png|webp|jpg")?.as_str() {
                    "png" => ImageFormat::Png,
                    "webp" => ImageFormat::Webp,
                    "jpg" | "jpeg" => ImageFormat::Jpeg,
                    other => bail!("unknown --format {other:?} (expected png, webp, or jpg)"),
                };
                i += 1;
            }
            "--quality" => {
                let q: u8 = args.get(i + 1).context("--quality 1..100")?.parse()?;
                if !(1..=100).contains(&q) {
                    bail!("--quality {q} is out of range [1, 100]");
                }
                opts.quality = q;
                i += 1;
            }
            "--webp-method" => {
                let m: u8 = args.get(i + 1).context("--webp-method 0..6")?.parse()?;
                if m > 6 {
                    bail!("--webp-method {m} is out of range [0, 6]");
                }
                opts.webp_method = m;
                i += 1;
            }
            "--lossless" => {
                opts.lossless = true;
            }
            "--projection" => {
                mercator = parse_projection(args.get(i + 1).context("--projection mercator|healpix")?)?;
                i += 1;
            }
            "--latitude" => {
                latitude = Some(args.get(i + 1).context("--latitude authalic|geodetic")?.clone());
                i += 1;
            }
            "--ellipsoid" => {
                ellipsoid = Some(args.get(i + 1).context("--ellipsoid wgs84|grs80")?.clone());
                i += 1;
            }
            "--equaltiles-spec" => {
                opts.equaltiles = parse_spec(args.get(i + 1).context("--equaltiles-spec latest|YYYY-MM-DD")?)?;
                i += 1;
            }
            "--body" => {
                ref_body = parse_body(args.get(i + 1).context("--body wgs84|earth|moon|mercury|venus|mars")?)?;
                i += 1;
            }
            "--resampling" => {
                opts.resampling = parse_resampling(args.get(i + 1).context("--resampling")?)?;
                i += 1;
            }
            "--attribution" => {
                opts.attribution = args.get(i + 1).context("--attribution TEXT")?.clone();
                i += 1;
            }
            "--center" => {
                opts.center = Some(parse_center(args.get(i + 1).context("--center lon,lat[,zoom]")?)?);
                i += 1;
            }
            "--spill-memory" => {
                spill_memory = Some(cosmotiler::vector::spill::parse_size(args.get(i + 1).context("--spill-memory SIZE (e.g. 512M)")?)?);
                i += 1;
            }
            "--cache" => {
                cache = PathBuf::from(args.get(i + 1).context("--cache DIR")?);
                i += 1;
            }
            a if a.starts_with("--") => bail!("unknown option {a}"),
            a => pos.push(a.to_string()),
        }
        i += 1;
    }
    if pos.len() < 2 {
        bail!("usage: {}", imagery_options::USAGE)
    }
    check_tiling(&opts)?;
    if opts.min_order > opts.max_order {
        bail!("--min-zoom {} is above --max-zoom {}", opts.min_order, opts.max_order);
    }
    if !mercator && opts.center.is_some() {
        bail!("--center is for Web Mercator (--projection mercator), not EqualTiles");
    }
    let out = PathBuf::from(pos.pop().unwrap());
    let inputs: Vec<PathBuf> = pos.into_iter().map(PathBuf::from).collect();
    prepare_output(&out, mercator)?;
    let first_name = inputs[0].file_name().unwrap().to_string_lossy();
    opts.source = if inputs.len() == 1 {
        format!("{first_name} (cosmotiler {})", env!("CARGO_PKG_VERSION"))
    } else {
        format!("{first_name} + {} files (cosmotiler {})", inputs.len() - 1, env!("CARGO_PKG_VERSION"))
    };
    let t = Instant::now();
    // Auto-switch to bounded-memory on-demand GeoTIFF chunk decoding when uncompressed RGBA exceeds
    // the memory budget (default 2 GiB) or when `--spill-memory` is explicitly provided.
    const DEFAULT_IMAGERY_RAM_BUDGET: usize = 2 << 30;
    let budget = spill_memory.unwrap_or(DEFAULT_IMAGERY_RAM_BUDGET);
    let est_rgba_bytes: u64 = inputs.iter().filter_map(|p| geotiff_dimensions(p)).map(|(w, h)| (w as u64).saturating_mul(h as u64).saturating_mul(4)).sum();
    let use_streaming = spill_memory.is_some() || est_rgba_bytes > budget as u64;
    let ov_target = Some(OverviewTarget::for_zoom(opts.max_order, opts.tile_size));
    let map = if mercator || latitude.as_deref() == Some("geodetic") { None } else { Some(mapped(ref_body, &inputs)?) };
    let proj: &dyn TileProjection = tile_projection(mercator, latitude.as_deref(), ellipsoid.as_deref(), opts.equaltiles, map)?;
    let st = if use_streaming {
        let shared_cache = cosmotiler::raster::geotiff::SharedChunkCache::new(budget);
        let sources: Vec<Box<dyn ImagerySource>> = inputs
            .par_iter()
            .enumerate()
            .map(|(idx, p)| -> Result<Box<dyn ImagerySource>> {
                if geotiff_dimensions(p).is_some() {
                    Ok(Box::new(TiledGeoTiff::open_for_zoom_shared_on(p, ref_body, &shared_cache, idx as u32, ov_target)?))
                } else {
                    Ok(Box::new(read_imagery_file_on(p, ref_body)?))
                }
            })
            .collect::<Result<_>>()?;
        eprintln!(
            "opened {} imagery file(s) in bounded-memory mode ({:.1} Mpx, {} MiB cache) in {:.2?} {}",
            sources.len(),
            est_rgba_bytes as f64 / 4e6,
            budget >> 20,
            t.elapsed(),
            cosmotiler::mem()
        );
        let t2 = Instant::now();
        let st = if sources.len() == 1 {
            build_imagery_with(proj, mercator, sources[0].as_ref(), format, &opts, &out, &cache)?
        } else {
            let mosaic = BoxedImageryMosaic::new(sources)?;
            build_imagery_with(proj, mercator, &mosaic, format, &opts, &out, &cache)?
        };
        eprintln!(
            "imagery ({}, {}): {} faces, {} tiles, {} bytes in {:.2?} {}",
            format.as_str(),
            if mercator { "mercator" } else { "healpix" },
            st.faces.len(),
            st.tiles,
            st.bytes,
            t2.elapsed(),
            cosmotiler::mem()
        );
        st
    } else {
        let grids = inputs.par_iter().map(|p| read_imagery_file_for_zoom_on(p, ref_body, ov_target)).collect::<Result<Vec<_>>>()?;
        let total_px: u64 = grids.iter().map(|g| g.width as u64 * g.height as u64).sum();
        eprintln!("read {} imagery file(s) ({:.1} Mpx) in {:.2?} {}", grids.len(), total_px as f64 / 1e6, t.elapsed(), cosmotiler::mem());
        let t2 = Instant::now();
        let st = if grids.len() == 1 {
            let src: &dyn ImagerySource = &grids[0];
            build_imagery_with(proj, mercator, src, format, &opts, &out, &cache)?
        } else {
            let mosaic = ImageryMosaic::new(grids)?;
            build_imagery_with(proj, mercator, &mosaic, format, &opts, &out, &cache)?
        };
        eprintln!(
            "imagery ({}, {}): {} faces, {} tiles, {} bytes in {:.2?} {}",
            format.as_str(),
            if mercator { "mercator" } else { "healpix" },
            st.faces.len(),
            st.tiles,
            st.bytes,
            t2.elapsed(),
            cosmotiler::mem()
        );
        st
    };
    let _ = st;
    Ok(())
}

fn run_dem(args: &[String]) -> Result<()> {
    let mut pos = vec![];
    // Mapterhorn Terrain-RGB defaults: Terrarium encoding, 512px, lossless WebP.
    let mut opts = RasterOptions { tile_size: 512, ..RasterOptions::default() };
    let mut encoding: Option<String> = None;
    let mut format = Some(DemFormat::Webp); // None for hpxd.
    let mut hpxd = hpxd::Options::default();
    let mut hpxd_only: Option<&str> = None;
    let mut mercator = true;
    let mut latitude: Option<String> = None;
    let mut ellipsoid: Option<String> = None;
    let mut ref_body: &'static dyn ReferenceBody = body::default_body();
    let mut cache = default_cache()?;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--min-order" | "--min-zoom" => {
                opts.min_order = args.get(i + 1).context("--min-zoom N")?.parse()?;
                i += 1;
            }
            "--max-order" | "--max-zoom" => {
                opts.max_order = args.get(i + 1).context("--max-zoom N")?.parse()?;
                i += 1;
            }
            "--tile-size" => {
                opts.tile_size = args.get(i + 1).context("--tile-size N")?.parse()?;
                i += 1;
            }
            "--encoding" => {
                encoding = Some(args.get(i + 1).context("--encoding terrarium|mapbox|hpxd-v4|hpxd-v3")?.clone());
                i += 1;
            }
            "--format" => {
                format = match args.get(i + 1).context("--format webp|png|hpxd")?.as_str() {
                    "webp" => Some(DemFormat::Webp),
                    "png" => Some(DemFormat::Png),
                    "hpxd" => None,
                    other => bail!("unknown --format {other:?} (expected webp, png or hpxd)"),
                };
                i += 1;
            }
            "--height-step" => {
                let m: f64 = args.get(i + 1).context("--height-step METRES")?.parse()?;
                if !(m > 0.0 && m.log2().fract() == 0.0 && (-4.0..=6.0).contains(&m.log2())) {
                    bail!("--height-step {m} is not a power of 2 from 0.0625 to 64 (metres)");
                }
                hpxd.exponent = m.log2() as i8;
                hpxd_only = Some("--height-step");
                i += 1;
            }
            "--tolerance" => {
                hpxd.tolerance = args.get(i + 1).context("--tolerance STEPS (0 to 255)")?.parse()?;
                hpxd_only = Some("--tolerance");
                i += 1;
            }
            "--order-step" => {
                hpxd.gap = args.get(i + 1).context("--order-step 1..4")?.parse()?;
                hpxd_only = Some("--order-step");
                i += 1;
            }
            "--projection" => {
                mercator = parse_projection(args.get(i + 1).context("--projection mercator|healpix")?)?;
                i += 1;
            }
            "--latitude" => {
                latitude = Some(args.get(i + 1).context("--latitude authalic|geodetic")?.clone());
                i += 1;
            }
            "--ellipsoid" => {
                ellipsoid = Some(args.get(i + 1).context("--ellipsoid wgs84|grs80")?.clone());
                i += 1;
            }
            "--equaltiles-spec" => {
                opts.equaltiles = parse_spec(args.get(i + 1).context("--equaltiles-spec latest|YYYY-MM-DD")?)?;
                i += 1;
            }
            "--body" => {
                ref_body = parse_body(args.get(i + 1).context("--body wgs84|earth|moon|mercury|venus|mars")?)?;
                i += 1;
            }
            "--resampling" => {
                opts.resampling = parse_resampling(args.get(i + 1).context("--resampling")?)?;
                i += 1;
            }
            "--attribution" => {
                opts.attribution = args.get(i + 1).context("--attribution TEXT")?.clone();
                i += 1;
            }
            "--center" => {
                opts.center = Some(parse_center(args.get(i + 1).context("--center lon,lat[,zoom]")?)?);
                i += 1;
            }
            "--cache" => {
                cache = PathBuf::from(args.get(i + 1).context("--cache DIR")?);
                i += 1;
            }
            a if a.starts_with("--") => bail!("unknown option {a}"),
            a => pos.push(a.to_string()),
        }
        i += 1;
    }
    if pos.len() < 2 {
        bail!(
            "usage: cosmotiler dem <in1.tif> [in2.tif ...] <out.pmtiles|out_dir> [--projection mercator|healpix] [--latitude authalic|geodetic] [--ellipsoid wgs84|grs80] [--equaltiles-spec latest] [--body wgs84|grs80|earth|moon|mercury|venus|mars] [--min-zoom 0] [--max-zoom 4] [--format webp|png|hpxd] [--encoding terrarium|mapbox|hpxd-v4|hpxd-v3] [--height-step 1] [--tolerance 0] [--order-step 1] [--tile-size 512] [--resampling bilinear|nearest] [--center lon,lat[,zoom]] [--attribution TEXT] [--cache DIR]"
        )
    }
    check_tiling(&opts)?;
    if opts.min_order > opts.max_order {
        bail!("--min-zoom {} is above --max-zoom {}", opts.min_order, opts.max_order);
    }
    if !mercator && opts.center.is_some() {
        bail!("--center is for Web Mercator (--projection mercator), not EqualTiles");
    }
    let encoding = match (format, encoding.as_deref()) {
        (Some(_), None | Some("terrarium" | "mapterhorn")) => DemEncoding::Terrarium,
        (Some(_), Some("mapbox")) => DemEncoding::Mapbox,
        (None, None) => DemEncoding::Terrarium, // Not used.
        (None, Some(name)) if hpxd::Version::ALL.iter().any(|v| v.as_str() == name) => {
            hpxd.version = *hpxd::Version::ALL.iter().find(|v| v.as_str() == name).unwrap();
            DemEncoding::Terrarium
        }
        (Some(_), Some(other)) => bail!("--encoding {other:?} is not one of images (terrarium or mapbox; hpxd-v4 and hpxd-v3 go with --format hpxd)"),
        (None, Some(other)) => bail!("--encoding {other:?} does not go with --format hpxd (expected hpxd-v4 or hpxd-v3)"),
    };
    if format.is_none() {
        if mercator {
            bail!("--format hpxd is for EqualTiles (--projection healpix), not Web Mercator");
        }
        hpxd.check(opts.tile_size)?;
        if (opts.max_order - opts.min_order) % hpxd.gap != 0 {
            bail!("--order-step {} does not lead from order {} to order {}", hpxd.gap, opts.min_order, opts.max_order);
        }
    } else if let Some(option) = hpxd_only {
        bail!("{option} is for --format hpxd");
    }
    let out = PathBuf::from(pos.pop().unwrap());
    let inputs: Vec<PathBuf> = pos.into_iter().map(PathBuf::from).collect();
    prepare_output(&out, mercator)?;
    let first_name = inputs[0].file_name().unwrap().to_string_lossy();
    opts.source = if inputs.len() == 1 {
        format!("{first_name} (cosmotiler {})", env!("CARGO_PKG_VERSION"))
    } else {
        format!("{first_name} + {} files (cosmotiler {})", inputs.len() - 1, env!("CARGO_PKG_VERSION"))
    };
    let t = Instant::now();
    let grids = inputs.par_iter().map(|p| read_dem_geotiff_on(p, ref_body)).collect::<Result<Vec<_>>>()?;
    let total_px: u64 = grids.iter().map(|g| g.width as u64 * g.height as u64).sum();
    eprintln!("read {} DEM file(s) ({:.1} Mpx) in {:.2?} {}", grids.len(), total_px as f64 / 1e6, t.elapsed(), cosmotiler::mem());
    let map = if mercator || latitude.as_deref() == Some("geodetic") { None } else { Some(mapped(ref_body, &inputs)?) };
    let proj: &dyn TileProjection = tile_projection(mercator, latitude.as_deref(), ellipsoid.as_deref(), opts.equaltiles, map)?;
    let t2 = Instant::now();
    let build = |src: &dyn DemSource| match format {
        Some(format) => build_dem_with(proj, mercator, src, encoding, format, &opts, &out, &cache),
        None => build_hpxd(proj, src, &hpxd, &opts, &out, &cache),
    };
    let st = if grids.len() == 1 {
        let src: &dyn DemSource = &grids[0];
        build(src)?
    } else {
        let mosaic = DemMosaic::new(grids)?;
        build(&mosaic)?
    };
    eprintln!(
        "dem ({}/{}, {}px, {}): {} faces, {} tiles, {} bytes in {:.2?} {}",
        if format.is_none() { hpxd.version.as_str() } else { encoding.as_str() },
        format.map_or("hpxd", DemFormat::as_str),
        opts.tile_size,
        if mercator { "mercator" } else { "healpix" },
        st.faces.len(),
        st.tiles,
        st.bytes,
        t2.elapsed(),
        cosmotiler::mem()
    );
    Ok(())
}
