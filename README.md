# Cosmotiler

**Cosmotiler** is a planet-scale, performance-first map tile builder written in Rust with **[MapLibre Tile (MLT)](https://github.com/maplibre/maplibre-tile-spec)** as a first-class primitive. It abstracts tile projections (`TileProjection`), reference celestial bodies / ellipsoids (`ReferenceBody`), and vector schemas (`Schema`) as pluggable traits across both vector and raster pipelines:

- **Vector (MLT)**: OpenStreetMap `.osm.pbf` and GeoJSON / GeoJSONSeq (`.geojson`, `.geojsonl`, `.ndjson`, `.json`) → MLT + gzip PMTiles (Web Mercator XYZ archives or multi-face HEALPix bundles)
- **Imagery**: Geographic / planetographic and projected Equirectangular GeoTIFFs (`.tif`, single file or multi-file mosaic, U8 / U16 / Float32 RGB) on any `ReferenceBody` (Earth, Moon, Mars, or custom ellipsoids) → PNG / WebP / JPEG PMTiles (Web Mercator XYZ or HEALPix)
- **DEM**: Single-band geographic / projected Equirectangular GeoTIFFs (`.tif`, single file or multi-file mosaic) on any `ReferenceBody` → **[Mapterhorn](https://mapterhorn.com/)-compatible Terrain-RGB lossless WebP (Terrarium, 512×512 default)** PMTiles (PNG and Mapbox Terrain-RGB also supported; Web Mercator XYZ or HEALPix)

| Earth (NASA Blue Marble 500m, WebP) | Moon (NASA LRO LROC WAC 400m, WebP) | Mars (ESA/DLR HRSC Color, WebP) |
|---|---|---|
| ![Earth - NASA Blue Marble 500m](docs/screenshots/01_earth_bluemarble.png) | ![Moon - NASA LRO LROC WAC 400m](docs/screenshots/02_moon_lroc_wac.png) | ![Mars - ESA/DLR HRSC Color](docs/screenshots/03_mars_hrsc.png) |

| Vector MLT: Shortbread (Tokyo z13) | Vector MLT: OpenMapTiles (Tokyo z13) | Vector MLT: EqualTiles (Tokyo z13) |
|---|---|---|
| ![Vector MLT - Shortbread](docs/screenshots/04_vector_shortbread.png) | ![Vector MLT - OpenMapTiles](docs/screenshots/05_vector_openmaptiles.png) | ![Vector MLT - EqualTiles](docs/screenshots/06_vector_equaltiles.png) |

```sh
cargo build --release

# Vector (default: Web Mercator XYZ, one PMTiles archive, MLT + gzip; `vector` subcommand is optional)
./target/release/cosmotiler vector monaco.osm.pbf out/monaco.pmtiles [--schema shortbread|openmaptiles|protomaps|equaltiles] [--min-zoom 4] [--max-zoom 14] [--cache DIR] [--profile]
./target/release/cosmotiler vector monaco.osm.pbf out/monaco.pmtiles --schema openmaptiles --natural-earth DIR --min-zoom 0
./target/release/cosmotiler vector monaco.osm.pbf out/monaco.pmtiles --schema protomaps --natural-earth natural_earth_vector.gpkg.zip --landcover daylight-landcover.gpkg --qrank qrank.csv.gz --min-zoom 0 --max-zoom 15

# Vector (HEALPix multi-face bundle)
./target/release/cosmotiler vector monaco.osm.pbf out/monaco --projection healpix [--min-zoom 4] [--max-zoom 14] [--cache DIR] [--profile]
./target/release/cosmotiler vector landcover.geojsonl out/landcover --projection healpix --min-zoom 0 --max-zoom 5 --layer landuse [--kind forest] [--attribution "..."]
```

Vector tiles go up to zoom (Norder) 14 by default, as Planetiler's, and up to 16 when asked
(`--max-zoom 16`). `--min-order` and `--max-order` are the same options under their old names.

OpenStreetMap and GeoJSON are written in the [Shortbread](https://shortbread-tiles.org/) schema
(CC0, 26 layers) unless `--schema` names another (`openmaptiles`: 16 layers; `protomaps`: 10 layers;
`equaltiles`: five layers). A GeoJSON feature's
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
| protomaps | `schemas/protomaps/` | 10 | cases of its own tests (`tests/protomaps.rs`) and the tiles its Planetiler profile makes of the same extract |
| equaltiles | `schemas/equaltiles.rs` | 5 | its own unit tests |

A schema may also read ways with the relations they belong to (`reads_members`, `way_in`: route
and boundary relations), work across the features of a tile (`tile`: ranking labels on a grid),
read Natural Earth (`natural_earth_tables`, `natural_earth`), land cover polygons
(`reads_landcover`, `landcover`) and Wikidata's QRank (`reads_qrank`, `keep_qrank`).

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

Protomaps (the basemap of `protomaps/basemaps` 4.15.2, ported from its Planetiler profile,
BSD-3-Clause) draws zooms 0 to 5 from Natural Earth (land, oceans, lakes, Antarctic glaciers,
borders), land cover up to zoom 7 from Daylight's, and brings stations, airports, parks, peaks,
attractions and universities forward by QRank. Give the files its profile downloads:
`--natural-earth natural_earth_vector.gpkg` (or the `.gpkg.zip` as published, unzipped once into
`--cache`), `--landcover daylight-landcover.gpkg` and `--qrank qrank.csv.gz`; `none` goes without
any of them. GeoPackages are read by cosmotiler's own reader of SQLite's file format
(`sources/gpkg.rs`). Land and sea from zoom 6 are made from coastlines, where Protomaps reads
osmdata.openstreetmap.de's polygons. As its post-processing does, a tile's lines are merged by
a port of Planetiler's `LoopLineMerger` (`linemerge.rs`), off-ramps are dropped below zoom 12
(`LinkSimplify`), and nearby polygons are merged as Planetiler's `mergeNearbyPolygons` merges
them (`polymerge.rs`: grown, unioned and shrunk back with the i_overlay crate) and kept by area.
Against the tiles its Planetiler profile makes of Monaco and of Lake Superior, every layer comes
within 0.99 to 1.03 times the reference's parts; what differs is mostly where cosmotiler has no
tile buffer (slivers of polygons at tile edges, links whose end lies past the edge). Not done:
Overture Maps as a source, the `pgf:` encodings of Devanagari names and places' `ref:*`
attributes; a road is placed in a country by its first point (Protomaps: the whole line must lie
in it).

```sh
# Imagery (single or multi-file GeoTIFF mosaic -> Web Mercator XYZ .pmtiles or HEALPix bundle)
./target/release/cosmotiler imagery earth_*.tif out/earth.pmtiles [--projection mercator|healpix] [--min-zoom 0] [--max-zoom 6] [--format webp] [--tile-size 256] [--resampling bilinear]

# Planetary imagery (e.g. NASA LRO Moon 400m mosaic, ESA/DLR HRSC Mars Float32 RGB GeoTIFF)
./target/release/cosmotiler imagery WAC_HAPKE_3BAND_*.TIF out/moon.pmtiles --min-zoom 0 --max-zoom 6 --format webp
./target/release/cosmotiler imagery hrsc_globalmosaic.rgb.tif out/mars.pmtiles --min-zoom 0 --max-zoom 6 --format webp

# DEM (Mapterhorn-compatible Terrarium lossless WebP, 512x512 default; PNG and Mapbox also supported)
./target/release/cosmotiler dem srtm.tif out/dem.pmtiles [--projection mercator|healpix] [--body wgs84|earth|moon|mars] [--min-zoom 0] [--max-zoom 6] [--encoding terrarium|mapbox] [--format webp|png] [--tile-size 512] [--resampling bilinear]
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

- **`WebMercator`** (default, `--projection mercator`, vector, imagery, and DEM): one face, level = zoom, writing one
  PMTiles archive at the given path with z/x/y as web maps expect (row from the top), y down in a
  tile, and exterior rings clockwise on screen (no `index.json`). Latitude is clamped to ±85.0511°
  with straight edges in the projection; lines and areas are cut across the antimeridian.
- **`Healpix`** (`--projection healpix`): 12 equal-area faces, level = Norder. As an additional
  bundle format, its output (`face{f}.pmtiles` + `index.json`) follows the
  [EqualTiles](https://equaltiles.org) `SPEC.md` and can be viewed with
  [maplibre-gl-equaltiles](https://github.com/yuiseki/maplibre-gl-equaltiles).

## Reference Bodies

`src/core/body.rs` defines the `ReferenceBody` trait (semi-major axis, semi-minor axis, flattening,
mean radius, Equirectangular projection transforms, planetodetic/planetocentric latitude conversion,
and surface area). Earth (`Wgs84`) is not hardcoded as a special primitive; it is one implementation
alongside `Moon` (IAU 2015 sphere, R = 1,737,400 m), `Mars` (IAU 2015 ellipsoid, a = 3,396,190 m,
b = 3,376,200 m), and `CustomBody`. When reading projected GeoTIFFs, Cosmotiler builds a
`CustomBody` directly from the embedded GeoKeys (`GeogSemiMajorAxisGeoKey`,
`GeogSemiMinorAxisGeoKey`, `GeogInvFlatteningGeoKey`) and falls back to `--body` (`wgs84`/`earth`,
`moon`, `mars`) only when those tags are absent.

## Architecture

- `src/core/`: shared primitives: pluggable reference bodies / ellipsoids ([`body.rs`](src/core/body.rs)), pluggable tile projections ([`projection.rs`](src/core/projection.rs)), HEALPix math ([`hpx.rs`](src/core/hpx.rs)), and generic PMTiles bundle / XYZ archive / `index.json` writer ([`bundle.rs`](src/core/bundle.rs)).
- `src/vector/`: vector tiling pipeline: geometry & clipping ([`geom.rs`](src/vector/geom.rs)), face projection ([`project.rs`](src/vector/project.rs)), the schema trait and registry ([`schema.rs`](src/vector/schema.rs)) and the schemas (`src/vector/schemas/`), properties ([`props.rs`](src/vector/props.rs)), tiling & MLT encoding ([`tiler.rs`](src/vector/tiler.rs)), compact disk spill ([`spill.rs`](src/vector/spill.rs)), and input sources (`src/vector/sources/`: OSM PBF, compressed node store, disk-backed member/coastline stores, coastline builder, GeoJSON).
- `src/raster/`: pure-Rust raster tiling pipeline (no GDAL dependency): body-agnostic georeferenced grids & nodata-safe resampling ([`grid.rs`](src/raster/grid.rs)), planetary & Earth GeoTIFF reader ([`geotiff.rs`](src/raster/geotiff.rs)), PNG/WebP/JPEG and Mapterhorn Terrarium lossless WebP/PNG DEM encoders ([`encode.rs`](src/raster/encode.rs)), and inverse-projection warp + 2×2 pyramid builder ([`tiler.rs`](src/raster/tiler.rs)).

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
1. Read one or more GeoTIFFs in parallel (no GDAL dependency): geographic CRS or projected Equirectangular (`CT_Equirectangular` with planetary `GeogSemiMajorAxis`, standard parallel, central meridian, and `[180..360]` eastern-hemisphere normalization), plus `GDAL_NODATA` handling for imagery alpha and DEM nodata.
2. Prune tiles top-down from zoom/Norder 0 to `max-zoom` against the mosaic bounds in the selected `TileProjection` (`WebMercator` or `Healpix`), then inverse-project each pixel via `to_lon_lat` and sample in parallel (bilinear or nearest, ignoring nodata).
3. Build `max-zoom - 1` down to `min-zoom` by 2×2 pyramid downsampling (alpha-weighted for imagery, valid-only mean for DEM), encode (PNG/WebP/JPEG for imagery; Mapterhorn Terrarium 512×512 lossless WebP by default for DEM, or PNG / Mapbox), and write either a single clustered XYZ `.pmtiles` archive or a multi-face HEALPix bundle (`face{f}.pmtiles` + `index.json`).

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
| Japan (Geofabrik, 2026-04-23, Web Mercator, EqualTiles z4-12) | 305 million / 44 million | 11,070 | 417 MB | 42 s | 8.0 GB peak RSS (~2.4 GB anon) |
| Japan (Geofabrik, 2026-04-23, HEALPix, EqualTiles z4-12) | 305 million / 44 million | 219,199 | 896 MB | 48 s | 5.6 GB peak RSS (~1.5 GB anon) |
| Japan (Geofabrik, 2026-04-23, Web Mercator, Shortbread z0-14) | 305 million / 44 million | 2,752,731 | 1.2 GB | 1 min 38 s | 5.7 GB peak RSS (~1.6 GB anon) |
| US (2026-12-18, Web Mercator, EqualTiles z4-12, 16 threads) | 1.62 billion / 164 million | 281,475 | 2.8 GB | 5 min 34 s | 13.4 GB peak RSS (~2.6 GB anon, runs in 16 GB) |
| Planet (2026-08-31, HEALPix, EqualTiles z4-12, 16 threads) | 10.8 billion / 1.21 billion | 45,246,524 | 47 GB | 2 h 13 min 51 s | 32.8 GB peak RSS (~7.5 GB anon, runs in 40 GB) |
| Planet (2026-08-31, Web Mercator, Shortbread z0-14, 16 threads) | 10.8 billion / 1.21 billion | 138,207,407 (40.2M unique) | 60 GiB | 1 h 11 min 32 s | 44.3 GiB peak RSS (runs in 48 GB) |

On the same `planet-260831.osm.pbf` (89 GB, Shortbread, zoom 0-14, MLT, 16 threads, 48 GB memory limit): Cosmotiler finished in **1 h 11 min 32 s** (**9 h 20 min CPU**, 60 GiB, 40.2M unique tiles; tile encoding + archive writing took **17 min 39 s**) vs Planetiler 0.12.0 (`--tile-format=mlt --storage=mmap --nodemap-type=array -Xmx28g`) in **1 h 59 min 27 s** (**30 h 08 min CPU**, 58 GiB, 41.5M unique tiles; archive stage took **48 min 24 s**): **1.67x faster wall time** (48 min faster), **3.23x less CPU time**, and **2.74x faster tile encoding/archiving**.

On the same `japan-260423.osm.pbf` input with 8 threads and an 8 GB memory limit (Shortbread, zoom 0-14, MLT): Cosmotiler finished in **1 min 38 s** (8 min 32 s CPU, 1.2 GB, 5.7 GB peak RSS) vs Planetiler 0.12.0 (`--tile-format=mlt`) in **3 min 32 s** (26 min 14 s CPU, 1.2 GB): 2.17x faster wall time and 3.08x less CPU time. On Tokyo 23 wards (89 MB PBF, Shortbread z0-14, MLT): Cosmotiler finished in **2.89 s** (29 MB, 448 tiles) vs Planetiler MLT in **16 s** (30 MB, 449 tiles).

Raster (16 threads, WebP, 256×256, bilinear):

| Input | Resolution | Projection / Zoom | Tiles | Output | Time | Peak RSS |
|---|---|---|---|---|---|---|
| NASA Blue Marble 500m (8 GeoTIFFs, Earth) | 3.73 Gpx (86,400 × 43,200) | Web Mercator z0-6 | 5,461 | 282 MB | 34.5 s (30.8 s decode, 2.5 s tile) | 20.5 GB |
| NASA LRO LROC WAC Hapke 400m (8 GeoTIFFs, Moon) | 291 Mpx (8 × 6,841 × 5,321) | Web Mercator z0-6 | 3,109 | 275 MB | 1.77 s (0.30 s decode, 1.46 s tile) | 2.4 GB |
| NASA LRO LROC WAC Hapke 400m (8 GeoTIFFs, Moon) | 291 Mpx (8 × 6,841 × 5,321) | HEALPix Norder 0-5 | 15,612 | 1.12 GB | 7.98 s (0.29 s decode, 7.59 s tile) | 5.0 GB |
| ESA/DLR HRSC Global Color (Float32 RGB GeoTIFF, Mars) | 56.9 Mpx (10,670 × 5,335) | Web Mercator z0-6 | 5,461 | 130 MB | 2.97 s (0.79 s decode, 2.18 s tile) | 1.7 GB |
| ESA/DLR HRSC Global Color (Float32 RGB GeoTIFF, Mars) | 56.9 Mpx (10,670 × 5,335) | HEALPix Norder 0-5 | 16,380 | 390 MB | 7.50 s (0.78 s decode, 6.70 s tile) | 4.1 GB |

## Not yet

- An area that covers a whole face with none of its rings running through that face.
- Coastlines that stop inside the box of land (when an extract has no bounds in its header, its
  data's bounding box) are taken out to the nearest edge, a guess that can be wrong; the run warns
  with their number. Extract with `osmium extract --set-bounds` (Geofabrik's files have bounds):
  land is then made in the bounds, and coastlines beyond them are cut away. Gaps of up to 0.03
  degree between coastline ends (a way missing) are joined.
- Simplification may make rings touch or cross; tiles are not validated.
- Projected CRS GeoTIFFs other than Equirectangular (e.g. Polar Stereographic, UTM) and streaming/out-of-core COG decoding.
- Web Mercator: with `--schema equaltiles`, zooms are taken as Norders, so the EqualTiles layers
  keep their ranges (earth only up to zoom 9, landuse 6-10) where web maps need data at every zoom
  up to the maximum.
- Shortbread: what Planetiler's profile leaves as TODO (z-order, minimum sizes and lengths of
  features, disputed boundaries from relations) is not done either. The ocean ends at the
  extract's box, and without coastlines there is none.

## License

Apache License 2.0 (`LICENSE`), copyright 2026 yuiseki.

`tests/fixtures/face-xy.json` was computed with the HEALPix code of the EqualTiles repository
(MIT, Kenji Yoshida).
