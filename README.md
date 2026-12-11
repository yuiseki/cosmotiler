# equaltiles-builder-rs

Bake [EqualTiles](https://equaltiles.org) (equal-area HEALPix map tiles) from an OpenStreetMap
`.osm.pbf`, in Rust. An experiment: the layers follow what the published `osm-world-base-mlt`
bundle holds, but the choice of objects and the Norder they appear at are first guesses.

```sh
cargo build --release
./target/release/equaltiles-builder-rs monaco.osm.pbf out/monaco [--min-order 4] [--max-order 12]
```

The output follows `SPEC.md` of the EqualTiles repository: `face{f}.pmtiles` (z = Norder, x = ix,
y = iy, MLT, gzip) and `index.json`. [maplibre-gl-equaltiles](https://github.com/yuiseki/maplibre-gl-equaltiles)
shows it (`?bundle=<URL of the directory>` in its example).

## What it does

1. Read the PBF twice, decoding blocks in parallel: multipolygon relations first, then nodes and ways.
2. Classify (`src/schema.rs`): `earth` (land from `natural=coastline`, Norder 4-9), `landuse`,
   `water`, `roads`, `places`, with `kind`, `kind_detail`, `name`, `ref`, `layer`, `is_bridge`, `is_tunnel`.
3. Project to face coordinates with [cdshealpix](https://github.com/cds-astro/cds-healpix-rust)
   (latitude used as the spherical latitude, as the specification says), adding points where an edge
   that is straight in longitude/latitude bends; lines are split where they cross a face edge.
4. For each Norder: simplify (0.5 px of the 4096 grid), cut exactly at the tile edges, round,
   leave out areas under 4 px², merge features of a tile with the same properties (lines joined).
5. Encode MLT with [mlt-core](https://crates.io/crates/mlt-core), write PMTiles with
   [pmtiles](https://crates.io/crates/pmtiles).

## Measured

On 8 threads, `--min-order 4 --max-order 12`:

| Input | Nodes / ways | Tiles | Output | Time | Memory |
|---|---|---|---|---|---|
| Monaco | 41 thousand / 6 thousand | 25 | 0.13 MB | 0.06 s | 9 MB |
| Kanto (Geofabrik, 2026-09-06) | 63 million / 10 million | 20,488 | 133 MB | 16 s | 5 GB |

## Not yet

- A planet: every node location is kept in memory (24 bytes each). A planet needs the node IDs the
  chosen ways use first, then only those locations.
- Areas that run across a face edge are left out (lines are split).
- In a regional extract, coastlines that stop at its edge are closed along the data's bounding box.
- Simplification may make rings touch or cross; tiles are not validated.

## License

MIT. `tests/fixtures/face-xy.json` was computed with the HEALPix code of the EqualTiles repository
(MIT, Kenji Yoshida).
