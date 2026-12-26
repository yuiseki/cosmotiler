#!/usr/bin/env bash
# Reproducible raster benchmark harness: Cosmotiler vs GDAL 3.9.2 + pmtiles
# Same inputs, same CPU/RAM caps (default 8 threads / 8 GB RAM), same tile format
# (256x256 lossy WebP, quality 82, bilinear resampling).
#
# Usage:
#   ./scripts/bench_raster.sh [out_dir]
# Environment overrides:
#   COSMOTILER  (default: ./target/release/cosmotiler)
#   THREADS     (default: 8)
#   MEM_CAP     (default: 8G)
#   EARTH_DIR   (default: /sata_hdd_24tb/www/html/static/planetarble/earth/bmng_500m)
#   MOON_DIR    (default: /sata_hdd_24tb/www/html/static/planetarble/moon/wac_hapke_3band)
#   MARS_FILE   (default: /sata_hdd_24tb/www/html/static/planetarble/mars/hrsc_globalmosaic.rgb.tif)
set -euo pipefail

OUT_DIR="${1:-/sata_hdd_24tb/tmp/cosmotiler-raster-bench}"
COSMOTILER="${COSMOTILER:-./target/release/cosmotiler}"
THREADS="${THREADS:-8}"
MEM_CAP="${MEM_CAP:-8G}"
CPU_QUOTA="$((THREADS * 100))%"
EARTH_DIR="${EARTH_DIR:-/sata_hdd_24tb/www/html/static/planetarble/earth/bmng_2km}"
MOON_DIR="${MOON_DIR:-/sata_hdd_24tb/www/html/static/planetarble/moon/wac_hapke_3band}"
MARS_FILE="${MARS_FILE:-/sata_hdd_24tb/www/html/static/planetarble/mars/hrsc_globalmosaic.rgb.tif}"

mkdir -p "$OUT_DIR/logs" "$OUT_DIR/cache"

run_capped() {
  local log="$1"
  shift
  /usr/bin/time -v systemd-run --user --scope -q \
    -p "MemoryMax=${MEM_CAP}" -p MemorySwapMax=0 -p "CPUQuota=${CPU_QUOTA}" -- \
    "$@" > "$log" 2>&1
}

summarize_log() {
  local label="$1"
  local log="$2"
  local wall user sys rss
  wall=$(grep "Elapsed (wall clock)" "$log" | awk '{print $NF}')
  user=$(grep "User time (seconds):" "$log" | awk '{print $NF}')
  sys=$(grep "System time (seconds):" "$log" | awk '{print $NF}')
  rss=$(grep "Maximum resident set size" "$log" | awk '{print $NF}')
  printf "%-36s wall=%-10s user=%-7ss sys=%-6ss peak_rss=%s KiB\n" "$label" "$wall" "$user" "$sys" "$rss"
}

bench_cosmotiler_mercator() {
  local name="$1"
  shift
  local out="$OUT_DIR/${name}-cosmotiler-mercator.pmtiles"
  local log="$OUT_DIR/logs/${name}-cosmotiler-mercator.log"
  rm -f "$out"
  run_capped "$log" env "RAYON_NUM_THREADS=${THREADS}" "$COSMOTILER" imagery "$@" "$out" \
    --projection mercator --min-zoom 0 --max-zoom 6 --tile-size 256 \
    --format webp --quality 82 --webp-method 2 --resampling bilinear \
    --cache "$OUT_DIR/cache"
  pmtiles verify "$out" >> "$log" 2>&1
  summarize_log "cosmotiler/${name}/mercator" "$log"
}

bench_cosmotiler_healpix() {
  local name="$1"
  shift
  local out="$OUT_DIR/${name}-cosmotiler-healpix"
  local log="$OUT_DIR/logs/${name}-cosmotiler-healpix.log"
  rm -rf "$out"
  run_capped "$log" env "RAYON_NUM_THREADS=${THREADS}" "$COSMOTILER" imagery "$@" "$out" \
    --projection healpix --min-zoom 0 --max-zoom 5 --tile-size 256 \
    --format webp --quality 82 --webp-method 2 --resampling bilinear \
    --cache "$OUT_DIR/cache"
  summarize_log "cosmotiler/${name}/healpix" "$log"
}

