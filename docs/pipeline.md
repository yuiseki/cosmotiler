# Seeded EqualTiles pipeline tests

From the Cosmotiler root, build this checkout and unvt/vt-optimizer-rs with
`cargo build --release --locked` in each repository. Run `npm ci` in a
dwg7/maplibre-gl-equaltiles checkout. Put the Go executable named
`go-pmtiles` on PATH. The runner uses Node and the plugin's own tsx.

```bash
export MAPLIBRE=/absolute/path/to/maplibre-gl-equaltiles
export VT=/absolute/path/to/vt-optimizer-rs/target/release/vt-optimizer
systemd-run --user --scope -q -p MemoryMax=8G -p MemorySwapMax=0 -p CPUQuota=400% -- scripts/test_pipeline.sh
```

Pass seeds as arguments to run a subset. To replay just one bundle, run
`"$MAPLIBRE/node_modules/.bin/tsx" scripts/pipeline.mjs 42 1024` or
`"$MAPLIBRE/node_modules/.bin/tsx" scripts/pipeline.mjs 42 16 sparse`
under the same resource limits. Each invocation prints and retains its
unique directory under target/ with the GeoJSON Lines, style, original and
optimized bundles. COSMO overrides the default target/release/cosmotiler.

Each seed produces 50 sparse and 4,098 dense features. The generator includes
exact poles and ±180°, log-distributed offsets, antimeridian crossings and
asymmetric self-intersecting rings. A separate symmetric zero-area ring must
be rejected by the passthrough parser. The polygon checks cover survival,
decoding and closure of rendered rings, without assuming a particular repair
of invalid input.

The test runs optimize with a style retaining all four layers, checks each
optimized face with verify --deep and updates file sizes in the copied
catalog. A loopback HTTP range server feeds both bundles to EqualTilesArchive.
The test compares coverage and decoded MLT across all 1,020 HEALPix cells
at orders 0–3, checks names per order and polar hemispheres, and compares
all 85 reprojected MVT responses at z0–3 byte for byte. It checks the
dateline at z3 and exercises absent source cells and blank responses in
the sparse case. Finally go-pmtiles verify checks every archive in both
bundles. No browser or GPU is required.
