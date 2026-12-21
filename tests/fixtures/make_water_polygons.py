# Makes tests/fixtures/water-polygons.parquet: the layout of Planetiler's water_polygons.parquet
# (geoarrow.polygon of x/y structs, a bbox struct, zstd), one polygon per row group.
import sys, json
import pyarrow as pa, pyarrow.parquet as pq
out = sys.argv[1]
def sq(x0, y0, x1, y1, cw=False):
    r = [(x0, y0), (x1, y0), (x1, y1), (x0, y1), (x0, y0)]
    return r[::-1] if cw else r
polys = [
    # inside the town's bounds (9.99..10.03, 49.99..50.03), clockwise outer, with a hole
    [sq(10.00, 50.00, 10.02, 50.02, cw=True), sq(10.005, 50.005, 10.010, 50.010)],
    # half outside the bounds to the east
    [sq(10.02, 50.00, 10.10, 50.02)],
    # far away
    [sq(20.0, 60.0, 21.0, 61.0)],
]
pt = pa.struct([pa.field("x", pa.float64(), False), pa.field("y", pa.float64(), False)])
geom_t = pa.list_(pa.field("element", pa.list_(pa.field("element", pt, False)), False))
geom = pa.array([[[{"x": x, "y": y} for x, y in ring] for ring in p] for p in polys], type=geom_t)
bbox = pa.array([{"xmin": min(x for x, _ in p[0]), "ymin": min(y for _, y in p[0]),
                  "xmax": max(x for x, _ in p[0]), "ymax": max(y for _, y in p[0])} for p in polys])
meta = {"geo": json.dumps({"primary_column": "geometry", "columns": {"geometry": {"encoding": "polygon"}}, "version": "1.1.0"})}
field = pa.field("geometry", geom_t, True, metadata={"ARROW:extension:name": "geoarrow.polygon"})
t = pa.table([geom, pa.array(range(len(polys)), pa.int64()), bbox],
             schema=pa.schema([field, pa.field("fid", pa.int64()), pa.field("bbox", bbox.type)], metadata=meta))
pq.write_table(t, out, row_group_size=1, compression="zstd", write_statistics=True)
print(pq.ParquetFile(out).metadata)
