# equaltiles-builder-rs

Bake [EqualTiles](https://equaltiles.org) (equal-area HEALPix map tiles) from an OpenStreetMap
`.osm.pbf`, in Rust. An experiment: the layers follow what the published `osm-world-base-mlt`
bundle holds, but the choice of objects and the Norder they appear at are first guesses.

```sh
cargo build --release
./target/release/equaltiles-builder-rs monaco.osm.pbf out/monaco [--min-order 4] [--max-order 12] [--cache DIR]
./target/release/equaltiles-builder-rs landcover.geojsonl out/landcover --min-order 0 --max-order 5 --layer landuse [--kind forest] [--attribution "..."]
```

Inputs ending in `.geojson`, `.geojsonl`, `.ndjson`, or `.json` are read as GeoJSON (`FeatureCollection` / `Feature`) or streaming GeoJSONSeq / NDJSON (with optional RFC 8142 `\x1e` prefixes). Properties `layer`, `kind`, `kind_detail`, `class` (with landcover normalization such as Daylight Landcover / ESA WorldCover `tree` → `forest`, `shrub`/`grass` → `grass`), `name`/`NAME`, `ref`, `min_order`, and `max_order` are mapped into EqualTiles layers.

`--cache` is where the scratch files go: give it a fast disk (SSD). Default
`$XDG_CACHE_HOME/equaltiles-builder-rs`, else `~/.cache/equaltiles-builder-rs`.

The output follows `SPEC.md` of the EqualTiles repository: `face{f}.pmtiles` (z = Norder, x = ix,
y = iy, MLT, gzip) and `index.json`. [maplibre-gl-equaltiles](https://github.com/yuiseki/maplibre-gl-equaltiles)
shows it (`?bundle=<URL of the directory>` in its example).

## What it does

1. Read the PBF twice, decoding blocks in parallel: multipolygon relations first, then nodes and ways.
   Node locations go to a file on disk (16 bytes each, in ID order, read through a memory map
   with every 256th ID indexed in memory); ways are cut into tile pieces as soon as they are read.
2. Classify (`src/schema.rs`): `earth` (land from `natural=coastline`, Norder 4-9), `landuse`,
   `water`, `roads`, `places`, with `kind`, `kind_detail`, `name`, `ref`, `layer`, `is_bridge`, `is_tunnel`.
3. Project to face coordinates with [cdshealpix](https://github.com/cds-astro/cds-healpix-rust)
   (latitude used as the spherical latitude, as the specification says), adding points where an edge
   that is straight in longitude/latitude bends; lines are split where they cross a face edge, and
   areas are cut there: in each face the pieces are closed along the face's edge.
4. For each Norder: simplify (0.5 px of the 4096 grid), cut exactly at the tile edges, round,
   leave out areas under 4 px². An area is cut into the pieces of its rings inside the tile, closed
   along the tile's edge, so an area that leaves a tile and comes back through the same edge
   becomes separate pieces, without a ring running along the edge and back (a zero-width "bridge",
   whose outline a renderer draws as a thin line). The pieces are spilled to bucket files on disk (a bucket holds whole
   tiles), read back a few buckets at a time, and the features of a tile with the same properties
   merged (lines joined).
5. Encode MLT with [mlt-core](https://crates.io/crates/mlt-core), compress, and write PMTiles with
   [pmtiles](https://crates.io/crates/pmtiles), in tile ID order (clustered).

Kept in memory: the multipolygon relations' ways and the coastlines (as coordinates), the property
sets, the index of the node file, and the buckets being worked on.

## Measured

On 8 threads, `--min-order 4 --max-order 12`:

| Input | Nodes / ways | Tiles | Output | Time | Memory |
|---|---|---|---|---|---|
| Monaco | 41 thousand / 6 thousand | 25 | 0.13 MB | 0.06 s | 9 MB |
| Kanto (Geofabrik, 2026-09-06) | 63 million / 10 million | 20,488 | 133 MB | 19 s | 3.2 GB |
| Japan (Geofabrik, 2026-04-23) | 305 million / 44 million | 219,201 | 890 MB | 2 min 5 s | runs in 6 GB |

Japan, with the memory capped at 6 GB (systemd `MemoryMax`): the same bytes as without a cap. The
node file (4.9 GB) and the spilled pieces (4.4 GB) sit on the SSD; the OS keeps what it can of them
in its page cache. Held in memory between the passes: 1.6 GB (the multipolygons' member ways,
15 million points, and the coastlines, 3 million points). At 4 GB it ran out during the read: the
decoded blocks, one batch of pieces and the bucket buffers come on top.

## Not yet

- An area that covers a whole face with none of its rings running through that face.
- In a regional extract, coastlines that stop at its edge are closed along the data's bounding box.
- Simplification may make rings touch or cross; tiles are not validated.

## License

MIT. `tests/fixtures/face-xy.json` was computed with the HEALPix code of the EqualTiles repository
(MIT, Kenji Yoshida).
