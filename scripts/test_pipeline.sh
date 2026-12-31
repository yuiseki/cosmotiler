#!/usr/bin/env bash
# Pass one or more uint32 seeds to select a subset of the matrix.
set -euo pipefail
cd "$(dirname "$0")/.."
: "${MAPLIBRE:?Set MAPLIBRE to the absolute dwg7/maplibre-gl-equaltiles checkout path}"
if (( $# == 0 )); then
    set -- 0 1 42 180 20261231 2147483647 2147483648 4294967295
fi
for seed in "$@"; do
    "$MAPLIBRE/node_modules/.bin/tsx" scripts/pipeline.mjs "$seed" 16 sparse
    "$MAPLIBRE/node_modules/.bin/tsx" scripts/pipeline.mjs "$seed" 1024
done
