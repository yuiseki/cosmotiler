# Cosmotiler

**Cosmotiler** is a cosmic-scale vector (**[MapLibre Tile (MLT)](https://github.com/maplibre/maplibre-tile-spec)**) and raster map tile builder in Rust, designed for high performance across arbitrary tile projections. Tile projections (`TileProjection`), reference celestial bodies / ellipsoids (`ReferenceBody`), and vector schemas (`Schema`) are all pluggable traits.

- **Vector (MLT)**: OpenStreetMap `.osm.pbf`, Overture Maps GeoParquet, and GeoJSON / GeoJSONSeq → MLT + gzip PMTiles (`shortbread`, `openmaptiles`, `protomaps`, `equaltiles`, `overture`)
- **Imagery**: Geographic / planetographic and projected Equirectangular GeoTIFFs (single file or mosaic; U8 / U16 / Float32 RGB) on any `ReferenceBody` → PNG / WebP / JPEG PMTiles
- **DEM**: Single-band GeoTIFFs on any `ReferenceBody` → **[Mapterhorn](https://mapterhorn.com/)-compatible Terrain-RGB lossless WebP (Terrarium, 512×512 default)** PMTiles (PNG and Mapbox Terrain-RGB also supported)

| Earth (NASA Blue Marble 500m, WebP) | Moon (NASA LRO LROC WAC 400m, WebP) | Mars (ESA/DLR HRSC Color, WebP) |
|---|---|---|
| ![Earth - NASA Blue Marble 500m](docs/screenshots/01_earth_bluemarble.png) | ![Moon - NASA LRO LROC WAC 400m](docs/screenshots/02_moon_lroc_wac.png) | ![Mars - ESA/DLR HRSC Color](docs/screenshots/03_mars_hrsc.png) |

| Vector MLT: Shortbread (Tokyo z13) | Vector MLT: OpenMapTiles (Tokyo z13) | Vector MLT: EqualTiles (Tokyo z13) |
|---|---|---|
| ![Vector MLT - Shortbread](docs/screenshots/04_vector_shortbread.png) | ![Vector MLT - OpenMapTiles](docs/screenshots/05_vector_openmaptiles.png) | ![Vector MLT - EqualTiles](docs/screenshots/06_vector_equaltiles.png) |

## Benchmarks

### Vector: Cosmotiler vs Planetiler 0.12.0 (Shortbread, MLT, Web Mercator z0-14)

Same input PBF, thread count, memory cap, and water polygons; `--tile-format=mlt` on Planetiler's `shortbread.yml` (`custom --schema=shortbread.yml`; the `shortbread` command of 0.12.0 is a different profile). Kanto and Japan: Geofabrik 2026-04-23, 8 threads, 8 GB cap. Planet: 16 threads, 48 GB cap:

| Dataset | Cosmotiler | Planetiler | Speedup | Output |
|---|---|---|---|---|
| **Kanto** (464 MB PBF, 58M nodes) | **13.8 s** | 44.0 s | **3.18x faster** | 230 MB / 241 MB |
| **Japan** (2.4 GB PBF, 305M nodes) | **1 min 10 s** | 3 min 13 s | **2.73x faster** | 1.38 GB / 1.40 GB |
| **Planet** (89 GB PBF, 10.8B nodes) | **49 min 24 s** | 1 h 58 min 26 s | **2.40x faster** | 70.2 GB / 70.2 GB |

<details>
<summary>Detailed comparison (CPU time, tile counts & hardware caps)</summary>

| Dataset | Threads / RAM cap | Cosmotiler CPU | Planetiler CPU | CPU Efficiency | Tile counts (Cosmotiler / Planetiler) |
|---|---|---|---|---|---|
| **Kanto** | 8t / 8 GB | **1 min 20 s** | 5 min 22 s | **4.03x less CPU** | 1,230,147 / 1,230,153 tiles |
| **Japan** | 8t / 8 GB | **7 min 21 s** | 24 min 05 s | **3.27x less CPU** | 2,470,228 / 2,470,229 tiles |
| **Planet** | 16t / 48 GB | **7 h 03 min** | 29 h 10 min | **4.14x less CPU** | 270,061,638 / 270,063,238 tiles |

- Kanto, Japan, and Planet at `6d329a4`: 3.32 GiB, 4.54 GiB, and 46.66 GiB peak RSS.
- Planet (`planet-260831.osm.pbf` read from an HDD): 70,200,354,219 bytes; reading and cutting took 31 min 13 s, tiles and the archive 18 min 09 s (Planetiler's archive stage: 38 min 01 s).
- On Planet 270,060,950 tiles are in both; Planetiler alone writes 2,288 and Cosmotiler alone 689. (The 426,450 tiles once missing in the Southern Ocean and Antarctica were polygons under 2 by 2 pixels that Cosmotiler left out below the highest zoom; the minimum is now Planetiler's pixel square.)

</details>

> [!NOTE]
> Close to Planetiler's output, not identical. On Japan, [vt-optimizer](https://github.com/unvt/vt-optimizer-rs)'s `compare --include-layer-list --parts --length --in-tile-only` finds every point and polygon layer within 0.96-1.00x of the parts and every line layer at 1.00x of the length.
> Line layers have fewer parts (0.48-0.71x): Cosmotiler joins lines of the same attributes end to end in a tile, and `shortbread.yml` does not.

### Vector: Cosmotiler vs Planetiler 0.12.0 (OpenMapTiles, MLT, Web Mercator z0-14)

Same input PBF, same thread count, same memory cap, and `--tile-format=mlt` on Planetiler (with its lake centerlines, water polygons, and Natural Earth; Cosmotiler reads the same three: `--lake-centerlines`, `--water-polygons`, `--natural-earth`). Kanto and Japan: Geofabrik 2026-04-23, 8 threads, 8 GB cap. Planet: 16 threads, 48 GB cap:

| Dataset | Cosmotiler | Planetiler | Speedup | Output |
|---|---|---|---|---|
| **Kanto** (464 MB PBF, 58M nodes) | **17.5 s** | 1 min 41 s | **5.76x faster** | 240 MB / 247 MB |
| **Japan** (2.4 GB PBF, 305M nodes) | **1 min 24 s** | 7 min 17 s | **5.18x faster** | 1.38 GB / 1.39 GB |
| **Planet** (89 GB PBF, 10.8B nodes) | **1 h 09 min 05 s** | 3 h 12 min 44 s | **2.79x faster** | 74.5 GB / 75.2 GB |

> [!NOTE]
> Close to Planetiler's output, not identical. On Japan (at `6d329a4`, 3.58 GiB Kanto / 5.14 GiB Japan peak RSS), [vt-optimizer](https://github.com/unvt/vt-optimizer-rs)'s `compare --include-layer-list --parts --length --in-tile-only` finds every layer within 0.97-1.03x of the parts and the line layers within 1.00-1.01x of the length, except `waterway` (0.90x of the parts at 1.00x of the length: rivers are not yet merged by their relations at zooms 6-8).
> On Planet (at `6d329a4`, 47.05 GiB peak RSS, 9 h 39 min CPU), Cosmotiler writes 275,898,286 tiles (74.5 GB) vs Planetiler's 275,947,507 tiles (75.2 GB).

### Vector: Cosmotiler vs Planetiler (Protomaps basemap 4.15.2, MLT, Web Mercator z0-15)

Same input PBF, thread count, and memory cap; `--tile-format=mlt` on the `protomaps/basemaps` profile (Planetiler 0.10.2) with its Natural Earth, Daylight land cover, QRank, and water and land polygons. Cosmotiler reads `--natural-earth`, `--landcover`, `--qrank`, and `--water-polygons`. Geofabrik 2026-04-23, 8 threads, 8 GB cap:

| Dataset | Cosmotiler | Planetiler | Speedup | Output |
|---|---|---|---|---|
| **Kanto** (464 MB PBF, 58M nodes) | **28.1 s** | 4 min 02 s | **8.61x faster** | 364 MB / 369 MB |
| **Japan** (2.4 GB PBF, 305M nodes) | **2 min 12 s** | 15 min 13 s | **6.89x faster** | 2.19 GB / 2.22 GB |
| **Planet** (89 GB PBF, 10.8B nodes) | **1 h 58 min 18 s** | 10 h 08 min 48 s | **5.15x faster** | 125.5 GB / 129.2 GB |

<details>
<summary>Detailed comparison (CPU time, tile counts & hardware caps)</summary>

| Dataset | Threads / RAM cap | Cosmotiler CPU | Planetiler CPU | CPU Efficiency | Tile counts (Cosmotiler / Planetiler) |
|---|---|---|---|---|---|
| **Kanto** | 8t / 8 GB | **2 min 43 s** | 17 min 57 s | **6.62x less CPU** | 5,035,148 / 5,035,148 tiles |
| **Japan** | 8t / 8 GB | **13 min 49 s** | 1 h 29 min 04 s | **6.44x less CPU** | 10,997,053 / 10,997,053 tiles |
| **Planet** | 16t / 48 GB | **16 h 05 min** | 104 h 36 min | **6.50x less CPU** | 1,431,655,765 / 1,431,655,765 tiles |

- Kanto, Japan, and Planet at `6d329a4`: 3.01 GiB, 3.92 GiB, and 46.74 GiB peak RSS. Planet (`planet-260831.osm.pbf` read from an HDD): 125,457,771,684 bytes vs Planetiler's 129,183,739,537 bytes (both covering the exact same 1,431,655,765 tiles); Cosmotiler spilled 311 GB (vs Planetiler's 419 GB `feature.db`), with reading and cutting in 66 min 00 s, tiles in 35 min 55 s, and archive finalization in 14 min 47 s (Planetiler's archive stage: 6 h 00 min 29 s). US (at `0522b01`, 12 GB PBF, 1.62B nodes, 368.8M tiles, 17.0 GB output, 16t / 16 GB cap): **18 min 01 s** (15.05 GiB peak RSS).

</details>

> [!NOTE]
> Close to Planetiler's output, not identical. On Japan, [vt-optimizer](https://github.com/unvt/vt-optimizer-rs)'s `compare --include-layer-list --parts --length --in-tile-only` finds every layer within 0.997-1.016x of the parts and 1.000-1.002x of the line length, and both archives hold the same tiles.
> Not implemented: `pgf:` encodings of Devanagari names, `ref:*` attributes of places.

### Raster (Web Mercator): Imagery Benchmarks

Web Mercator (`--projection mercator`, single `.pmtiles` XYZ archive, verified with `go-pmtiles verify`).

#### Cosmotiler vs GDAL (BMNG 2 km, z0-6, 512×512 lossy WebP q=82, 4 CPUs / 8 GB cap)

Measured on the same BMNG 2 km COG (5,461 tiles of 512×512 WebP, quality 82, 4 CPUs; benchmarked via [Planetarble](https://github.com/yuiseki/planetarble) [e21da39](https://github.com/yuiseki/planetarble/commit/e21da39) / [f777fad](https://github.com/yuiseki/planetarble/commit/f777fad) / [cc1e24d](https://github.com/yuiseki/planetarble/commit/cc1e24d)):

| Pipeline | Time | Speedup vs GDAL | Peak RSS | Output path |
|---|---:|---:|---:|---|
| GDAL (`gdal_translate` / `gdaladdo` MBTiles) | 420.9 s | 1.00x | — | via MBTiles |
| GDAL + Pillow parallel (WebP method 2) | 53.1 s | 7.93x | — | via MBTiles |
| `cosmotiler imagery` (`--webp-method 4`, at `4837645`) | 72.7 s | 5.79x | 271 MB | direct PMTiles |
| `cosmotiler imagery` (`--webp-method 2`, at `4837645`) | **49.6 s** | **8.49x** | **211 MB** | direct PMTiles (`pmtiles verify` PASS) |

#### Multi-panel Mosaics & Planetary Datasets (Web Mercator z0-6, bilinear)

| Body / Dataset | Resolution | Tile Format / Size | Threads / Cap | Tiles | Output | Time | Peak RSS |
|---|---|---|---|---|---|---|---|
| **Moon**: NASA LRO LROC WAC 400m (8 GeoTIFFs, in-memory) | 291 Mpx (8 × 6,841 × 5,321) | Lossy WebP q=82 m=2, 512×512 | 4t / 8 GB | 3,109 | 88.5 MB | **15.6 s** (CPU 54.6 s) | 1.54 GiB |
| **Moon**: NASA LRO LROC WAC 400m (8 GeoTIFFs, `--spill-memory 256M`) | 291 Mpx (8 × 6,841 × 5,321) | Lossy WebP q=82 m=2, 512×512 | 4t / 8 GB | 3,109 | 88.5 MB | **24.8 s** (CPU 89.8 s) | **448 MiB** |
| **Earth**: NASA Blue Marble 500m (8 GeoTIFFs) | 3.73 Gpx (86,400 × 43,200) | Lossless WebP, 256×256 | 16t | 5,461 | 282 MB | **34.5 s** (30.8 s decode, 2.5 s tile) | 20.5 GB |
| **Moon**: NASA LRO LROC WAC 400m (8 GeoTIFFs) | 291 Mpx (8 × 6,841 × 5,321) | Lossless WebP, 256×256 | 16t | 3,109 | 275 MB | **1.77 s** (0.30 s decode, 1.46 s tile) | 2.4 GB |
| **Mars**: ESA/DLR HRSC Global Color (Float32 RGB) | 56.9 Mpx (10,670 × 5,335) | Lossless WebP, 256×256 | 16t | 5,461 | 130 MB | **2.97 s** (0.79 s decode, 2.18 s tile) | 1.7 GB |

<details>
<summary>Raster Web Mercator notes (CRS support, local COG overviews, bounded-memory streaming & optimizations)</summary>

- **8-panel Moon WAC (4t / 8 GB cap, at `78d76a7`)**: Per-tile mosaic candidate pruning, precomputed column/row Web Mercator transforms, lock-free per-tile chunk fetching, single-flight chunk decoding, uniform tile caching, and opaque 2×2 pyramid fast path cut 8-panel in-memory time from **63.4 s → 15.6 s (4.07x faster)** and streaming (`--spill-memory 256M`) from **> 240 s → 24.8 s (> 10x faster, 448 MiB peak RSS)**.
- **Earth BMNG 500m (16t)** row was measured before the bounded-memory streaming mode (`#8`) and local COG overview selection (`#12`); rasters whose uncompressed RGBA exceeds 2 GiB (or any run with `--spill-memory SIZE`) now automatically stream chunks through an LRU cache and depth-first quadtree pyramid.
- **Supported inputs**: Geographic (`EPSG:4326`), Projected Equirectangular (`CT_Equirectangular = 17` on Earth, Moon, Mars, or custom GeoKey ellipsoids), and Projected Web Mercator (`EPSG:3857` / `CT_Mercator = 7`, sampled directly without `3857 -> lon/lat -> 3857` round-trips). Internal local COG overview IFDs are automatically selected for `--max-zoom` without resolution loss.
- **Encoding & headers**: Lossy WebP (`--format webp --quality 1..100 --webp-method 0..6`, default quality 85 / method 4), `--lossless` WebP, PNG, JPEG, opaque RGB8 fast path, `--center lon,lat[,zoom]` header override, and `go-pmtiles verify`-compliant headers.

</details>

### Raster (HEALPix / EqualTiles): Planetary Benchmarks

EqualTiles (`--projection healpix`, 12 equal-area HEALPix faces, `face0.pmtiles`–`face11.pmtiles` + `index.json`, 16 threads, 256×256 lossless WebP, bilinear):

| Body / Dataset | Resolution | Level (Norder) | Faces / Tiles | Output | Time | Peak RSS |
|---|---|---|---|---|---|---|
| **Moon**: NASA LRO LROC WAC Hapke 400m (8 GeoTIFFs) | 291 Mpx (8 × 6,841 × 5,321) | Norder 0-5 | 12 faces / 15,612 tiles | 1.12 GB | **7.98 s** (0.29 s decode, 7.59 s tile) | 5.0 GB |
| **Mars**: ESA/DLR HRSC Global Color (Float32 RGB) | 56.9 Mpx (10,670 × 5,335) | Norder 0-5 | 12 faces / 16,380 tiles | 390 MB | **7.50 s** (0.78 s decode, 6.70 s tile) | 4.1 GB |

<details>
<summary>More vector benchmarks (Monaco, Kentucky, Superior, Kanto, US, HEALPix Planet)</summary>

On 8 threads unless noted:

| Input | Nodes / ways | Tiles | Output | Time | Memory |
|---|---|---|---|---|---|
| Monaco (EqualTiles z4-12) | 41k / 6k | 25 | 0.13 MB | 0.06 s | 9 MB |
| Kentucky (EqualTiles z4-12) | 9.3M / 0.74M | 34,813 | 51 MB | 2.35 s | 1.4 GB |
| Superior (EqualTiles z4-12) | 24.6M / 1.1M | 222,896 | 168 MB | 7.64 s | 2.1 GB |
| Kanto (EqualTiles z4-12) | 63M / 10M | 20,488 | 133 MB | 19 s | 3.2 GB |
| Japan (Web Mercator, EqualTiles z4-12) | 305M / 44M | 11,070 | 417 MB | 42 s | 8.0 GB peak RSS (~2.4 GB anon) |
| Japan (HEALPix, EqualTiles G z4-12) | 305M / 44M | 219,199 | 896 MB | 48 s | 5.6 GB peak RSS (~1.5 GB anon) |
| US (Web Mercator, EqualTiles z4-12, 16t) | 1.62B / 164M | 281,475 | 2.8 GB | 5 min 34 s | 13.4 GB peak RSS (runs in 16 GB) |
| Planet (HEALPix, EqualTiles G z4-12, 16t) | 10.8B / 1.21B | 45,246,524 | 47 GB | 2 h 13 min 51 s | 32.8 GB peak RSS (runs in 40 GB) |

</details>

## Quick Start

```sh
cargo build --release

# Vector (default: Web Mercator XYZ .pmtiles, Shortbread schema, MLT + gzip, z4-14)
./target/release/cosmotiler vector monaco.osm.pbf out/monaco.pmtiles [--schema shortbread|openmaptiles|protomaps|equaltiles] [--min-zoom 0] [--max-zoom 14] [--profile]

# Vector with OpenMapTiles or Protomaps external sources: fetched once and kept, or given by hand
./target/release/cosmotiler vector monaco.osm.pbf out/monaco.pmtiles --schema openmaptiles --download --min-zoom 0
./target/release/cosmotiler vector monaco.osm.pbf out/monaco.pmtiles --schema openmaptiles --natural-earth DIR --water-polygons water_polygons.parquet --lake-centerlines lake_centerline.parquet --min-zoom 0
./target/release/cosmotiler vector monaco.osm.pbf out/monaco.pmtiles --schema protomaps --natural-earth natural_earth_vector.gpkg.zip --landcover daylight-landcover.gpkg --qrank qrank.csv.gz --min-zoom 0 --max-zoom 15

# Overture Maps: a folder of its files as a release lays them out (theme=base/type=water/*.parquet, ...)
./target/release/cosmotiler vector overture/ out/overture.pmtiles --min-zoom 0
# ... or what a box needs of a release, downloaded, here as a Protomaps basemap for its styles
./target/release/cosmotiler vector overture:latest out/monaco.pmtiles --schema protomaps --download --bounds 7.40,43.72,7.45,43.76 --min-zoom 0 --max-zoom 15

# Vector (HEALPix multi-face bundle)
./target/release/cosmotiler vector monaco.osm.pbf out/monaco --projection healpix [--latitude authalic|geodetic] [--ellipsoid wgs84|grs80] [--min-zoom 4] [--max-zoom 14]

# Imagery (single or multi-file GeoTIFF mosaic: Geographic, Equirectangular, or EPSG:3857)
./target/release/cosmotiler imagery earth_*.tif out/earth.pmtiles [--projection mercator|healpix] [--latitude authalic|geodetic] [--ellipsoid wgs84|grs80] [--min-zoom 0] [--max-zoom 6] [--format webp|png|jpg] [--quality 85] [--webp-method 4] [--lossless] [--center lon,lat[,zoom]] [--spill-memory 512M]
./target/release/cosmotiler imagery WAC_HAPKE_3BAND_*.TIF out/moon.pmtiles --min-zoom 0 --max-zoom 6 --format webp
./target/release/cosmotiler imagery hrsc_globalmosaic.rgb.tif out/mars.pmtiles --min-zoom 0 --max-zoom 6 --format webp
# EqualTiles (experimental): HEALPix cut by authalic latitude on WGS84 (a directory of faces and index.json)
./target/release/cosmotiler imagery earth_*.tif out/earth-a --projection healpix --min-zoom 0 --max-zoom 6 --format webp

# DEM (Mapterhorn-compatible Terrarium lossless WebP, 512x512 default)
./target/release/cosmotiler dem srtm.tif out/dem.pmtiles [--projection mercator|healpix] [--latitude authalic|geodetic] [--ellipsoid wgs84|grs80] [--body wgs84|grs80|earth|moon|mars] [--min-zoom 0] [--max-zoom 6] [--encoding terrarium|mapbox] [--format webp|png] [--tile-size 512]
# EqualTiles on GRS80 (experimental)
./target/release/cosmotiler dem srtm.tif out/dem-a --projection healpix --ellipsoid grs80 --min-zoom 0 --max-zoom 6
```

<details>
<summary>CLI options, GeoJSON inputs, cache, and spill-memory</summary>

- **Zoom range**: Vector tiles default to `4..=14` (up to `--max-zoom 16`). `--min-order` / `--max-order` are aliases for `--min-zoom` / `--max-zoom`.
- **GeoJSON / GeoJSONSeq**: Inputs ending in `.geojson`, `.geojsonl`, `.ndjson`, or `.json` are read as GeoJSON (`FeatureCollection` / `Feature`) or streaming NDJSON (with optional RFC 8142 `\x1e` prefixes). Properties `layer`, `kind`, `kind_detail`, `class` (with landcover normalization), `name`/`NAME`, `ref`, `min_order`, and `max_order` map into schema layers (override with `--layer` / `--kind`).
- **Overture Maps**: A folder is read as Overture Maps, with the `overture` schema unless `--schema protomaps` is given. Give one theme's folder (`overture/theme=buildings`) for that theme alone. One `.parquet` file with a `type` column, as Protomaps' `download-overture.sh` makes, is read too. `overture:2026-12-16.0` or `overture:latest` is a release to download, with `--download` and `--bounds`.
- **`--bounds W,S,E,N`**: For Overture Maps, the box of the map in degrees: only rows and records of Natural Earth that meet it are read, and only tiles that meet it are written (Web Mercator; HEALPix tiles are not left out, so features much larger than the box are cut in full). Without it, Natural Earth is drawn for the whole world.
- **`--cache DIR`**: Scratch directory for disk-backed stores (use a fast SSD; default `$XDG_CACHE_HOME/cosmotiler` or `~/.cache/cosmotiler`).
- **`--download`**: Fetches what the schema reads beside OpenStreetMap (Natural Earth, water polygons, lake centerlines, land cover, QRank) from the addresses Planetiler's profiles use. A file that is already there is used, however old: delete it to get a new one. An interrupted download resumes. An option given by hand, or `none`, comes first: `--download --water-polygons none` skips that 0.8 GB file.
- **`--download` of Overture Maps**: Finds the files of the release that meet `--bounds` in its [STAC](https://stac.overturemaps.org) index and copies only their row groups that do, with HTTP range requests, for the types the schema reads. Monaco takes 155 MB of a release of over 600 GB for `--schema protomaps`. They are kept under `overture/<release>/<bounds>` in `--sources` and used again; the index holds the newest releases only.
- **`--sources DIR`**: Where `--download` keeps the files (default `sources` under `--cache`). The names are Planetiler's, so its own `data/sources` works too.
- **`--spill-memory SIZE`**: Keeps up to `SIZE` (e.g. `40G`) of compact tile pieces in RAM before spilling to bucket files under `--cache`.
- **`--water-polygons FILE.parquet|none`**: Takes the sea from water polygons (Planetiler's `water_polygons.parquet`, made from the whole planet's coastlines) instead of from the extract's coastlines, which cannot say where the sea ends: land beyond an extract but within its header's bounds has no coastline in the file and would be filled with sea. Only row groups that meet the bounds are read (0.07 s for Japan, 1.5 s for the planet).
- **`--lake-centerlines FILE.parquet|none`**: OpenMapTiles only. Labels large lakes and bays along their centerlines (Planetiler's `lake_centerline.parquet`, joined to the waters by their OpenStreetMap id) in `water_name`: a line where the lake is long enough for its name, and the point only below the zoom the line starts at. Without it every water has a point. Only row groups that meet the bounds are read (about 10 ms for Japan).
- **`--mlt-profile fast|web`**: Defaults to `fast` (FastEncoding); gzipped output is virtually identical in size and faster to encode.

</details>

## Core Abstractions

### Schemas (`src/vector/schema.rs`)

All vector schemas implement the same `Schema` trait and are equal citizens (the reader, GeoJSON source, encoder, and CLI never hardcode a schema):

| Schema | Module | Layers | Reference / Tested against |
|---|---|---|---|
| `shortbread` (default) | `src/vector/schemas/shortbread.rs` | 26 | Planetiler's `shortbread.spec.yml` (67 examples) |
| `openmaptiles` | `src/vector/schemas/openmaptiles/` | 16 | Planetiler's tiles of the same extract (vt-optimizer's `layer-stats`) |
| `protomaps` | `src/vector/schemas/protomaps/` | 10 | Protomaps 4.15.2 test cases (`tests/protomaps.rs`) and Planetiler profile output |
| `equaltiles` | `src/vector/schemas/equaltiles.rs` | 5 | Unit tests (`earth`, `landuse`, `water`, `roads`, `places`) |
| `overture` | `src/vector/schemas/overture.rs` | 15 | Overture's own Planetiler profiles ([overture-tiles](https://github.com/OvertureMaps/overture-tiles)) |

<details>
<summary>Schema details (OpenMapTiles & Protomaps sources and post-processing)</summary>

- **OpenMapTiles**: Draws zooms 0-5 from Natural Earth (`--natural-earth DIR` with the 22 `ne_*.zip` files, read directly in pure Rust; `--natural-earth none` skips it) and ranks countries, states, and cities. Only records overlapping the PBF header bounds are read. Lines and polygons are merged as in Planetiler's profile (`postProcess` of each layer), `water_name` follows lake centerlines with `--lake-centerlines`, and motorway junctions are in `transportation_name`. Close to Planetiler's OpenMapTiles output, not identical: rivers are not yet merged by their relations at zooms 6-8 (see the benchmark note above).
- **Protomaps**: Port of `protomaps/basemaps` 4.15.2 (BSD-3-Clause). Reads `--natural-earth natural_earth_vector.gpkg[.zip]`, `--landcover daylight-landcover.gpkg`, and `--qrank qrank.csv.gz` via Cosmotiler's pure-Rust GeoPackage reader (`src/vector/sources/gpkg.rs`); pass `none` to omit any source. With `--water-polygons`, the sea is the planet's and the land is what it leaves of the extract's box (`coast::land_from_water`). Post-processing includes `LoopLineMerger` (`linemerge.rs`), `LinkSimplify` (drops off-ramps below z12), and `mergeNearbyPolygons` via `i_overlay` (`polymerge.rs`). Every layer is within 0.997-1.016x of the parts of Planetiler's Protomaps output on Japan (see the benchmark note above; Devanagari `pgf:` encodings and `ref:*` place attributes are not implemented). Overture Maps is drawn by the profile's own rules for it (experimental there), and what those leave out by its rules for OpenStreetMap: countries, regions, villages and hamlets in `places`, with their names in other languages, and heights and parts of `buildings`. Not there: `transit`, and boundaries but Natural Earth's below zoom 6. A label is on the map if its point is within `--bounds`: a country's seldom is on the map of a town. On mainland Tokyo (release 2026-12-16.0, z0-15) all 746,838 POIs agree with the profile's tiles, and from zoom 10 road lengths are within 0.3% and the areas of land, water and land use within 0.2%. Buildings cover 6-11% less at zooms 11-14, as those of different heights are not merged across gaps, and at zooms 4-8 roads are 16-37% longer, with fewer gaps.
- **Overture**: Port of the profiles Overture makes its own tiles with (`overture-tiles` at a7fd2e8, MIT): a layer for each type, every column an attribute, nested ones as JSON text. One archive holds all themes. On Monaco (release 2026-12-16.0) the attribute values agree with the profiles' tiles at every zoom, but for a few features too small to see; ponds and islands under a sixteenth of a pixel are left out, and features with the same attributes in a tile are written as one.
- **Inspection tool**: [vt-optimizer](https://github.com/unvt/vt-optimizer-rs) 0.7.0 or newer: `vt-optimizer layer-stats <a.pmtiles> <b.pmtiles> [--parts|--length|--area] [--keys kind]` compares MLT and MVT archives by layer, zoom, and attribute value: parts, line length, or polygon area inside the tile.

</details>

### Projections (`src/core/projection.rs`)

- **`WebMercator`** (default, `--projection mercator`): Single face (`z/x/y` XYZ archive, latitude clamped to ±85.0511°, antimeridian cutting), writing one `.pmtiles` file.
- **EqualTiles** (`--projection healpix [--latitude authalic|geodetic] [--ellipsoid wgs84|grs80]`, experimental): 12 equal-area HEALPix faces (`level = Norder`), writing `face{f}.pmtiles` + `index.json` following the [EqualTiles](https://equaltiles.org) `SPEC.md`, which may change from week to week. Cosmotiler follows its revision of 2026-12-20 ([e20f792](https://github.com/kenjiyoshidahome2026-bit/equaltiles/commit/e20f792)).
  - By default (`HealpixAuthalic`, "EqualTiles A") tiles are cut by **authalic latitude** on WGS84 (`--ellipsoid grs80` for GRS80), so that a level's tiles have equal areas on the ellipsoid and not only on the sphere. Features stay in geodetic longitude and latitude; the authalic latitude (up to 0.128° below geodetic) only places tile edges and coordinates inside tiles. `index.json` and each face's `healpix` metadata say `"lat": "authalic"` and `"ellipsoid": "WGS84"` (or `"GRS80"`), as `SPEC.md` section 7 names them. GRS80 and WGS84 give the same tile edges within 0.1 mm.
  - `--latitude geodetic` (`Healpix`, "EqualTiles G") cuts by geodetic latitude, as bundles made before 2026-12-08 are, and writes neither key, which `SPEC.md` reads as geodetic. Maps of other bodies (`--body moon|mars`, or a GeoTIFF whose ellipsoid is not the Earth's) are cut by their own latitude this way, and refuse `--latitude authalic`.
  - [maplibre-gl-equaltiles](https://github.com/yuiseki/maplibre-gl-equaltiles) (24e2fcc) reads every bundle as geodetic, so it draws EqualTiles A up to about 14 km off; use `--latitude geodetic` to view bundles there until it reads `lat`.
- HEALPix tiles have no buffer: `SPEC.md` section 5 cuts geometry exactly at the tile edge. A schema's buffer around tiles (Shortbread's, OpenMapTiles' and Protomaps') applies to Web Mercator only.

### Reference Bodies (`src/core/body.rs`)

- Earth (`Wgs84`, and `Grs80`: a = 6,378,137 m, 1/f = 298.257222101, the ellipsoid of JGD2011, ETRS89, NAD83 and GDA2020) is not a hardcoded primitive; it implements `ReferenceBody` (with geodetic, planetocentric and authalic latitudes) alongside `Moon` (IAU 2015 sphere, R = 1,737,400 m), `Mars` (IAU 2015 ellipsoid, a = 3,396,190 m, b = 3,376,200 m), and `CustomBody`.
- Projected Equirectangular GeoTIFFs automatically construct a `CustomBody` from embedded GeoKeys (`GeogSemiMajorAxisGeoKey`, `GeogSemiMinorAxisGeoKey`, `GeogInvFlatteningGeoKey`), falling back to `--body` only when absent.

## Architecture & Internals

<details>
<summary>Module layout</summary>

- `src/core/`: pluggable reference bodies ([`body.rs`](src/core/body.rs)), tile projections ([`projection.rs`](src/core/projection.rs)), HEALPix math ([`hpx.rs`](src/core/hpx.rs)), and PMTiles bundle / XYZ writer ([`bundle.rs`](src/core/bundle.rs)).
- `src/vector/`: geometry, clipping & Y-band `RingIndex` ([`geom.rs`](src/vector/geom.rs)), face projection ([`project.rs`](src/vector/project.rs)), schema trait ([`schema.rs`](src/vector/schema.rs)) and implementations (`src/vector/schemas/`), line/polygon merging ([`linemerge.rs`](src/vector/linemerge.rs), [`polymerge.rs`](src/vector/polymerge.rs)), properties ([`props.rs`](src/vector/props.rs)), tiling & MLT encoding ([`tiler.rs`](src/vector/tiler.rs)), compact disk spill ([`spill.rs`](src/vector/spill.rs)), and input sources (`src/vector/sources/`: OSM PBF, delta-compressed `NodeStore`, disk-backed `MemberStore`/`CoastStore`, GeoJSON, Overture Maps, Natural Earth, GeoPackage, QRank).
- `src/raster/`: pure-Rust raster pipeline (no GDAL dependency): body-agnostic grids & nodata-safe resampling ([`grid.rs`](src/raster/grid.rs)), planetary & Earth GeoTIFF reader ([`geotiff.rs`](src/raster/geotiff.rs)), PNG/WebP/JPEG and Mapterhorn Terrarium lossless WebP/PNG DEM encoders ([`encode.rs`](src/raster/encode.rs)), and inverse-projection warp + 2×2 pyramid builder ([`tiler.rs`](src/raster/tiler.rs)).

</details>

<details>
<summary>How the vector and raster pipelines work</summary>

### Vector pipeline
1. **Two-pass overlapped PBF ingest**: Pass 1 binary-searches PBF blob headers to jump straight to relations. Pass 2 streams nodes into a compact disk `NodeStore` (8×64-ID bitmap chunks per ~2-4 KB page with ZigZag varint delta coordinates, ~4.9 B/node = 51 GB for Planet, mmap with `MADV_RANDOM`) while cutting ways in parallel. Relation member ways and coastlines spill to disk as `[i32; 2]`.
2. **Multipolygon & coastline assembly**: Relations are assembled in bounded chunks with `group_rings` and a shared Y-band `RingIndex`; land and ocean polygons are built from `natural=coastline` with parallel hole assignment (no external water polygons file required for Shortbread).
3. **Project, clip, and spill**: Geometries are projected via `TileProjection`, simplified (0.5 px on a 4096 grid), subdivided along tile edges via Sutherland-Hodgman, and spilled into compact `i16` tile-aligned bucket files (`block_bits = 5` by default).
4. **Encode & archive**: Buckets are read back biggest-first in parallel, schema post-processing runs per tile, features are encoded to MLT with [mlt-core](https://crates.io/crates/mlt-core) (`FastEncoding`), gzipped with [libdeflate](https://crates.io/crates/libdeflater), and written to clustered PMTiles via [pmtiles](https://crates.io/crates/pmtiles).

### Raster pipeline (Imagery / DEM)
1. **GeoTIFF / COG ingest**: Reads one or more GeoTIFFs in parallel — geographic (`EPSG:4326`), projected Equirectangular (`CT_Equirectangular` with planetary `ReferenceBody` and `[180..360]` eastern-hemisphere normalization), or projected Web Mercator (`EPSG:3857`), with U8/U16/Float32 RGB(A), `GDAL_NODATA` alpha handling, and automatic local COG internal overview IFD selection for `--max-zoom`. Large imagery inputs (> 2 GiB uncompressed RGBA or `--spill-memory SIZE`) automatically switch to bounded-memory on-demand chunk decoding (`TiledGeoTiff`) with single-flight deduplication and an LRU cache.
2. **Warp & bounded-memory quadtree pyramid**: Prunes tiles top-down in the chosen `TileProjection`, selects overlapping mosaic panels once per tile, precomputes per-column/per-row Web Mercator transforms, fetches GeoTIFF chunks once per tile without per-pixel locking, and renders imagery depth-first in bounded quadtree subtrees (alpha-weighted 2×2 box filter with a shift-only fast path for opaque tiles; valid-only mean for DEM).
3. **Encode & archive**: Detects uniform imagery tiles before encoding (`Arc<[u8]>` cache + scratch dedup), encodes opaque tiles as compact RGB8 (lossy WebP with `--quality` / `--webp-method`, `--lossless` WebP, PNG, JPEG, or Mapterhorn 512×512 Terrarium lossless WebP for DEM), and writes clustered, `go-pmtiles verify`-compliant PMTiles archives (with optional `--center lon,lat[,zoom]`).

</details>

<details>
<summary>Tests, profiling & known limitations</summary>

```sh
cargo test                     # unit and integration tests (vector, raster, body, gpkg, linemerge, polymerge, spill)
cargo bench --bench pipeline   # micro-benchmarks for projection, clipping, MLT, and gzip
./target/release/cosmotiler vector input.osm.pbf out/test.pmtiles --profile
```

### Not yet
- Label grids that span tiles (labels near tile edges are ranked per tile, within the tile's buffer).
- An area covering an entire face with no rings passing through that face.
- Unbounded extracts whose coastlines end inside the data box (extract with `osmium extract --set-bounds` so coastlines are clipped cleanly).
- Projected CRS GeoTIFFs other than Equirectangular and EPSG:3857 (e.g. Polar Stereographic, UTM), remote HTTP range COG reading, and bounded-memory streaming for DEM.
- Shortbread TODO items also omitted by Planetiler's profile (z-order, disputed boundaries from relations).

</details>

## License

Apache License 2.0 (`LICENSE`), copyright 2026 yuiseki.

`tests/fixtures/face-xy.json` was computed with the HEALPix code of the EqualTiles repository
(MIT, Kenji Yoshida).
