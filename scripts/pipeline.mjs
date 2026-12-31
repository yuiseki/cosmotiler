// Run via the EqualTiles checkout's tsx. See docs/pipeline.md.
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { statSync, mkdirSync, mkdtempSync, readFileSync, writeFileSync } from "node:fs";
import { createServer } from "node:http";
import { resolve } from "node:path";

const { MAPLIBRE, VT = "vt-optimizer", COSMO = "target/release/cosmotiler" } = process.env;
const { EqualTilesArchive, decodeVectorTile, decodeMvt, isMlt } = await import(
  resolve(MAPLIBRE, "src/archive.ts")
);
const seed = Number(process.argv[2] ?? 42);
const count = Number(process.argv[3] ?? 1024);
assert(Number.isInteger(seed) && seed >= 0 && seed <= 0xffffffff);
assert(Number.isSafeInteger(count) && count >= 4);
let state = seed;
function random() {
  state = (Math.imul(state, 1664525) + 1013904223) >>> 0;
  return state / 2 ** 32;
}

assert([undefined, "sparse"].includes(process.argv[4]));
const sparse = process.argv[4] === "sparse";
const features = [];
function add(layer, type, coordinates, i) {
  features.push({
    type: "Feature",
    geometry: { type, coordinates },
    properties: { layer, name: layer + i, min_order: 0, max_order: 3 },
  });
}
for (let i = 0; i < count; ++i) {
  const sign = i % 2 ? 1 : -1;
  const gap = i < 2 ? 0 : 10 ** (-9 + 9 * random());
  add("polar", "Point", [360 * random() - 180, sign * (90 - gap)], i);
  const y = random() * 140 - 70;
  add("edge", "Point", [sign * (180 - gap), y], i);
  const w = 0.5 + random() * 4;
  add(
    "cross",
    "LineString",
    [
      [180 - w, y],
      [-180 + w, y + 1],
    ],
    i,
  );
  if (sparse) continue;
  const x = random() * 320 - 160;
  add(
    "bow",
    "Polygon",
    [
      [
        [x, y],
        [x + w * 1.5, y + w],
        [x, y + w],
        [x + w, y],
        [x, y],
      ],
    ],
    i,
  );
}
// Near-zero offsets can quantize to the same wrapped meridian. Keep a
// resolvable control point in each edge column as well as the random samples.
add("edge", "Point", [-179.25, 12], "West");
add("edge", "Point", [179.25, 12], "East");
mkdirSync("target", { recursive: true });
const root = mkdtempSync("target/pipeline-");
console.log({ root, seed, count, sparse });
const input = root + "/input.geojsonl";
writeFileSync(input, features.map((f) => JSON.stringify(f)).join("\n"));
function run(cmd, ...args) {
  execFileSync(cmd, args, { timeout: 120000, stdio: ["ignore", "pipe", "pipe"] });
}
function build(path, dir) {
  run(
    COSMO,
    "vector",
    path,
    root + dir,
    "--projection",
    "healpix",
    "--geojson-passthrough",
    "--latitude",
    "authalic",
    "--min-order",
    "0",
    "--max-order",
    "3",
    "--mlt-profile",
    "web",
    "--cache",
    root + "/cache",
  );
}
// Exact integer vertices give equal lobes and zero signed area.
const invalid = root + "/zero.geojsonl";
writeFileSync(
  invalid,
  JSON.stringify({
    type: "Feature",
    properties: { layer: "bow" },
    geometry: {
      type: "Polygon",
      coordinates: [
        [
          [0, 0],
          [2, 2],
          [0, 2],
          [2, 0],
          [0, 0],
        ],
      ],
    },
  }),
);
assert.throws(() => build(invalid, "/invalid"), /missing or unsupported geometry/);
build(input, "/raw");
const index = JSON.parse(readFileSync(root + "/raw/index.json"));
assert(index.faces.length > 0);
mkdirSync(root + "/opt");

const style = root + "/style.json";
writeFileSync(
  style,
  JSON.stringify({
    version: 8,
    sources: { data: { type: "vector" } },
    layers: ["polar", "edge", "cross", "bow"].map((id, i) => ({
      id,
      source: "data",
      "source-layer": id,
      type: ["circle", "circle", "line", "fill"][i],
    })),
  }),
);
for (const { file } of index.faces) {
  run(
    VT,
    "optimize",
    root + "/raw/" + file,
    "--output",
    root + "/opt/" + file,
    "--threads",
    "2",
    "--style",
    style,
  );
  run(VT, "verify", root + "/opt/" + file, "--deep");
}

const optimized = structuredClone(index);
optimized.bytes = 0;
for (const entry of optimized.faces) {
  entry.bytes = statSync(root + "/opt/" + entry.file).size;
  optimized.bytes += entry.bytes;
}
writeFileSync(root + "/opt/index.json", JSON.stringify(optimized));