bench_gdal_mercator() {
  local name="$1"
  local is_float="$2"
  shift 2
  local vrt="$OUT_DIR/${name}-gdal.vrt"
  local warped="$OUT_DIR/${name}-gdal-3857.tif"
  local mbt="$OUT_DIR/${name}-gdal.mbtiles"
  local out="$OUT_DIR/${name}-gdal-mercator.pmtiles"
  local log="$OUT_DIR/logs/${name}-gdal-mercator.log"
  rm -f "$vrt" "$warped" "$mbt" "$out"

  run_capped "$log" bash -c '
    set -euo pipefail
    export PROJ_IGNORE_CELESTIAL_BODY=YES
    vrt="$1"; warped="$2"; mbt="$3"; out="$4"; is_float="$5"; threads="$6"
    shift 6
    gdalbuildvrt "$vrt" "$@"
    if [ "$is_float" = "1" ]; then
      # Float32 0..1 RGB -> Byte 0..255 + alpha mask, warped to Web Mercator z6 (16384x16384)
      gdalwarp -t_srs EPSG:3857 -r bilinear -multi -wo "NUM_THREADS=${threads}" \
        -te -20037508.342789244 -20037508.342789244 20037508.342789244 20037508.342789244 \
        -ts 16384 16384 -dstalpha -co TILED=YES -co COMPRESS=NONE "$vrt" "${warped}.f32.tif"
      gdal_translate -ot Byte -scale 0 1 0 255 -of MBTILES \
        -co TILE_FORMAT=WEBP -co QUALITY=82 -co BLOCKSIZE=256 \
        -co RESAMPLING=BILINEAR -co ZOOM_LEVEL_STRATEGY=AUTO \
        --config GDAL_NUM_THREADS "${threads}" \
        "${warped}.f32.tif" "$mbt"
      rm -f "${warped}.f32.tif"
    else
      gdalwarp -t_srs EPSG:3857 -r bilinear -multi -wo "NUM_THREADS=${threads}" \
        -te -20037508.342789244 -20037508.342789244 20037508.342789244 20037508.342789244 \
        -ts 16384 16384 -dstalpha -co TILED=YES -co COMPRESS=NONE "$vrt" "$warped"
      gdal_translate -of MBTILES \
        -co TILE_FORMAT=WEBP -co QUALITY=82 -co BLOCKSIZE=256 \
        -co RESAMPLING=BILINEAR -co ZOOM_LEVEL_STRATEGY=AUTO \
        --config GDAL_NUM_THREADS "${threads}" \
        "$warped" "$mbt"
      rm -f "$warped"
    fi
    gdaladdo -r bilinear --config GDAL_NUM_THREADS "${threads}" "$mbt" 2 4 8 16 32 64
    pmtiles convert "$mbt" "$out"
    pmtiles verify "$out"
    rm -f "$vrt" "$mbt"
  ' _ "$vrt" "$warped" "$mbt" "$out" "$is_float" "$THREADS" "$@"
  summarize_log "gdal/${name}/mercator" "$log"
}

echo "=== Raster Benchmark (${THREADS}t / ${MEM_CAP} cap, 256x256 WebP q=82, bilinear) ==="

if [ "${SKIP_EARTH:-0}" != "1" ] && compgen -G "${EARTH_DIR}/*.tif" > /dev/null; then
  bench_cosmotiler_mercator earth "${EARTH_DIR}"/*.tif
  bench_gdal_mercator earth 0 "${EARTH_DIR}"/*.tif
  bench_cosmotiler_healpix earth "${EARTH_DIR}"/*.tif
fi

if compgen -G "${MOON_DIR}/*.TIF" > /dev/null; then
  bench_cosmotiler_mercator moon "${MOON_DIR}"/*.TIF
  bench_gdal_mercator moon 0 "${MOON_DIR}"/*.TIF
  bench_cosmotiler_healpix moon "${MOON_DIR}"/*.TIF
fi

if [ -f "$MARS_FILE" ]; then
  bench_cosmotiler_mercator mars "$MARS_FILE"
  bench_gdal_mercator mars 1 "$MARS_FILE"
  bench_cosmotiler_healpix mars "$MARS_FILE"
fi
