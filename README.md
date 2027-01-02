# Cosmotiler

**Cosmotiler** is a cosmic-scale vector (**[MapLibre Tile (MLT)](https://github.com/maplibre/maplibre-tile-spec)**) and raster map tile builder in Rust, designed for high performance across arbitrary tile projections. Tile projections (`TileProjection`), reference celestial bodies / ellipsoids (`ReferenceBody`), and vector schemas (`Schema`) are all pluggable traits.

Vector tiles are made not only from **OpenStreetMap** but also from **[Overture Maps](https://overturemaps.org/)**: the same `protomaps` basemap schema draws either one, and the `overture` schema keeps every column of Overture's own types.

- **Vector (MLT)**: OpenStreetMap `.osm.pbf`, Overture Maps GeoParquet, and GeoJSON / GeoJSONSeq → MLT + gzip PMTiles (`shortbread`, `openmaptiles`, `protomaps`, `equaltiles`, `overture`)
- **Imagery**: Geographic / planetographic and projected Equirectangular GeoTIFFs (single file or mosaic; U8 / U16 / Float32 gray or RGB with opacity, internal masks, palettes, YCbCr JPEG, bands stored together or apart) on any `ReferenceBody` → PNG / WebP / JPEG PMTiles
- **DEM**: Single-band GeoTIFFs on any `ReferenceBody` → **[Mapterhorn](https://mapterhorn.com/)-compatible Terrain-RGB lossless WebP (Terrarium, 512×512 default)** PMTiles (PNG and Mapbox Terrain-RGB also supported), or EqualTiles' own `hpxd` elevation tiles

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
| **Planet** (89 GB PBF, 10.8B nodes) | **38 min 00 s** | 1 h 58 min 26 s | **3.12x faster** | 65.4 GB / 70.2 GB |

<details>
<summary>Detailed comparison (CPU time, tile counts & hardware caps)</summary>

| Dataset | Threads / RAM cap | Cosmotiler CPU | Planetiler CPU | CPU Efficiency | Tile counts (Cosmotiler / Planetiler) |
|---|---|---|---|---|---|
| **Kanto** | 8t / 8 GB | **1 min 20 s** | 5 min 22 s | **4.03x less CPU** | 1,230,147 / 1,230,153 tiles |
| **Japan** | 8t / 8 GB | **7 min 21 s** | 24 min 05 s | **3.27x less CPU** | 2,470,228 / 2,470,229 tiles |
| **Planet** | 16t / 48 GB | **6 h 44 min** | 29 h 10 min | **4.33x less CPU** | 270,061,679 / 270,063,238 tiles |

- Kanto and Japan at `6d329a4`: 3.32 GiB and 4.54 GiB peak RSS. Planet at `6efe918` without transparent huge pages (`MIMALLOC_ALLOW_THP=0`, the default on Linux since `04ed877`): 43.00 GiB.
- Planet (`planet-260831.osm.pbf` read from an HDD): 65,355,276,812 bytes; reading and cutting took 26 min 10 s, tiles and the archive 11 min 50 s (Planetiler's archive stage: 38 min 01 s).
- On Planet at `6d329a4`, 270,060,950 tiles are in both; Planetiler alone writes 2,288 and Cosmotiler alone 689. (The 426,450 tiles once missing in the Southern Ocean and Antarctica were polygons under 2 by 2 pixels that Cosmotiler left out below the highest zoom; the minimum is now Planetiler's pixel square.)

</details>

> [!NOTE]
> Close to Planetiler's output, not identical. On Japan, [vt-optimizer](https://github.com/unvt/vt-optimizer-rs)'s `compare --include-layer-list --parts --length --in-tile-only` finds every layer within 0.98-1.01x of the features, but for `ocean` (0.95x, written as one feature a tile), and every line layer at 1.00x of the length.
> Kanto and Japan above are from before features of the same attributes were kept apart as Planetiler keeps them; Japan is now 1.44 GB. `--join-features` still writes them as one.

### Vector: Cosmotiler vs Planetiler 0.12.0 (OpenMapTiles, MLT, Web Mercator z0-14)

Same input PBF, same thread count, same memory cap, and `--tile-format=mlt` on Planetiler (with its lake centerlines, water polygons, and Natural Earth; Cosmotiler reads the same three: `--lake-centerlines`, `--water-polygons`, `--natural-earth`). Kanto and Japan: Geofabrik 2026-04-23, 8 threads, 8 GB cap. Planet: 16 threads, 48 GB cap:

| Dataset | Cosmotiler | Planetiler | Speedup | Output |
|---|---|---|---|---|
| **Kanto** (464 MB PBF, 58M nodes) | **17.5 s** | 1 min 41 s | **5.76x faster** | 240 MB / 247 MB |
| **Japan** (2.4 GB PBF, 305M nodes) | **1 min 24 s** | 7 min 17 s | **5.18x faster** | 1.38 GB / 1.39 GB |
| **Planet** (89 GB PBF, 10.8B nodes) | **51 min 09 s** | 3 h 12 min 44 s | **3.77x faster** | 71.2 GB / 75.2 GB |

> [!NOTE]
> Close to Planetiler's output, not identical. On Japan, [vt-optimizer](https://github.com/unvt/vt-optimizer-rs)'s `compare --include-layer-list --parts --length --in-tile-only` finds every layer within 0.96-1.02x of the features and 0.98-1.05x of the parts, and the line layers at 1.00x of the length, except the features of `housenumber` (1.86x: Planetiler writes the same number at many points of a tile as one). Rivers are not yet merged by their relations at zooms 6-8.
> Kanto and Japan above are from before features were kept apart as the profile keeps them and small buildings were merged at zoom 13; with those enabled, Japan (`japan-260831.osm.pbf`, 2.7 GB, 318M nodes, 8 threads, 8 GB cap) runs in **2 min 13 s** (14 min 16 s CPU, 6.35 GiB peak RSS, 1.51 GB / 5,813,027 tiles at `b64cfeb`).
> On Planet (at `6efe918` without transparent huge pages, `MIMALLOC_ALLOW_THP=0`, the default on Linux since `04ed877`; 44.68 GiB peak RSS, 9 h 15 min CPU), Cosmotiler writes 275,908,963 tiles (71.2 GB) vs Planetiler's 275,947,507 tiles (75.2 GB).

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
> Close to Planetiler's output, not identical. On Japan, [vt-optimizer](https://github.com/unvt/vt-optimizer-rs)'s `compare --include-layer-list --parts --length --in-tile-only` finds every layer within 0.999-1.001x of the features, 0.998-1.017x of the parts, and 1.000-1.002x of the line length, and both archives hold the same tiles.
> The times and sizes above are from before features of the same attributes were kept apart as the profile keeps them; Japan is now 2.21 GB.
> Not implemented: `pgf:` encodings of Devanagari names, `ref:*` attributes of places.

### Vector: Cosmotiler vs Planetiler (Overture Maps, Protomaps basemap, MLT, Web Mercator z0-15)

Overture Maps 2026-12-16.0 in place of OpenStreetMap: the same 43 GeoParquet files (14 GB, 103 million rows, downloaded beforehand), Natural Earth, and QRank for both; `--tile-format=mlt` on the `protomaps/basemaps` profile (Planetiler 0.10.2, `--overture`, `-Xmx10g`), whose Overture support is experimental. 4 threads, 16 GB cap, one run each:

| Dataset | Cosmotiler | Planetiler | Speedup | Output |
|---|---|---|---|---|
| **Japan and Korea** (box 122.9,24.0,146.0,45.6) | **5 min 50 s** | 29 min 25 s | **5.04x faster** | 3.47 GB / 4.39 GB |

<details>
<summary>Detailed comparison (CPU time, tile counts & contents)</summary>

- CPU time: 17 min 55 s vs 1 h 48 min 59 s (**6.08x less CPU**). Tiles: 6,803,487 in both. Cosmotiler: 3.78 GiB peak RSS, 12 GB spilled (reading the 14 GB GeoParquet input from an HDD with `--cache` on an NVMe SSD).
- Zoom 15, parts inside the tiles: buildings 72,655,400 / 72,656,157, roads 13,149,205 / 13,150,010, land use 5,240,180 / 5,240,861, water 5,536,115 / 5,536,217.
- POIs: the same number at every zoom, with the same count of every kind and name (3,759,202 at zoom 15).
- From zoom 10, road lengths are within 0.7% and the areas of land, water, and land use within 0.1%. Buildings cover the same to 0.6% at zooms 11-14.
- Below zoom 10 Cosmotiler's roads are longer (1.03x at zoom 9, 1.67x at zoom 3): the profile parts them by name and drops the pieces that are too short.
- Cosmotiler adds boundaries from zoom 6, and countries, regions, villages, and hamlets.

</details>

> [!NOTE]
> The time and size above are from before features of the same attributes were kept apart as the profile keeps them. The archive is now 3.49 GB, with 72,953,045 features in `buildings` where Planetiler's has 72,855,095 (it leaves out the parts of buildings), and has the layers and labels listed above that the profile leaves out.

### Raster (Web Mercator): Cosmotiler vs GDAL 3.9.2 (WebP q=82, 256×256, z0-6)

Same inputs, thread count, memory cap, tile size, resampling (`bilinear`), and output format (`256×256` WebP quality 82, verified with `go-pmtiles verify`), reproduced by [`scripts/bench_raster.sh`](scripts/bench_raster.sh). All runs: 8 threads, 8 GB RAM cap (`systemd-run -p MemoryMax=8G -p MemorySwapMax=0 -p CPUQuota=800%`). GDAL pipeline: `gdalbuildvrt` → `gdalwarp -t_srs EPSG:3857 -ts 16384 16384` → `gdal_translate -of MBTILES` → `gdaladdo` → `pmtiles convert`:

| Dataset | Cosmotiler | GDAL 3.9.2 + pmtiles | Speedup | Output |
|---|---|---|---|---|
| **Earth**: NASA Blue Marble 500 m (3.73 Gpx, 8 GeoTIFFs) | **6.87 s** | 1 min 27 s | **12.6x faster** | 23.6 MB / 79.0 MB |
| **Earth**: NASA Blue Marble 2 km (14.6 Mpx, 1 GeoTIFF) | **3.39 s** | 38.2 s | **11.3x faster** | 10.7 MB / 63.7 MB |
| **Moon**: NASA LRO LROC WAC 400 m (291 Mpx, 8 GeoTIFFs) | **3.20 s** | 22.7 s | **7.1x faster** | 35.7 MB / 51.4 MB |
| **Mars**: ESA/DLR HRSC Global Color (56.9 Mpx, Float32 RGB) | **9.06 s** | 1 min 01 s | **6.7x faster** | 4.5 MB / 39.7 MB |

<details>
<summary>Detailed comparison (CPU time, peak RSS, tile counts & bounded-memory mode)</summary>

| Dataset | Threads / RAM cap | Cosmotiler CPU | GDAL CPU | Peak RSS (Cosmotiler / GDAL) | Tile counts (Cosmotiler / GDAL) |
|---|---|---|---|---|---|
| **Earth** (BMNG 500 m, 8 panels, streaming) | 8t / 8 GB | **46.0 s** | 2 min 24 s | 2.16 GiB / 780 MiB | 5,461 / 5,461 tiles |
| **Earth** (BMNG 2 km) | 8t / 8 GB | **22.6 s** | 58.0 s | **188 MiB** / 667 MiB | 5,461 / 5,461 tiles |
| **Moon** (WAC 400 m, 8 panels) | 8t / 8 GB | **20.1 s** | 46.2 s | 1.98 GiB / 765 MiB | 3,109 / 1,595\* tiles |
| **Mars** (HRSC Float32 RGB) | 8t / 8 GB | **22.2 s** | 59.3 s | 892 MiB / 686 MiB | 5,461 / 5,461 tiles |

- Measured at `78d76a7` with `cosmotiler imagery ... --projection mercator --min-zoom 0 --max-zoom 6 --tile-size 256 --format webp --quality 82 --webp-method 2 --resampling bilinear`.
- \*Moon PDS panels span `[180..360]` eastern longitude; Cosmotiler normalizes them into `[-180..0]` automatically (writing all 3,109 global tiles), whereas `gdalwarp` without manual longitude wrapping drops the eastern hemisphere (1,595 tiles).
- **Bounded-memory mode (`--spill-memory`)**: Inputs whose uncompressed RGBA exceeds 2 GiB (or any run given `--spill-memory SIZE`) stream GeoTIFF chunks through an LRU cache and depth-first quadtree pyramid instead of decoding whole files into RAM (e.g. 8-panel Moon WAC at 512×512 q=82 m=2, 4t / 8 GB cap: **24.8 s** at **448 MiB** peak RSS; in-memory: **15.6 s** at 1.54 GiB).
- **CRS & COG support**: Geographic (`EPSG:4326`), Projected Equirectangular (`CT_Equirectangular = 17` on Earth, Moon, Mars, or embedded GeoKey ellipsoids), and Projected Web Mercator (`EPSG:3857` / `CT_Mercator = 7`, sampled directly without `3857 -> lon/lat -> 3857` round-trips), and Transverse Mercator (`CT_TransverseMercator = 1`: UTM on WGS84, NAD83, ETRS89, GDA, SIRGAS 2000, and JGD; Japan's plane rectangular systems; NZTM; or by its parameters) and Polar Stereographic (`EPSG:3031`, `3413`, ..., or `15`), the 279 EPSG codes within 0.1 mm of PROJ ([`crs.rs`](src/raster/crs.rs)), with automatic local COG internal overview IFD selection for `--max-zoom`.

</details>

### Raster (HEALPix / EqualTiles): Cosmotiler (WebP q=82, 256×256, Norder 0-5)

Same three datasets, same 8 threads / 8 GB cap, same `256×256` WebP quality 82 and bilinear resampling, written as 12 equal-area HEALPix faces (`face0.pmtiles`–`face11.pmtiles` + `index.json`, reproduced by [`scripts/bench_raster.sh`](scripts/bench_raster.sh)):

| Dataset | Faces / Tiles | Time | CPU | Peak RSS | Output |
|---|---|---|---|---|---|
| **Earth**: NASA Blue Marble 500 m (3.73 Gpx, 8 GeoTIFFs, streaming) | 12 faces / 16,380 tiles | **51.9 s** | 6 min 19 s | 2.24 GiB | 56.7 MB |
| **Earth**: NASA Blue Marble 2 km (14.6 Mpx, 1 GeoTIFF) | 12 faces / 16,380 tiles | **28.5 s** | 3 min 32 s | 242 MiB | 22.7 MB |
| **Moon**: NASA LRO LROC WAC 400 m (291 Mpx, 8 GeoTIFFs) | 12 faces / 15,612 tiles | **15.4 s** | 1 min 44 s | 1.73 GiB | 100 MB |
| **Mars**: ESA/DLR HRSC Global Color (56.9 Mpx, Float32 RGB) | 12 faces / 16,380 tiles | **12.7 s** | 1 min 28 s | 890 MiB | 10.9 MB |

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
| Japan (HEALPix by geodetic latitude, EqualTiles z4-12) | 305M / 44M | 219,199 | 896 MB | 48 s | 5.6 GB peak RSS (~1.5 GB anon) |
| US (Web Mercator, EqualTiles z4-12, 16t) | 1.62B / 164M | 281,475 | 2.8 GB | 5 min 34 s | 13.4 GB peak RSS (runs in 16 GB) |
| Planet (HEALPix by geodetic latitude, EqualTiles z4-12, 16t) | 10.8B / 1.21B | 45,246,524 | 47 GB | 2 h 13 min 51 s | 32.8 GB peak RSS (runs in 40 GB) |

</details>

## Quick Start

Tested on Linux (x86-64) and macOS (Apple silicon). A few tiles may differ between the two in the last digit of their rounding.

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
./target/release/cosmotiler vector monaco.osm.pbf out/monaco --projection healpix [--ellipsoid wgs84|grs80] [--min-zoom 4] [--max-zoom 14]

# Vector (one .equat archive, with no intermediate face PMTiles)
./target/release/cosmotiler vector monaco.osm.pbf out/monaco.equat --projection healpix [--ellipsoid wgs84|grs80] [--min-zoom 4] [--max-zoom 14]
# Every second order only (0, 2, ... 10); the catalog says so in "levels": {"step": 2}
./target/release/cosmotiler vector monaco.osm.pbf out/monaco.equat --projection healpix --min-zoom 0 --max-zoom 10 --order-step 2

# Imagery (single or multi-file GeoTIFF mosaic: Geographic, Equirectangular, EPSG:3857, UTM and other Transverse Mercator, or Polar Stereographic)
./target/release/cosmotiler imagery earth_*.tif out/earth.pmtiles [--min-zoom 0] [--max-zoom 6] [--format webp|png|jpg] [--quality 85] [--webp-method 4] [--lossless] [--center lon,lat[,zoom]] [--spill-memory 512M]
./target/release/cosmotiler imagery WAC_HAPKE_3BAND_*.TIF out/moon.pmtiles --min-zoom 0 --max-zoom 6 --format webp
./target/release/cosmotiler imagery hrsc_globalmosaic.rgb.tif out/mars.pmtiles --min-zoom 0 --max-zoom 6 --format webp
# What this build of imagery can do (options and their ranges, formats, resampling, inputs) as JSON, for programs that call it
./target/release/cosmotiler imagery --capabilities-json
# EqualTiles (experimental): a directory of HEALPix faces and index.json
./target/release/cosmotiler imagery earth_*.tif out/earth --projection healpix --min-zoom 0 --max-zoom 6 --format webp

# DEM (Mapterhorn-compatible Terrarium lossless WebP, 512x512 default)
./target/release/cosmotiler dem srtm.tif out/dem.pmtiles [--body earth|moon|mercury|venus|mars] [--min-zoom 0] [--max-zoom 6] [--encoding terrarium|mapbox] [--format webp|png] [--tile-size 512]
# EqualTiles (experimental), as Terrarium images, or as hpxd: heights in steps of 1 m, every second order
./target/release/cosmotiler dem srtm.tif out/dem --projection healpix --min-zoom 0 --max-zoom 6
./target/release/cosmotiler dem srtm.tif out/dem-hpxd --projection healpix --format hpxd --order-step 2 --min-zoom 0 --max-zoom 6
```

<details>
<summary>CLI options, GeoJSON inputs, cache, and spill-memory</summary>

- **Zoom range**: Vector tiles default to `4..=14` (up to `--max-zoom 16`). `--min-order` / `--max-order` are aliases for `--min-zoom` / `--max-zoom`.
- **GeoJSON / GeoJSONSeq**: Inputs ending in `.geojson`, `.geojsonl`, `.ndjson`, or `.json` are read as GeoJSON (`FeatureCollection` / `Feature`) or streaming NDJSON (with optional RFC 8142 `\x1e` prefixes). Properties `layer`, `kind`, `kind_detail`, `class` (with landcover normalization), `name`/`NAME`, `ref`, `min_order`, and `max_order` map into schema layers (override with `--layer` / `--kind`).
- **`--geojson-passthrough`**: With `--projection healpix`, bake Feature records from `.geojsonl` or `.ndjson` without applying a named schema. String `properties.layer` sets the tile layer, with `--layer` or `features` as the fallback. Integer `min_order` and `max_order` restrict the feature to the intersection with the requested tile orders, inclusive. The mode keeps scalar properties and distinct input features. Null values are omitted, and unsupported values or conflicting types in a tile layer produce an error; whole numbers and fractions in one property of a layer are all written as floating-point. A feature that gives `min_order` or `max_order` is in every one of its orders: where it is too small for the grid it becomes a line or square of one unit. One that gives neither is left out below the highest order while under 2x2 pixels. The output is a new directory, or one `.equat` file. The attribute scratch file uses `--cache`.
- **Overture Maps**: A folder is read as Overture Maps, with the `overture` schema unless `--schema protomaps` is given. Give one theme's folder (`overture/theme=buildings`) for that theme alone. One `.parquet` file with a `type` column, as Protomaps' `download-overture.sh` makes, is read too. `overture:2026-12-16.0` or `overture:latest` is a release to download, with `--download` and `--bounds`.
- **`--bounds W,S,E,N`**: For Overture Maps, the box of the map in degrees: only rows and records of Natural Earth that meet it are read, and only tiles that meet it are written (Web Mercator; HEALPix tiles are not left out, so features much larger than the box are cut in full). Without it, Natural Earth is drawn for the whole world.
- **`--cache DIR`**: Scratch directory for disk-backed stores (use a fast SSD; default `$XDG_CACHE_HOME/cosmotiler` or `~/.cache/cosmotiler`).
- **`--download`**: Fetches what the schema reads beside OpenStreetMap (Natural Earth, water polygons, lake centerlines, land cover, QRank) from the addresses Planetiler's profiles use. A file that is already there is used, however old: delete it to get a new one. An interrupted download resumes. An option given by hand, or `none`, comes first: `--download --water-polygons none` skips that 0.8 GB file.
- **`--download` of Overture Maps**: Finds the files of the release that meet `--bounds` in its [STAC](https://stac.overturemaps.org) index and copies only their row groups that do, with HTTP range requests, for the types the schema reads. Monaco takes 155 MB of a release of over 600 GB for `--schema protomaps`. They are kept under `overture/<release>/<bounds>` in `--sources` and used again; the index holds the newest releases only.
- **`--sources DIR`**: Where `--download` keeps the files (default `sources` under `--cache`). The names are Planetiler's, so its own `data/sources` works too.
- **`--spill-memory SIZE`**: Keeps up to `SIZE` (e.g. `40G`) of compact tile pieces in RAM before spilling to bucket files under `--cache`.
- **`--water-polygons FILE.parquet|none`**: Takes the sea from water polygons (Planetiler's `water_polygons.parquet`, made from the whole planet's coastlines) instead of from the extract's coastlines, which cannot say where the sea ends: land beyond an extract but within its header's bounds has no coastline in the file and would be filled with sea. Only row groups that meet the bounds are read (0.07 s for Japan, 1.5 s for the planet).
- **`--lake-centerlines FILE.parquet|none`**: OpenMapTiles only. Labels large lakes and bays along their centerlines (Planetiler's `lake_centerline.parquet`, joined to the waters by their OpenStreetMap id) in `water_name`: a line where the lake is long enough for its name, and the point only below the zoom the line starts at. Without it every water has a point. Only row groups that meet the bounds are read (about 10 ms for Japan).
- **`--join-features`**: Writes the features of a layer with the same attributes in a tile as one. By default only those are merged that the Planetiler profile a schema follows merges, so that a building or a field can be picked out where it can be in Planetiler's tiles; the `equaltiles` schema always joins them.
- **EqualTiles** (`--projection healpix`): `--equaltiles-spec`, `--ellipsoid`, `--latitude`, and for `dem --format hpxd` `--encoding`, `--height-step`, `--tolerance` and `--order-step` are described under [EqualTiles](#equaltiles).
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
- **Protomaps**: Port of `protomaps/basemaps` 4.15.2 (BSD-3-Clause). Reads `--natural-earth natural_earth_vector.gpkg[.zip]`, `--landcover daylight-landcover.gpkg`, and `--qrank qrank.csv.gz` via Cosmotiler's pure-Rust GeoPackage reader (`src/vector/sources/gpkg.rs`); pass `none` to omit any source. With `--water-polygons`, the sea is the planet's and the land is what it leaves of the extract's box (`coast::land_from_water`). Post-processing includes `LoopLineMerger` (`linemerge.rs`), `LinkSimplify` (drops off-ramps below z12), and `mergeNearbyPolygons` via `i_overlay` (`polymerge.rs`). Every layer is within 0.999-1.001x of the features of Planetiler's Protomaps output on Japan (see the benchmark note above; Devanagari `pgf:` encodings and `ref:*` place attributes are not implemented). Overture Maps is drawn by the profile's own rules for it (experimental there), and what those leave out by its rules for OpenStreetMap: countries, regions, villages and hamlets in `places`, with their names in other languages, and heights and parts of `buildings`. Boundaries of countries, regions and counties are drawn from zoom 6 (Natural Earth's below). Not there: `transit`, and boundaries of municipalities. A label is on the map if its point is within `--bounds`: a country's seldom is on the map of a town. On mainland Tokyo (release 2026-12-16.0, z0-15) all 746,838 POIs agree with the profile's tiles, and from zoom 10 road lengths are within 0.3% and the areas of land, water and land use within 0.2%. Roads have their names and levels from the zooms the profile gives names with OpenStreetMap, not from the first: below zoom 9 that closes gaps the profile's tiles have, where the pieces were too short to be kept. A box around Japan and Korea is compared in the benchmark above. Areas in dispute are countries of their own in Overture's divisions, and so are labelled as countries, as in the profile.
- **Overture**: Port of the profiles Overture makes its own tiles with (`overture-tiles` at a7fd2e8, MIT): a layer for each type, every column an attribute, nested ones as JSON text. One archive holds all themes. On Monaco (release 2026-12-16.0) the attribute values agree with the profiles' tiles at every zoom, but for a few features too small to see; ponds and islands under a sixteenth of a pixel are left out. The box around Japan and Korea (140 million rows of 15 types, 6.8 million tiles, 33.5 GB) took 60 minutes on 4 CPUs once downloaded (with features of the same attributes in a tile written as one, as `--join-features` does), with a peak RSS of 14.4 GiB; its contents have not been compared with the profiles' tiles.
- **Inspection tool**: [vt-optimizer](https://github.com/unvt/vt-optimizer-rs) 0.7.0 or newer: `vt-optimizer layer-stats <a.pmtiles> <b.pmtiles> [--parts|--length|--area] [--keys kind]` compares MLT and MVT archives by layer, zoom, and attribute value: parts, line length, or polygon area inside the tile.

</details>

### Projections (`src/core/projection.rs`)

- **`WebMercator`** (default, `--projection mercator`): Single face (`z/x/y` XYZ archive, latitude clamped to ±85.0511°, antimeridian cutting), writing one `.pmtiles` file.
- **EqualTiles** (`--projection healpix`, experimental): 12 equal-area HEALPix faces (`level = Norder`), described next.

### EqualTiles

`--projection healpix` writes a directory with `face{f}.pmtiles` and `index.json`, or with vector tiles one `.equat` file, following the [EqualTiles](https://equaltiles.org) `SPEC.md`. That is a draft that changes from week to week; Cosmotiler follows its revision of 2026-12-28 ([229c529](https://github.com/kenjiyoshidahome2026-bit/equaltiles/commit/229c529)). Vector tiles, images and `hpxd` elevation have been opened with that revision's own reader, and their coordinates and heights compared with the source.

- **Revisions**: What the SPEC names (the `kind` of a bundle, the key of a tile's width, the ellipsoids) is one table with a row per revision, [`equaltiles.rs`](src/core/equaltiles.rs). `--equaltiles-spec 2026-12-20` names things as Cosmotiler did before; the default is `latest`.
- **Latitude**: Tiles are cut by authalic latitude, so that a level's tiles have equal areas on the ellipsoid and not only on the sphere. Features stay in geodetic longitude and latitude: the authalic latitude (up to 0.128° below geodetic on the Earth) only places tile edges and coordinates inside tiles.
- **Ellipsoid**: WGS84 for the Earth, or GRS80 with `--ellipsoid grs80` (the same tile edges within 0.1 mm). Images and elevation of the Moon, Mercury, Venus and Mars are cut on their own, found from the ellipsoid the GeoTIFF names, or else `--body`. Maps of two bodies are refused as one bundle.
- **Planetocentric maps**: A GeoTIFF of Mars on a sphere, as many are, is taken to be in planetocentric latitude and converted; read as planetodetic it would be up to 0.34° (20 km) off.
- **Not EqualTiles**: `--latitude geodetic` cuts by the latitude as given, as bundles made before 2026-12-08 are, and writes no `lat`. So are maps of bodies the SPEC has no name for. The SPEC tells its readers to refuse such bundles.
- **No buffer**: Geometry is cut exactly at the tile edge. A schema's buffer around tiles (Shortbread's, OpenMapTiles' and Protomaps') applies to Web Mercator only.
- **Rows of images and elevation** go from south to north. Cosmotiler wrote them the other way until 2026-12-30: make bundles from before that again.

Elevation is written as Terrarium or Mapbox images, or with `dem --format hpxd` as EqualTiles' own tiles ([`HPXD.md`](https://github.com/kenjiyoshidahome2026-bit/equaltiles/blob/main/HPXD.md)), which hold heights as differences from a coarser tile. The `elevation()` of the EqualTiles readers needs those.

| Option of `--format hpxd` | Meaning | Default |
|---|---|---|
| `--encoding hpxd-v4\|hpxd-v3` | Version 4 (range coder) or 3 (varints) | `hpxd-v4` |
| `--height-step METRES` | The step heights are rounded to, a power of 2 from 0.0625 to 64 | 1 |
| `--tolerance STEPS` | How many steps a height may be off besides | 0 |
| `--order-step 1..4` | Keep every order, or every 2nd to 4th | 1 |

On the Moon (LOLA at about 1 km, Norder 0-2, 512 px) a bundle took 62 MB in steps of 1 m, 134 MB in steps of 1/16 m, and 191 MB as Terrarium WebP, which has steps of 1/256 m.

In MapLibre GL JS, [maplibre-gl-equaltiles](https://github.com/yuiseki/maplibre-gl-equaltiles) draws vector bundles of the Earth, cut by either latitude.

### Reference Bodies (`src/core/body.rs`)

- Earth (`Wgs84`, and `Grs80`: a = 6,378,137 m, 1/f = 298.257222101, the ellipsoid of JGD2011, ETRS89, NAD83 and GDA2020) is not a hardcoded primitive; it implements `ReferenceBody` (with geodetic, planetocentric and authalic latitudes) alongside `Moon` (IAU 2015 sphere, R = 1,737,400 m), `Mercury` (sphere, R = 2,439,400 m), `Venus` (sphere, R = 6,051,800 m), `Mars` (IAU 2015 ellipsoid, a = 3,396,190 m, b = 3,376,200 m), and `CustomBody`.
- Projected Equirectangular GeoTIFFs automatically construct a `CustomBody` from embedded GeoKeys (`GeogSemiMajorAxisGeoKey`, `GeogSemiMinorAxisGeoKey`, `GeogInvFlatteningGeoKey`), falling back to `--body` only when absent.

## Architecture & Internals

<details>
<summary>Module layout</summary>

- `src/core/`: pluggable reference bodies ([`body.rs`](src/core/body.rs)), tile projections ([`projection.rs`](src/core/projection.rs)), HEALPix math ([`hpx.rs`](src/core/hpx.rs)), the words of the EqualTiles SPEC by revision ([`equaltiles.rs`](src/core/equaltiles.rs)), and PMTiles bundle / XYZ writer ([`bundle.rs`](src/core/bundle.rs)).
- `src/vector/`: geometry, clipping & Y-band `RingIndex` ([`geom.rs`](src/vector/geom.rs)), face projection ([`project.rs`](src/vector/project.rs)), schema trait ([`schema.rs`](src/vector/schema.rs)) and implementations (`src/vector/schemas/`), line/polygon merging ([`linemerge.rs`](src/vector/linemerge.rs), [`polymerge.rs`](src/vector/polymerge.rs)), properties ([`props.rs`](src/vector/props.rs)), tiling & MLT encoding ([`tiler.rs`](src/vector/tiler.rs)), compact disk spill ([`spill.rs`](src/vector/spill.rs)), and input sources (`src/vector/sources/`: OSM PBF, delta-compressed `NodeStore`, disk-backed `MemberStore`/`CoastStore`, GeoJSON, Overture Maps, Natural Earth, GeoPackage, QRank).
- `src/raster/`: pure-Rust raster pipeline (no GDAL dependency): body-agnostic grids & nodata-safe resampling ([`grid.rs`](src/raster/grid.rs)), planetary & Earth GeoTIFF reader ([`geotiff.rs`](src/raster/geotiff.rs)), PNG/WebP/JPEG and Mapterhorn Terrarium lossless WebP/PNG DEM encoders ([`encode.rs`](src/raster/encode.rs)), EqualTiles' `hpxd` encoder ([`hpxd.rs`](src/raster/hpxd.rs)), and inverse-projection warp + 2×2 pyramid builder ([`tiler.rs`](src/raster/tiler.rs)).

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
- GeoTIFFs in other projections than Equirectangular, EPSG:3857, Transverse Mercator, and Polar Stereographic (e.g. Lambert Conformal Conic, Albers), those on datums that are not near WGS84 (e.g. Tokyo, NAD27, OSGB36), and rotated ones, which are refused; LERC and LZMA compression; internal masks of DEMs, which are ignored; remote HTTP range COG reading, and bounded-memory streaming for DEM.
- Of the EqualTiles SPEC: faces split into parts, coarse orders of land and water only (`overview`), trees, and 3D meshes.
- Shortbread TODO items also omitted by Planetiler's profile (z-order, disputed boundaries from relations).

</details>

## Integration tests

See [Vector storage and HPXD properties](docs/storage-laws.md) for seeded tests and focused mutation testing.

See [Seeded EqualTiles pipeline tests](docs/pipeline.md) to verify HEALPix bundles through vt-optimizer-rs, dwg7/maplibre-gl-equaltiles and go-pmtiles.

## License

Apache License 2.0 (`LICENSE`), copyright 2026 yuiseki.

`tests/fixtures/face-xy.json` was computed with the HEALPix code of the EqualTiles repository, and
`tests/fixtures/hpxd.tsv` with its `hpxd` encoder (MIT, Kenji Yoshida).