// Serve real byte ranges so the plugin reads directories and compressed tiles itself.
const files = new Map();
for (const dir of ["raw", "opt"]) {
  for (const file of ["index.json", ...index.faces.map((f) => f.file)]) {
    const path = "/" + dir + "/" + file;
    files.set(path, readFileSync(root + path));
  }
}
const server = createServer((req, res) => {
  const data = files.get(req.url);
  if (!data) return res.writeHead(404).end();
  const range = /^bytes=(\d+)-(\d+)$/.exec(req.headers.range);
  if (!range) return res.end(data);
  const start = Number(range[1]),
    end = Math.min(Number(range[2]), data.length - 1);
  if (start > end) return res.writeHead(416).end();
  res.writeHead(206, {
    "Content-Range": "bytes " + start + "-" + end + "/" + data.length,
    "Content-Length": end - start + 1,
  });
  res.end(data.subarray(start, end + 1));
});
await new Promise((ok) => server.listen(0, "127.0.0.1", ok));
const url = "http://127.0.0.1:" + server.address().port;
const raw = new EqualTilesArchive(url + "/raw");
const opt = new EqualTilesArchive(url + "/opt");
assert.deepEqual(decodeVectorTile(new Uint8Array()), []);
const seen = new Set();
let empty = 0,
  stored = 0,
  rendered = 0;
try {
  await Promise.all([raw.index(), opt.index()]);
  for (let face = 0; face < 12; face++) {
    for (let z = 0; z <= 3; z++) {
      const n = 2 ** z;
      await Promise.all(
        Array.from({ length: n * n }, async (_, i) => {
          const key = [face, z, i % n, Math.floor(i / n)];
          const [a, b] = await Promise.all([raw.readRaw(...key), opt.readRaw(...key)]);
          assert.equal(!!a, !!b, "coverage " + key);
          if (!a) {
            empty++;
            return;
          }
          stored++;
          assert(isMlt(a) && isMlt(b));
          const before = decodeVectorTile(a),
            after = decodeVectorTile(b);
          assert.deepEqual(after, before, "changed tile " + key);
          for (const layer of after)
            for (const f of layer.features) {
              assert(f.properties.name.startsWith(layer.name));
              assert(f.parts.length > 0);
              seen.add(z + ":" + f.properties.name);
              if (layer.name === "polar")
                assert(Number(f.properties.name.slice(5)) % 2 ? face < 4 : face >= 8);
              for (const part of f.parts)
                for (const p of part) assert(Number.isFinite(p.x) && Number.isFinite(p.y));
            }
        }),
      );
    }
  }
  console.log({ stored, empty, seen: seen.size });
  assert.equal(stored, index.tiles);
  assert.equal(stored + empty, 1020);
  assert.equal(seen.size, features.length * 4);
  if (sparse) assert(empty > 0);
  for (const f of features)
    for (let z = 0; z <= 3; z++)
      assert(seen.has(z + ":" + f.properties.name), "lost " + f.properties.name + " order " + z);
  const names = new Set(features.map((f) => f.properties.name));
  let blank = 0;
  const edges = new Set();
  const renderedLayers = new Set();
  for (let z = 0; z <= 3; z++) {
    for (let x = 0; x < 2 ** z; x++)
      for (let y = 0; y < 2 ** z; y++) {
        const bytes = await opt.mercatorTile(z, x, y);
        assert.deepEqual(bytes, await raw.mercatorTile(z, x, y), "render " + [z, x, y]);
        const layers = decodeMvt(bytes);
        if (!layers.length) blank++;
        for (const layer of layers)
          for (const f of layer.features) {
            rendered++;
            renderedLayers.add(layer.name);
            assert(f.parts.length > 0);
            if (z === 3 && ["edge", "cross"].includes(layer.name))
              assert(x === 0 || x === 7, "unexpected longitude " + [x, y, f.properties.name]);
            assert(names.has(f.properties.name));
            if (z === 3 && f.properties.name === "edgeWest") {
              assert.equal(x, 0);
              edges.add(x);
            }
            if (z === 3 && f.properties.name === "edgeEast") {
              assert.equal(x, 7);
              edges.add(x);
            }
            for (const part of f.parts) {
              assert(part.length >= [1, 2, 4][f.type - 3]);
              if (f.type === 5) assert.deepEqual(part.at(-1), part[0]);
              for (const p of part)
                for (const v of [p.x, p.y])
                  assert(Number.isInteger(v) && v >= -layer.extent && v <= 2 * layer.extent);
            }
          }
      }
  }
  assert(rendered > 0);
  assert(renderedLayers.has("cross"));
  if (!sparse) assert(renderedLayers.has("bow"));
  assert.deepEqual(edges, new Set([0, 7]));
  if (sparse) assert(blank > 0);
  console.log({ blank });
} finally {
  server.close();
  server.closeAllConnections();
}
for (const { file } of index.faces)
  for (const dir of ["raw", "opt"]) run("go-pmtiles", "verify", root + "/" + dir + "/" + file);
console.log({ rendered, verified: index.faces.length * 2 });
