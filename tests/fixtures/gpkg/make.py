"""Write tiny.gpkg, the GeoPackage tests/gpkg.rs reads (run: python3 -I make.py tiny.gpkg).

It is made with Python's own sqlite3 and GeoPackage blobs written by hand, to exercise what a
reader of SQLite's file format meets: interior pages (many rows on small pages), payloads that
overflow onto other pages (a long text), an INTEGER PRIMARY KEY column (stored as NULL, read
from the rowid), a column added later (missing from old rows), every kind of value, and
geometries in both byte orders, with and without an envelope, with Z, and of every type.
"""

import sqlite3
import struct
import sys


def gp(wkb, little=True, envelope=None):
    """A GeoPackage geometry blob around a WKB."""
    flags = (1 if little else 0) | ((1 << 1) if envelope else 0)
    e = "<" if little else ">"
    head = b"GP" + bytes([0, flags]) + struct.pack(e + "i", 4326)
    if envelope:
        head += struct.pack(e + "4d", *envelope)
    return head + wkb


def ring(pts, e):
    return struct.pack(e + "I", len(pts)) + b"".join(struct.pack(e + "2d", *p) for p in pts)


def point(x, y, e="<"):
    return bytes([1 if e == "<" else 0]) + struct.pack(e + "I2d", 1, x, y)


def line(pts, e="<"):
    return bytes([1 if e == "<" else 0]) + struct.pack(e + "I", 2) + ring(pts, e)


def polygon(rings, e="<"):
    return bytes([1 if e == "<" else 0]) + struct.pack(e + "II", 3, len(rings)) + b"".join(ring(r, e) for r in rings)


def multi(ty, parts, e="<"):
    return bytes([1 if e == "<" else 0]) + struct.pack(e + "II", ty, len(parts)) + b"".join(parts)


def point_z(x, y, z):
    return bytes([1]) + struct.pack("<I3d", 1001, x, y, z)


out = sys.argv[1]
db = sqlite3.connect(out)
db.execute("PRAGMA page_size = 512")
db.execute("CREATE TABLE gpkg_contents (table_name TEXT NOT NULL PRIMARY KEY, data_type TEXT NOT NULL, srs_id INTEGER)")
db.execute("CREATE TABLE gpkg_geometry_columns (table_name TEXT NOT NULL, column_name TEXT NOT NULL, geometry_type_name TEXT NOT NULL, srs_id INTEGER NOT NULL, z TINYINT NOT NULL, m TINYINT NOT NULL, CONSTRAINT pk_geom_cols PRIMARY KEY (table_name, column_name))")
db.execute("INSERT INTO gpkg_contents VALUES ('things', 'features', 4326), ('many', 'features', 4326)")
db.execute("INSERT INTO gpkg_geometry_columns VALUES ('things', 'geom', 'GEOMETRY', 4326, 0, 0), ('many', 'shape', 'POINT', 4326, 0, 0)")

db.execute('CREATE TABLE "things" ( "fid" INTEGER PRIMARY KEY AUTOINCREMENT NOT NULL, "geom" GEOMETRY, "NAME" TEXT(80), "min_zoom" REAL, "scalerank" INTEGER, CONSTRAINT x UNIQUE ("NAME"))')
# A clockwise exterior with a counter-clockwise hole: the reader makes exteriors counter-clockwise.
square_cw = [(0, 0), (0, 10), (10, 10), (10, 0), (0, 0)]
hole_ccw = [(2, 2), (4, 2), (4, 4), (2, 4), (2, 2)]
rows = [
    (gp(polygon([square_cw, hole_ccw]), envelope=(0, 10, 0, 10)), "Square", 1.7, 3),
    (gp(multi(5, [line([(0, 0), (1, 1)], ">"), line([(2, 2), (3, 3), (4, 2)], ">")], ">"), little=False), "Lines", None, -2),
    (gp(point_z(5.5, -3.25, 100.0)), "Peak", 0.0, 0),
    (gp(multi(6, [polygon([[(20, 20), (21, 20), (21, 21), (20, 21), (20, 20)]]), polygon([[(30, 30), (31, 30), (31, 31), (30, 31), (30, 30)]])])), "Islands", 5.0, 70000),
    (gp(multi(7, [point(1, 2), line([(3, 4), (5, 6)])])), "Collection", None, None),
    (None, "No geometry", None, None),
]
db.executemany('INSERT INTO "things" ("geom", "NAME", "min_zoom", "scalerank") VALUES (?, ?, ?, ?)', rows)
db.execute('ALTER TABLE "things" ADD COLUMN "added" TEXT')
db.execute('INSERT INTO "things" ("geom", "NAME", "added") VALUES (?, ?, ?)', (gp(point(7, 8)), "Long " + "x" * 3000, "later"))

db.execute('CREATE TABLE many (id INTEGER PRIMARY KEY, shape BLOB, n INTEGER, big INTEGER, label TEXT)')
db.executemany("INSERT INTO many VALUES (?, ?, ?, ?, ?)", [(i * 3, gp(point(i, -i)), i, i * 1_000_000_007, f"row {i}") for i in range(1, 801)])
db.commit()
db.execute("VACUUM")
db.close()
