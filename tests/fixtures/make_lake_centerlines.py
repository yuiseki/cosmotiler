# Makes tests/fixtures/lake-centerlines.parquet: the layout of Planetiler's lake_centerline.parquet
# (OSM_ID as a double, negative for relations; geoarrow.linestring of x/y structs; a bbox struct;
# zstd), one line per row group. For the waters of lake-town.osm: way 301 (two lines), relation 401
# (as -401), and a lake far away.
import sys, json
import pyarrow as pa, pyarrow.parquet as pq
out = sys.argv[1]
rows = [
    (301.0, [(10.002, 50.0025), (10.015, 50.0025)]),
    (-401.0, [(10.002, 50.0125), (10.015, 50.0130), (10.028, 50.0125)]),
    (301.0, [(10.015, 50.0025), (10.028, 50.0025)]),
    (999.0, [(20.0, 60.0), (20.1, 60.0)]),
]
pt = pa.struct([pa.field("x", pa.float64(), False), pa.field("y", pa.float64(), False)])
geom_t = pa.list_(pa.field("element", pt, False))
geom = pa.array([[{"x": x, "y": y} for x, y in l] for _, l in rows], type=geom_t)
bbox = pa.array([{"xmin": min(x for x, _ in l), "ymin": min(y for _, y in l),
                  "xmax": max(x for x, _ in l), "ymax": max(y for _, y in l)} for _, l in rows])
meta = {"geo": json.dumps({"primary_column": "geometry", "columns": {"geometry": {"encoding": "linestring"}}, "version": "1.1.0"})}
field = pa.field("geometry", geom_t, True, metadata={"ARROW:extension:name": "geoarrow.linestring"})
t = pa.table([pa.array([i for i, _ in rows], pa.float64()), geom, pa.array(range(len(rows)), pa.int64()), bbox],
             schema=pa.schema([pa.field("OSM_ID", pa.float64()), field, pa.field("fid", pa.int64()), pa.field("bbox", bbox.type)], metadata=meta))
pq.write_table(t, out, row_group_size=1, compression="zstd", write_statistics=True, use_byte_stream_split=["geometry.list.element.x", "geometry.list.element.y"], use_dictionary=False)
print(pq.ParquetFile(out).metadata)
