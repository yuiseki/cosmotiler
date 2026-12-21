# Cosmotiler

**Cosmotiler** is a cosmic-scale vector (**[MapLibre Tile (MLT)](https://github.com/maplibre/maplibre-tile-spec)**) and raster map tile builder in Rust, designed for high performance across arbitrary tile projections. Tile projections (`TileProjection`), reference celestial bodies / ellipsoids (`ReferenceBody`), and vector schemas (`Schema`) are all pluggable traits.

- **Vector (MLT)**: OpenStreetMap `.osm.pbf` and GeoJSON / GeoJSONSeq → MLT + gzip PMTiles (`shortbread`, `openmaptiles`, `protomaps`, `equaltiles`)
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

Same input PBF, same thread count, same memory cap, and `--tile-format=mlt` on Planetiler (its `shortbread` profile), the same water polygons on both (`--water-polygons` on Cosmotiler). Kanto and Japan: Geofabrik 2026-04-23, 8 threads, 8 GB cap. Planet: 16 threads, 48 GB cap:

| Dataset | Cosmotiler | Planetiler | Speedup | Output |
|---|---|---|---|---|
| **Kanto** (464 MB PBF, 58M nodes) | **16.6 s** | 48.5 s | **2.92x faster** | 209 MB / 205 MB |
| **Japan** (2.4 GB PBF, 305M nodes) | **1 min 14 s** | 3 min 34 s | **2.90x faster** | 1.25 GB / 1.19 GB |
| **Planet** (89 GB PBF, 10.8B nodes) | **1 h 08 min 13 s** | 1 h 59 min 27 s | **1.75x faster** | 64.2 GB / 61.3 GB |

<details>
<summary>Detailed comparison (CPU time, archive stage, tile counts & hardware caps)</summary>

| Dataset | Threads / RAM cap | Cosmotiler CPU | Planetiler CPU | CPU Efficiency | Tile counts (Cosmotiler / Planetiler) |
|---|---|---|---|---|---|
| **Kanto** | 8t / 8 GB | **1 min 23 s** | 5 min 42 s | **4.14x less CPU** | 1.23M / 1.23M tiles |
| **Japan** | 8t / 8 GB | **6 min 54 s** | 26 min 09 s | **3.79x less CPU** | 2.47M / 2.47M tiles |
| **Planet** | 16t / 48 GB | **8 h 41 min** | 30 h 08 min | **3.47x less CPU** | 269.7M / 270.2M tiles |

- On Planet, Cosmotiler's tile encoding and PMTiles archive writing finished in **21 min 11 s** vs Planetiler's **48 min 24 s** (**2.28x faster**).
- Kanto, Japan and Planet at `89c1b9b`. Planet: `planet-260831.osm.pbf` read from an HDD, 45.4 GiB peak RSS, 269,748,715 addressed tiles, 64,205,893,245 bytes; reading and cutting took 47 min 01 s, tiles and the archive 21 min 11 s (84.5% pre-MLT cache hits, 84.7% scratch dedup hits).
- 269,746,233 tiles are in both. Planetiler writes 426,450 tiles that Cosmotiler does not, from zoom 4 on: small `water_polygons` far out in the Southern Ocean and in Antarctica that Cosmotiler leaves out. Cosmotiler's earlier runs left them out too; they are yet to be looked into.

</details>

### Vector: Cosmotiler vs Planetiler 0.12.0 (OpenMapTiles, MLT, Web Mercator z0-14)

Same input PBF, same thread count, same memory cap, and `--tile-format=mlt` on Planetiler (with its lake centerlines, water polygons, and Natural Earth; Cosmotiler reads the same three: `--lake-centerlines`, `--water-polygons`, `--natural-earth`). Kanto and Japan: Geofabrik 2026-04-23, 8 threads, 8 GB cap. Planet: 16 threads, 48 GB cap:

| Dataset | Cosmotiler | Planetiler | Speedup | Output |
|---|---|---|---|---|
| **Kanto** (464 MB PBF, 58M nodes) | **25.1 s** | 1 min 41 s | **4.0x faster** | 240 MB / 247 MB |
| **Japan** (2.4 GB PBF, 305M nodes) | **1 min 44 s** | 7 min 17 s | **4.2x faster** | 1.38 GB / 1.39 GB |
| **Planet** (89 GB PBF, 10.8B nodes) | **1 h 31 min 38 s** | 3 h 12 min 44 s | **2.10x faster** | 74.6 GB / 75.2 GB |

> [!NOTE]
> Cosmotiler's OpenMapTiles output is **close to Planetiler's, not identical**. It merges lines and polygons as Planetiler's profile does. On Japan, [vt-optimizer](https://github.com/unvt/vt-optimizer-rs)'s `compare --include-layer-list --parts --length --in-tile-only` finds, against Planetiler's: `water_name` with the same 17,350 parts (large lakes and bays are labelled along the lake centerlines, `--lake-centerlines`); `landcover` 1.00x of the parts (overlapping polygons merged at zooms 7-13, wood by its number of points; 0.95-0.98x at zooms 7-9); `transportation_name` 0.99x of the parts and 1.00x of the line length (1.01-1.04x of the parts at each of zooms 6-11). The other layers come within 0.97-1.03x of the parts, and the line layers within 1.00-1.01x of the length, except `waterway` (0.90x of the parts at 1.00x of the length: rivers are not yet merged by their relations at zooms 6-8).
> What is left in `transportation_name` (0.98x at zoom 14) is on Planetiler's side: where a road is in two route relations of the same network and `ref`, which of the two becomes `route_1_*` changes from way to way in Planetiler's output (its multimap gives a way's relations starting from where a binary search lands), so it merges fewer lines there. Cosmotiler keeps the order of the relations' ids.
> At `04e22a6`. On Planet (`planet-260831.osm.pbf`, 45.3 GiB peak RSS), Cosmotiler addresses 275,898,941 tiles and Planetiler 275,947,507; 275,892,616 are in both.
> Each layer is written with Planetiler's buffer around the tile (`buffer_size`: 64 px for `poi`, 256 px for `place` and `water_name`). With it, [vt-optimizer](https://github.com/unvt/vt-optimizer-rs)'s `compare --include-layer-list` finds the z14 vertices of `poi`, `place`, `housenumber` and `aerodrome_label` on Kanto within 0.98-1.01x of Planetiler's; without it, `poi` had 0.44x.

### Raster: Earth, Moon, and Mars (16 threads, WebP, 256×256, bilinear)

| Body / Dataset | Resolution | Projection / Zoom | Tiles | Output | Time | Peak RSS |
|---|---|---|---|---|---|---|
| **Earth**: NASA Blue Marble 500m (8 GeoTIFFs) | 3.73 Gpx (86,400 × 43,200) | Web Mercator z0-6 | 5,461 | 282 MB | **34.5 s** (30.8 s decode, 2.5 s tile) | 20.5 GB |
| **Moon**: NASA LRO LROC WAC Hapke 400m (8 GeoTIFFs) | 291 Mpx (8 × 6,841 × 5,321) | Web Mercator z0-6 | 3,109 | 275 MB | **1.77 s** (0.30 s decode, 1.46 s tile) | 2.4 GB |
| **Moon**: NASA LRO LROC WAC Hapke 400m (8 GeoTIFFs) | 291 Mpx (8 × 6,841 × 5,321) | HEALPix Norder 0-5 | 15,612 | 1.12 GB | **7.98 s** (0.29 s decode, 7.59 s tile) | 5.0 GB |
| **Mars**: ESA/DLR HRSC Global Color (Float32 RGB) | 56.9 Mpx (10,670 × 5,335) | Web Mercator z0-6 | 5,461 | 130 MB | **2.97 s** (0.79 s decode, 2.18 s tile) | 1.7 GB |
| **Mars**: ESA/DLR HRSC Global Color (Float32 RGB) | 56.9 Mpx (10,670 × 5,335) | HEALPix Norder 0-5 | 16,380 | 390 MB | **7.50 s** (0.78 s decode, 6.70 s tile) | 4.1 GB |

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

# Vector with OpenMapTiles or Protomaps external sources
./target/release/cosmotiler vector monaco.osm.pbf out/monaco.pmtiles --schema openmaptiles --natural-earth DIR --water-polygons water_polygons.parquet --lake-centerlines lake_centerline.parquet --min-zoom 0
./target/release/cosmotiler vector monaco.osm.pbf out/monaco.pmtiles --schema protomaps --natural-earth natural_earth_vector.gpkg.zip --landcover daylight-landcover.gpkg --qrank qrank.csv.gz --min-zoom 0 --max-zoom 15

# Vector (HEALPix multi-face bundle)
./target/release/cosmotiler vector monaco.osm.pbf out/monaco --projection healpix [--latitude authalic|geodetic] [--ellipsoid wgs84|grs80] [--min-zoom 4] [--max-zoom 14]

# Imagery (single or multi-file GeoTIFF mosaic: Earth, Moon, Mars, etc.)
./target/release/cosmotiler imagery earth_*.tif out/earth.pmtiles [--projection mercator|healpix] [--latitude authalic|geodetic] [--ellipsoid wgs84|grs80] [--min-zoom 0] [--max-zoom 6] [--format webp]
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
- **`--cache DIR`**: Scratch directory for disk-backed stores (use a fast SSD; default `$XDG_CACHE_HOME/cosmotiler` or `~/.cache/cosmotiler`).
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
| `openmaptiles` | `src/vector/schemas/openmaptiles/` | 16 | Planetiler's tiles of the same extract (`examples/layer_stats.rs`) |
| `protomaps` | `src/vector/schemas/protomaps/` | 10 | Protomaps 4.15.2 test cases (`tests/protomaps.rs`) and Planetiler profile output |
| `equaltiles` | `src/vector/schemas/equaltiles.rs` | 5 | Unit tests (`earth`, `landuse`, `water`, `roads`, `places`) |

<details>
<summary>Schema details (OpenMapTiles & Protomaps sources and post-processing)</summary>

- **OpenMapTiles**: Draws zooms 0-5 from Natural Earth (`--natural-earth DIR` with the 22 `ne_*.zip` files, read directly in pure Rust; `--natural-earth none` skips it) and ranks countries, states, and cities. Only records overlapping the PBF header bounds are read. Lines and polygons are merged as in Planetiler's profile (`postProcess` of each layer), `water_name` follows lake centerlines with `--lake-centerlines`, and motorway junctions are in `transportation_name`. Close to Planetiler's OpenMapTiles output, not identical: rivers are not yet merged by their relations at zooms 6-8 (see the benchmark note above).
- **Protomaps**: Port of `protomaps/basemaps` 4.15.2 (BSD-3-Clause). Reads `--natural-earth natural_earth_vector.gpkg[.zip]`, `--landcover daylight-landcover.gpkg`, and `--qrank qrank.csv.gz` via Cosmotiler's pure-Rust GeoPackage reader (`src/vector/sources/gpkg.rs`); pass `none` to omit any source. Post-processing includes `LoopLineMerger` (`linemerge.rs`), `LinkSimplify` (drops off-ramps below z12), and `mergeNearbyPolygons` via `i_overlay` (`polymerge.rs`). Against Planetiler's Protomaps output on Monaco and Lake Superior, every layer is within 0.99-1.03x of the reference counts (remaining differences are mostly due to missing tile buffers; Overture Maps, Devanagari `pgf:` encodings, and `ref:*` place attributes are not implemented yet).
- **Inspection tool**: `cargo run --release --example layer_stats -- <a.pmtiles> <b.pmtiles> [--length]` compares MLT and MVT archives by layer, zoom, and class.

</details>

### Projections (`src/core/projection.rs`)

- **`WebMercator`** (default, `--projection mercator`): Single face (`z/x/y` XYZ archive, latitude clamped to ±85.0511°, antimeridian cutting), writing one `.pmtiles` file.
- **EqualTiles** (`--projection healpix [--latitude authalic|geodetic] [--ellipsoid wgs84|grs80]`, experimental): 12 equal-area HEALPix faces (`level = Norder`), writing `face{f}.pmtiles` + `index.json` following the [EqualTiles](https://equaltiles.org) `SPEC.md`, which may change from week to week. Cosmotiler follows its revision of 2026-12-20 ([e20f792](https://github.com/kenjiyoshidahome2026-bit/equaltiles/commit/e20f792)).
  - By default (`HealpixAuthalic`, "EqualTiles A") tiles are cut by **authalic latitude** on WGS84 (`--ellipsoid grs80` for GRS80), so that a level's tiles have equal areas on the ellipsoid and not only on the sphere. Features stay in geodetic longitude and latitude; the authalic latitude (up to 0.128° below geodetic) only places tile edges and coordinates inside tiles. `index.json` and each face's `healpix` metadata say `"lat": "authalic"` and `"ellipsoid": "WGS84"` (or `"GRS80"`), as `SPEC.md` section 7 names them. GRS80 and WGS84 give the same tile edges within 0.1 mm.
  - `--latitude geodetic` (`Healpix`, "EqualTiles G") cuts by geodetic latitude, as bundles made before 2026-12-08 are, and writes neither key, which `SPEC.md` reads as geodetic. Maps of other bodies (`--body moon|mars`, or a GeoTIFF whose ellipsoid is not the Earth's) are cut by their own latitude this way, and refuse `--latitude authalic`.
  - [maplibre-gl-equaltiles](https://github.com/yuiseki/maplibre-gl-equaltiles) (24e2fcc) reads every bundle as geodetic, so it draws EqualTiles A up to about 14 km off; use `--latitude geodetic` to view bundles there until it reads `lat`.
- HEALPix tiles have no buffer: `SPEC.md` section 5 cuts geometry exactly at the tile edge. A schema's buffer around tiles (OpenMapTiles') applies to Web Mercator only.

### Reference Bodies (`src/core/body.rs`)

- Earth (`Wgs84`, and `Grs80`: a = 6,378,137 m, 1/f = 298.257222101, the ellipsoid of JGD2011, ETRS89, NAD83 and GDA2020) is not a hardcoded primitive; it implements `ReferenceBody` (with geodetic, planetocentric and authalic latitudes) alongside `Moon` (IAU 2015 sphere, R = 1,737,400 m), `Mars` (IAU 2015 ellipsoid, a = 3,396,190 m, b = 3,376,200 m), and `CustomBody`.
- Projected Equirectangular GeoTIFFs automatically construct a `CustomBody` from embedded GeoKeys (`GeogSemiMajorAxisGeoKey`, `GeogSemiMinorAxisGeoKey`, `GeogInvFlatteningGeoKey`), falling back to `--body` only when absent.

## Architecture & Internals

<details>
<summary>Module layout</summary>

- `src/core/`: pluggable reference bodies ([`body.rs`](src/core/body.rs)), tile projections ([`projection.rs`](src/core/projection.rs)), HEALPix math ([`hpx.rs`](src/core/hpx.rs)), and PMTiles bundle / XYZ writer ([`bundle.rs`](src/core/bundle.rs)).
- `src/vector/`: geometry, clipping & Y-band `RingIndex` ([`geom.rs`](src/vector/geom.rs)), face projection ([`project.rs`](src/vector/project.rs)), schema trait ([`schema.rs`](src/vector/schema.rs)) and implementations (`src/vector/schemas/`), line/polygon merging ([`linemerge.rs`](src/vector/linemerge.rs), [`polymerge.rs`](src/vector/polymerge.rs)), properties ([`props.rs`](src/vector/props.rs)), tiling & MLT encoding ([`tiler.rs`](src/vector/tiler.rs)), compact disk spill ([`spill.rs`](src/vector/spill.rs)), and input sources (`src/vector/sources/`: OSM PBF, delta-compressed `NodeStore`, disk-backed `MemberStore`/`CoastStore`, GeoJSON, Natural Earth, GeoPackage, QRank).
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
1. Read one or more GeoTIFFs in parallel (geographic or projected `CT_Equirectangular` with planetary `ReferenceBody`, `[180..360]` eastern-hemisphere normalization, U8/U16/Float32 RGB, and `GDAL_NODATA` alpha handling).
2. Prune tiles top-down from zoom 0 to `max-zoom` in the chosen `TileProjection`, inverse-project each pixel via `to_lon_lat`, and sample in parallel (bilinear or nearest, nodata-safe).
3. Downsample 2×2 pyramids from `max-zoom - 1` to `min-zoom` (alpha-weighted for imagery, valid-only mean for DEM), encode (PNG/WebP/JPEG or Mapterhorn 512×512 Terrarium lossless WebP), and write clustered PMTiles.

</details>

<details>
<summary>Tests, profiling & known limitations</summary>

```sh
cargo test                     # unit and integration tests (vector, raster, body, gpkg, linemerge, polymerge, spill)
cargo bench --bench pipeline   # micro-benchmarks for projection, clipping, MLT, and gzip
./target/release/cosmotiler vector input.osm.pbf out/test.pmtiles --profile
```

### Not yet
- Tile buffers (labels near tile edges are ranked per tile; polygon slivers/links crossing tile edges are not buffered).
- An area covering an entire face with no rings passing through that face.
- Unbounded extracts whose coastlines end inside the data box (extract with `osmium extract --set-bounds` so coastlines are clipped cleanly).
- Projected CRS GeoTIFFs other than Equirectangular (e.g. Polar Stereographic, UTM) and out-of-core COG decoding.
- Shortbread TODO items also omitted by Planetiler's profile (z-order, disputed boundaries from relations).

</details>

## License

Apache License 2.0 (`LICENSE`), copyright 2026 yuiseki.

`tests/fixtures/face-xy.json` was computed with the HEALPix code of the EqualTiles repository
(MIT, Kenji Yoshida).
