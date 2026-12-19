# Cosmotiler

**Cosmotiler** is a planet-scale, performance-first map tile builder written in Rust with **[MapLibre Tile (MLT)](https://github.com/maplibre/maplibre-tile-spec)** as a first-class primitive. It supports arbitrary tile projections behind a unified `TileProjection` trait as well as both vector and raster pipelines:

- **Vector (MLT)**: OpenStreetMap `.osm.pbf` and GeoJSON / GeoJSONSeq (`.geojson`, `.geojsonl`, `.ndjson`, `.json`) → MLT + gzip PMTiles (Web Mercator XYZ archives or multi-face HEALPix bundles)
- **Imagery**: WGS84 GeoTIFF (`.tif`) → PNG / WebP / JPEG PMTiles
- **DEM**: WGS84 single-band GeoTIFF (`.tif`) → Terrarium or Mapbox Terrain-RGB PNG PMTiles

```sh
cargo build --release

# Vector (default: Web Mercator XYZ, one PMTiles archive, MLT + gzip; `vector` subcommand is optional)
./target/release/cosmotiler vector monaco.osm.pbf out/monaco.pmtiles [--schema shortbread|equaltiles] [--min-zoom 4] [--max-zoom 14] [--cache DIR] [--profile]
./target/release/cosmotiler vector monaco.osm.pbf out/monaco.pmtiles --schema openmaptiles --natural-earth DIR --min-zoom 0

# Vector (HEALPix multi-face bundle)
./target/release/cosmotiler vector monaco.osm.pbf out/monaco --projection healpix [--min-zoom 4] [--max-zoom 14] [--cache DIR] [--profile]
./target/release/cosmotiler vector landcover.geojsonl out/landcover --projection healpix --min-zoom 0 --max-zoom 5 --layer landuse [--kind forest] [--attribution "..."]
```

Vector tiles go up to zoom (Norder) 14 by default, as Planetiler's, and up to 16 when asked
(`--max-zoom 16`). `--min-order` and `--max-order` are the same options under their old names.

OpenStreetMap and GeoJSON are written in the [Shortbread](https://shortbread-tiles.org/) schema
(CC0, 26 layers) unless `--schema` names another (`openmaptiles`: 16 layers; `equaltiles`: five
layers). A GeoJSON feature's
`layer` property, or `--layer`, names a layer of the schema.

## Schemas

Schemas are written in Rust, one module each under `src/vector/schemas/`, and are of equal
standing: the reader, the GeoJSON source, the encoder and the command know them only through the
`Schema` trait (`src/vector/schema.rs`) and never name one; a test runs the reader with a schema
defined in the test itself. A schema gives, for each node, way and relation, any number of
features (class: layer, properties, zooms; and how each is drawn: line, polygon, centroid, point on
surface), optionally the land and the sea made from coastlines, and the layer GeoJSON goes into.
Shortbread is the default and the reference each schema is tested against is kept as data in
`tests/fixtures/` (Shortbread: Planetiler's 67 examples).

| Schema | Module | Layers | Tested against |
|---|---|---|---|
| shortbread (default) | `schemas/shortbread.rs` | 26 | Planetiler's `shortbread.spec.yml` (67 examples) |
| openmaptiles | `schemas/openmaptiles/` | 16 | Planetiler's tiles of the same extract (`examples/layer_stats.rs`) |
| equaltiles | `schemas/equaltiles.rs` | 5 | its own unit tests |

A schema may also read ways with the relations they belong to (`reads_members`, `way_in`: route
and boundary relations), work across the features of a tile (`tile`: ranking labels on a grid),
and read Natural Earth (`natural_earth_tables`, `natural_earth`).

OpenMapTiles draws zooms 0 to 5 from Natural Earth (oceans, lakes, glaciers, urban areas, rivers,
borders) and ranks countries, states and major cities by it, as Planetiler does. Give
`--natural-earth DIR`, the folder of the 22 `ne_*.zip` files Planetiler downloads (from
naciscdn.org: `ne_10m_lakes.zip` and so on); they are read whole, without other libraries.
`--natural-earth none` goes without. As in Planetiler, only records whose box overlaps the
extract's bounds (from the PBF header) are read.

Compared with Planetiler's tiles of the same extract by `examples/layer_stats.rs` (features or
parts per layer, zoom and value; lines by length with `--length`), what differs is what
cosmotiler does not do yet: it has no tile buffers (labels near a tile's edge are ranked within
their tile only), joins lines only within a tile, and does not merge polygons at low zooms.

Protomaps is to come the same way.

```sh
# Imagery (GeoTIFF -> PNG / WebP / JPEG)
./target/release/cosmotiler imagery earth.tif out/imagery [--min-order 0] [--max-order 4] [--format webp] [--tile-size 256] [--resampling bilinear]

# DEM (GeoTIFF -> Terrarium / Mapbox Terrain-RGB PNG)
./target/release/cosmotiler dem srtm.tif out/dem [--min-order 0] [--max-order 4] [--encoding terrarium] [--tile-size 256] [--resampling bilinear]
```

Inputs ending in `.geojson`, `.geojsonl`, `.ndjson`, or `.json` are read as GeoJSON (`FeatureCollection` / `Feature`) or streaming GeoJSONSeq / NDJSON (with optional RFC 8142 `\x1e` prefixes). Properties `layer`, `kind`, `kind_detail`, `class` (with landcover normalization such as Daylight Landcover / ESA WorldCover `tree` → `forest`, `shrub`/`grass` → `grass`), `name`/`NAME`, `ref`, `min_order`, and `max_order` are mapped into vector tile layers.

`--cache` is where scratch files go: give it a fast disk (SSD). Default
`$XDG_CACHE_HOME/cosmotiler`, else `~/.cache/cosmotiler`.

`--spill-memory SIZE` (e.g. `40G`) keeps tile pieces in memory, in the same compact form, up to
that size instead of writing them to bucket files under `--cache`; a run whose pieces fit writes
none, and over the size the pieces go to disk as without it. The log says how much was kept
(`N MB in memory`). The pieces are kept until the end, so peak memory grows by up to SIZE. On the
Lake Superior extract (377 MB of pieces, 2 threads) the time did not change beyond run-to-run
noise: the files written stay in the page cache when memory is free.

## Projections

`src/core/projection.rs` defines the `TileProjection` trait: longitude/latitude to faces, unit
squares cut into 2^k × 2^k tiles at level k, with y towards the north. Cutting at tile edges,
closing areas along face edges, simplifying, spilling, and encoding are shared across projections.

- **`WebMercator`** (default, `--projection mercator`, vector): one face, level = zoom, writing one
  PMTiles archive at the given path with z/x/y as web maps expect (row from the top), y down in a
  tile, and exterior rings clockwise on screen (no `index.json`). Latitude is clamped to ±85.0511°
  with straight edges in the projection; lines and areas are cut across the antimeridian.
- **`Healpix`** (`--projection healpix`): 12 equal-area faces, level = Norder. As an additional
  bundle format, its output (`face{f}.pmtiles` + `index.json`) follows the
  [EqualTiles](https://equaltiles.org) `SPEC.md` and can be viewed with
  [maplibre-gl-equaltiles](https://github.com/yuiseki/maplibre-gl-equaltiles).

## Architecture

- `src/core/`: shared primitives: pluggable tile projections ([`projection.rs`](src/core/projection.rs)), HEALPix math ([`hpx.rs`](src/core/hpx.rs)), and generic PMTiles bundle / XYZ archive / `index.json` writer ([`bundle.rs`](src/core/bundle.rs)).
- `src/vector/`: vector tiling pipeline: geometry & clipping ([`geom.rs`](src/vector/geom.rs)), face projection ([`project.rs`](src/vector/project.rs)), the schema trait and registry ([`schema.rs`](src/vector/schema.rs)) and the schemas (`src/vector/schemas/`), properties ([`props.rs`](src/vector/props.rs)), tiling & MLT encoding ([`tiler.rs`](src/vector/tiler.rs)), compact disk spill ([`spill.rs`](src/vector/spill.rs)), and input sources (`src/vector/sources/`: OSM PBF, compressed node store, disk-backed member/coastline stores, coastline builder, GeoJSON).
- `src/raster/`: pure-Rust raster tiling pipeline (no GDAL dependency): georeferenced grids & nodata-safe resampling ([`grid.rs`](src/raster/grid.rs)), WGS84 GeoTIFF reader ([`geotiff.rs`](src/raster/geotiff.rs)), PNG/WebP/JPEG and Terrarium/Mapbox DEM encoders ([`encode.rs`](src/raster/encode.rs)), and inverse-projection warp + 2×2 pyramid builder ([`tiler.rs`](src/raster/tiler.rs)).

## What it does

### Vector pipeline
1. Read the PBF twice, decoding blocks in parallel: Pass 1 seeks directly to the relation blocks
   via blob-header binary search to collect multipolygon relations; Pass 2 writes node locations to
   a compact disk store (64-ID bitmap pages of `[i32; 2]` coordinates, ~8.2 bytes/node on dense data,
   read through a memory map with a small page index in RAM) and cuts ways into tile pieces as they
   are read. Relation member ways and coastlines are spilled as `[i32; 2]` to scratch files,
   deduplicated properties are stored in a compact contiguous `PropsTable`, and multipolygons are
   assembled and cut in bounded chunks. The reading thread only cuts: blocks are read and decoded
   a batch ahead on a thread of their own, node locations are written on another, pieces are
   spilled on another in file order (which numbers the properties), and decoded blocks are freed
   on another.
2. Classify, each object into any number of features, each drawn as its line, its polygon, or a
   point at its centroid or on its surface. Properties are attributes of any key, of strings,
   integers, booleans or floats, each written from its own zoom (`src/vector/props.rs`).
   - Shortbread (`src/vector/schemas/shortbread.rs`, the default): the 26 layers of the profile Planetiler
     ships (`samples/shortbread.yml`), rule for rule, tested against its 67 examples
     (`tests/fixtures/shortbread.spec.json`); multipolygon, boundary and land_area relations are
     polygons; `ocean` is the box of the extract less the land made from `natural=coastline`, so
     no water polygons file is needed.
   - EqualTiles (`src/vector/schemas/equaltiles.rs`): `earth` (land from `natural=coastline`, Norder 4-9),
     `landuse`, `water`, `roads`, `places`, with `kind`, `kind_detail`, `name`, `ref`, `layer`,
     `is_bridge`, `is_tunnel`.
3. Project to face coordinates with [cdshealpix](https://github.com/cds-astro/cds-healpix-rust)
   (latitude used as the spherical latitude, as the specification says), adding points where an edge
   that is straight in longitude/latitude bends; lines are split where they cross a face edge, and
   areas are cut there: in each face the pieces are closed along the face's edge.
4. For each Norder: simplify (0.5 px of the 4096 grid), subdivide multi-tile polygons along tile
   edges via half-plane Sutherland-Hodgman before cutting single-tile leaves without zero-width
   bridges, round, and leave out areas under 4 px². Pieces are spilled in compact `i16` binary
   bucket files on disk (a bucket holds whole tiles), read back in parallel biggest first (and
   the tiles of a bucket in parallel too), and features of a tile with the same properties are
   merged (lines joined).
5. Encode MLT with [mlt-core](https://crates.io/crates/mlt-core) (skipping empty property columns;
   its quickest profile, FastEncoding, unless `--mlt-profile web`: the tiles are gzipped after,
   and on Japan (MacBook Pro M4 Max, 8 threads, three runs each) the gzipped tiles came out
   0.016% smaller than with the web profile and the encoding took 9.0 s of thread time instead of
   10.5 s),
   gzip each tile whole with [libdeflate](https://crates.io/crates/libdeflater) (level 6, one
   compressor per thread; against zlib-rs on Japan: gzip thread time 12.9 s to 8.3 s, output 0.76%
   larger), hand them to a thread that adds them to the archives as they come, and write clustered
   PMTiles per face in parallel with [pmtiles](https://crates.io/crates/pmtiles). With these stages
   overlapped, Japan (MacBook Pro M4 Max, 8 threads, three runs each) took 24.6 s instead of 39.4 s
   (medians), with the same bytes out and a peak of 5.3 GB instead of 4.3 GB.

### Raster pipeline (Imagery / DEM)
1. Read a WGS84 GeoTIFF (geotransform from `ModelPixelScale`/`ModelTiepoint` or `ModelTransformation`, plus `GDAL_NODATA` for DEMs).
2. Prune HEALPix tiles top-down from Norder 0 to `max-order` against the raster's bounds, then inverse-project each pixel `(face, z, ix, iy, col, row)` via `to_lon_lat` and sample in parallel (bilinear or nearest, ignoring nodata).
3. Build `max-order - 1` down to `min-order` by 2×2 pyramid downsampling (alpha-weighted for imagery, valid-only mean for DEM), encode, and write clustered `face{f}.pmtiles` and `index.json`.

## Tests, Profiling & Benchmarks

```sh
cargo test                     # unit and integration tests (vector, raster, archive, spill)
cargo bench --bench pipeline   # micro-benchmarks for projection, clipping, MLT, and gzip
./target/release/cosmotiler vector input.osm.pbf out/test --profile
```

## Measured

On 8 threads, `--min-order 4 --max-order 12`:

| Input | Nodes / ways | Tiles | Output | Time | Memory |
|---|---|---|---|---|---|
| Monaco | 41 thousand / 6 thousand | 25 | 0.13 MB | 0.06 s | 9 MB |
| Kentucky (extract) | 9.3 million / 0.74 million | 34,813 | 51 MB | 2.35 s | 1.4 GB |
| Superior (extract, large lakes) | 24.6 million / 1.1 million | 222,896 | 168 MB | 7.64 s | 2.1 GB |
| Kanto (Geofabrik, 2026-09-06) | 63 million / 10 million | 20,488 | 133 MB | 19 s | 3.2 GB |
| Japan (Geofabrik, 2026-04-23, Web Mercator) | 305 million / 44 million | 11,070 | 417 MB | 42 s | 8.0 GB peak RSS (~2.4 GB anon) |
| Japan (Geofabrik, 2026-04-23, HEALPix) | 305 million / 44 million | 219,199 | 896 MB | 48 s | 5.6 GB peak RSS (~1.5 GB anon) |
| US (2026-12-18, Web Mercator, 16 threads) | 1.62 billion / 164 million | 281,475 | 2.8 GB | 5 min 34 s | 13.4 GB peak RSS (~2.6 GB anon, runs in 16 GB) |
| Planet (2026-08-31, HEALPix, 16 threads) | 10.8 billion / 1.21 billion | 45,246,524 | 47 GB | 2 h 13 min 51 s | 32.8 GB peak RSS (~7.5 GB anon, runs in 40 GB) |

## Not yet

- An area that covers a whole face with none of its rings running through that face.
- Coastlines that stop inside the box of land (when an extract has no bounds in its header, its
  data's bounding box) are taken out to the nearest edge, a guess that can be wrong; the run warns
  with their number. Extract with `osmium extract --set-bounds` (Geofabrik's files have bounds):
  land is then made in the bounds, and coastlines beyond them are cut away. Gaps of up to 0.03
  degree between coastline ends (a way missing) are joined.
- Simplification may make rings touch or cross; tiles are not validated.
- Non-WGS84 (projected CRS) GeoTIFFs and multi-file GeoTIFF mosaics / COGs.
- Web Mercator: zooms are taken as Norders, so the EqualTiles layers keep their ranges (earth only
  up to zoom 9, landuse 6-10) where web maps need data at every zoom up to the maximum; the PMTiles
  header has the world as bounds and center; imagery and DEM are HEALPix only.
- Shortbread: what Planetiler's profile leaves as TODO (z-order, minimum sizes and lengths of
  features, disputed boundaries from relations) is not done either. The ocean ends at the
  extract's box, and without coastlines there is none.

## License

Apache License 2.0 (`LICENSE`), copyright 2026 yuiseki.

`tests/fixtures/face-xy.json` was computed with the HEALPix code of the EqualTiles repository
(MIT, Kenji Yoshida).
