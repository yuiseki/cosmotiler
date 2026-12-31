# GPU Acceleration Evaluation & Amdahl's Law Analysis

> **Decision: No-Go** for offloading vector geometry projection/clipping/quantization to the GPU in the current PBF → PMTiles pipeline.
>
> **Summary**: On Apple M4 Max (14-core CPU / 32-core Metal GPU), geometry cutting (`way.cut_geom`) accounts for **less than 10% of total wall time** on a regional extract without external datasets (Amdahl's Law ceiling; [other builds spend more on it](#where-the-10-holds)), and a verified zero-allocation `wgpu`/WGSL Monoid + Prefix Scan PoC for Web Mercator z14 lines was **0.64x** of the existing 14-core Rust CPU implementation end-to-end (1.11x pure kernel compute) at 10M vertices.

---

## 1. Amdahl's Law Baseline (`cosmotiler --profile`)

Measured on `kanto.osm.pbf` (57.8M nodes, 9.3M ways, Web Mercator, no external datasets) on Apple M4 Max (10P + 4E CPU cores, 36 GB Unified Memory):

### Wall-Time Breakdown

| Stage | z14 only (Wall: **5.414s**) | z4–z14 (Wall: **6.798s**) |
|---|---:|---:|
| `osm.pass1_relations` | 0.119s (2.2%) | 0.078s (1.1%) |
| `osm.pass2_read_decode` | 0.765s (14.1%) | 0.810s (11.9%) |
| `osm.pass2_nodes_extract` + `nodes_write` | 0.503s (9.3%) | 0.443s (6.5%) |
| **`osm.pass2_ways_cut`** | **2.119s (39.1%)** | **2.122s (31.2%)** |
| `osm.late_*` + `spill.finish` | 0.256s (4.7%) | 0.252s (3.7%) |
| **`tiles (wall)` (group + MLT + gzip)** | **1.444s (26.7%)** | **2.827s (41.6%)** |
| `writers.finish` + `buckets.free` | 0.197s (3.6%) | 0.222s (3.3%) |

### Thread-Time Breakdown Inside `pass2_ways_cut`

| Sub-stage | z14 only (21.43s thread-time) | z4–z14 (19.61s thread-time) |
|---|---:|---:|
| **`way.node_lookup` (`NodeStore` resolution)** | **12.474s (58.2%)** | **10.932s (55.7%)** |
| `way.classify` | 3.951s (18.4%) | 3.170s (16.2%) |
| **`way.cut_geom` (project + simplify + clip + quantize)** | **5.009s (23.4%)** | **5.511s (28.1%)** |

### Thread-Time Breakdown Inside `tiles` (z14 only, 9.07s thread-time)

| Sub-stage | Thread-time | Share |
|---|---:|---:|
| **`tiler.encode (MLT)`** | 4.020s | **44.3%** |
| **`archive.gzip`** | 1.861s | **20.5%** |
| `bucket.read` | 1.469s | 16.2% |
| `schema.tile+xyz` | 1.449s | 16.0% |
| `tiler.group` | 0.270s | 3.0% |

**Amdahl's Law takeaway**: All geometry cutting combined (points, lines, and polygons) represents only **~9.2% of total wall time at z14** (~0.50s / 5.41s) and **~8.8% at z4–z14** (~0.60s / 6.80s). Even an infinitely fast (0 ms) GPU geometry stage cannot speed up this build by more than ~10%.

### Where the 10% Holds

The profile above is of one kind of build: a regional extract, without water polygons or any other external dataset. Cutting takes a larger share of others. Measured later with `--profile` at commit `00336c5`, on another machine (Linux x86-64, 4 threads, shared with other work, so to be read as rough), minimum zoom 0:

| Build | Wall | Cutting (`way.cut_geom` share of `pass2_ways_cut` + `osm.late_cut`) | Ceiling if cutting took no time | `schema.tile` (joining, merging and repairing in tiles) |
|---|---:|---:|---:|---:|
| Kanto, OpenMapTiles, z0–14, with its external datasets | 61s | 11% | 1.12x | 37% |
| Kanto, Protomaps, z0–15, with its external datasets | 57s | 17% | 1.20x | 33% |
| Kanto, Shortbread, z0–14, with water polygons | 32s | 20% | 1.24x | 6% |
| Sea of the world alone (water polygons, no OSM data), Shortbread, z0–12 | 36s | 37% | 1.60x | 19% |

- `osm.late_cut` is wall time and includes waiting for the spill, so the shares are upper bounds.
- `schema.tile` is geometry too (unions of polygons), but not what the PoC below does: it needs all of a tile's features at once.
- A build of the whole planet was not measured.

**This does not change the decision**: it rests as much on the PoC, which was slower end to end than the CPU (0.64x) whatever the share of the build. It does mean that "less than 10%" should not be quoted for builds with water polygons, and that a kernel that did beat the CPU would have more to gain there.

---

## 2. Monoid + Prefix Scan GPU PoC (`wgpu` / Metal)

To test whether a GPU-native data-parallel algorithm could still significantly outperform CPU on the geometry kernel itself, we built a minimal PoC targeting **Web Mercator z14 line geometries** with zero dynamic GPU allocation:

1. **Input**: Flat in-memory SoA extracted from real `kanto.osm.pbf` open ways (`coords_x: Vec<i32>`, `coords_y: Vec<i32>` in `1e-7` deg, `line_offsets: Vec<u32>`, `line_ids: Vec<u32>`).
2. **Stage 1 (Map)**: Exact `u32` rational arithmetic for Mercator X + `f64`-precomputed 1/32° cubic Taylor anchor table (5,445 entries, fast-math immune) for Mercator Y, plus per-edge Manhattan tile count $k_i = |\Delta t_x| + |\Delta t_y| + 1$.
3. **Stage 2 (Exclusive Prefix Scan)**: Multi-level work-efficient Blelloch scan on `(+, 0)` (512 elements/workgroup, up to 3 levels in a single command encoder).
4. **Stage 3 (Scatter)**: Same-tile fast path + 2D DDA grid clipping with 4096-extent `i16` quantization.
5. **Stage 4 (Stream Compaction)**: Flag consecutive duplicate vertices within `(tile_key, line_id)` and sentinel slots, run a second Exclusive Prefix Scan, and compact valid vertices.

### Parity Against Existing CPU Implementation (`kanto.osm.pbf`, 100K vertices, z14, `tol=0.0`)

- **Tile set Jaccard**: **100.0000%** (1,527 / 1,527 tiles; 0 CPU-only, 0 GPU-only)
- **Compared vertices (103,749)**: **99.9769%** exact 0-px match, **100.0000%** within ±1 px (`max |dx| = 1, max |dy| = 1`)
- **Output vertices**: CPU 104,061 vs GPU 104,070 (9 / 10,944 `(tile, line)` pairs differed due to strictly collinear vertices dropped by CPU `simplify_scaled(..., 0.0)`)

### Scaling Benchmark (Median of 5 runs, `kanto.osm.pbf` real ways)

| Scale | Vertices | Lines | CPU 1T (ms) | CPU 8T (ms) | CPU 14T (ms) | GPU Pure (ms) | GPU Total (ms) | CPU 14T (M v/s) | GPU Pure (M v/s) | GPU Total (M v/s) | Pure vs 14T | Total vs 14T |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| **100K** | 100,002 | 8,959 | 5.18 | 1.93 | **1.05** | 2.76 | 7.06 | **95.2** | 36.2 | 14.2 | 0.38x | 0.15x |
| **1M** | 1,000,031 | 73,253 | 50.17 | 10.87 | **7.09** | 7.97 | 14.14 | **141.0** | 125.5 | 70.7 | 0.89x | 0.50x |
| **10M** | 10,000,000 | 1,083,275 | 501.00 | 82.69 | 53.29 | **48.15** | 82.96 | 187.6 | **207.7** | 120.5 | **1.11x** | **0.64x** |

### GPU Timing Breakdown (10M vertices)

| Phase | Time (ms) | Notes |
|---|---:|---|
| Upload + Stage 1/2 buffer alloc | 8.34 | 80 MB input SoA + VRAM scratch |
| Stage 1 (Map) + Stage 2 (Prefix Scan) | 18.73 | Project + binary search + 5-pass scan |
| Stage 3/4 buffer alloc | 0.10 | Sized from 4-byte total-slot readback |
| Stage 3 (Scatter) + Stage 4 (Compact) | 28.79 | 18.16M raw verts (290 MB) → 10.33M compacted (165 MB) |
| Readback (`MAP_READ` staging copy) | 18.11 | 165 MB compacted vertex buffer |
| **Total (Pure Compute)** | **75.40 (47.52)** | **120.5 M v/s total (207.7 M v/s pure)** |

---

## 3. Why GPU Lost & Where to Focus Instead

1. **L1 Cache Locality vs. Multi-Pass VRAM Amplification**:
   On CPU (14 cores), each line (~9 vertices on average) stays resident in L1 cache through projection, clipping, quantization, and deduplication in a single fused pass, reaching **187.6 M vertices/s**. On GPU, the Monoid-Scan pipeline requires 12+ compute passes over global memory (writing and re-reading ~290 MB of raw vertices before compacting to ~165 MB).
2. **Transfer & Synchronization Overhead**:
   Even on Apple Silicon Unified Memory, `wgpu` buffer upload + staging readback consumes **26.45 ms (35% of total time)** at 10M vertices. Even with native Metal zero-copy (`MTLResourceStorageModeShared`), pure compute (48.15 ms) barely edges out 14-core CPU (53.29 ms).
3. **Higher-ROI CPU Optimization Targets**:
   - **`way.node_lookup`** (58.2% of `pass2_ways_cut` thread-time): batch prefetching, sorted-ID lookup cache, or a flat-array RAM mode for regional extracts.
   - **`tiler.encode (MLT)` + `archive.gzip`** (64.8% of `tiles` thread-time; `tiles` is 41.6% of total wall time at z4–14).
   - **`osm.pass2_read_decode` + `way.classify`**: PBF block decoding and tag classification.

### When to Re-evaluate GPU Acceleration

GPU offload should only be revisited if:
- The **entire downstream tile pipeline** (multi-zoom expansion + GPU Radix Sort by `tile_key` + tile-local assembly) stays resident in VRAM without host readback, **and** geometry work dominates wall time, because CPU bottlenecks (`NodeStore` lookup, MLT encoding, gzip) have already been reduced or because the build is of that kind (see [above](#where-the-10-holds)); or
- Compute-heavy projections such as **HEALPix authalic projection** are processed in 100M+ vertex batches where ALU cost outweighs multi-pass memory bandwidth.

---

## 4. Reproducing

The PoC is isolated behind the optional Cargo feature `gpu-exp` (`src/gpu_exp/`, `examples/gpu_poc.rs`, `tests/gpu_poc_parity.rs`) so default builds and tests do not compile `wgpu`.

```bash
# 1. Step 0 baseline profile (replace with any regional .osm.pbf extract)
cargo run --release -- vector /path/to/kanto.osm.pbf /tmp/baseline.pmtiles \
  --projection mercator --min-zoom 14 --max-zoom 14 \
  --natural-earth none --landcover none --qrank none \
  --water-polygons none --lake-centerlines none --profile

# 2. CPU vs GPU parity test (synthetic Tokyo lines, no external PBF required)
cargo test --release --features gpu-exp --test gpu_poc_parity -- --nocapture

# 3. 100K / 1M / 10M scaling benchmark on real OSM ways (omit --pbf for synthetic data)
cargo run --release --features gpu-exp --example gpu_poc -- \
  --pbf /path/to/kanto.osm.pbf --iters 5
```
