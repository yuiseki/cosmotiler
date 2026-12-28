# Makes tests/fixtures/apart-town.osm (turn it into .osm.pbf with `osmium cat`): a town of many
# objects with the same tags, near and far from each other, for which features a tile joins.
# tests/fixtures/apart-town.tsv is what Planetiler makes of it: see tests/apart_town.rs.
import math, random, sys

out = sys.argv[1]
random.seed(20261228)
cx, cy = 10.0634765625, 50.035973672195496
mx, my = 111_320 * math.cos(math.radians(cy)), 111_320
nodes, ways, rels = [], [], []


def node(x, y, tags=None):
    nodes.append((len(nodes) + 1, cy + y / my, cx + x / mx, tags or {}))
    return len(nodes)


def way(pts, tags, close=False):
    ids = [p if isinstance(p, int) else node(*p) for p in pts]
    ways.append((1000 + len(ways), ids + ids[:1] if close else ids, tags))
    return ways[-1][0]


def box(x, y, w, h, tags):
    return way([(x, y), (x + w, y), (x + w, y + h), (x, y + h)], tags, True)


# Row houses, 1 m apart, of five heights: they join at zoom 13 and below, by rounded height.
heights = [{}, {"height": "9"}, {"height": "11"}, {"building:levels": "3"}, {"height": "31", "building:colour": "red"}]
for b in range(6):
    for j in range(5):
        for i in range(12):
            box(-1400 + b * 260 + i * 11, -900 + j * 40, 10, 14, {"building": "house", **heights[(b + i // 3) % 5]})
# Detached houses, 45 m apart.
for j in range(8):
    for i in range(20):
        box(-1400 + i * 45, -500 + j * 45, 12, 10, {"building": "yes"})
# L-shaped ones, sheds of 3 m, parts, and what is not a building.
for i in range(12):
    x = -1400 + i * 60
    way([(x, 0), (x + 30, 0), (x + 30, 10), (x + 10, 10), (x + 10, 30), (x, 30)], {"building": "apartments", "building:levels": "5"}, True)
    box(x + 35, 0, 3, 3, {"building": "shed"})
    box(x, 0, 10, 10, {"building:part": "yes", "height": "20", "min_height": "9"})
    box(x + 40, 0, 10, 10, {"building": "no"})
    box(x + 40, 15, 10, 10, {"building": "yes", "location": "underground"})
# Courtyards: relations with an inner ring.
for i in range(4):
    x = -500 + i * 70
    o = box(x, 0, 60, 60, {})
    n = box(x + 15, 15, 30, 30, {})
    rels.append((len(rels) + 1, [(o, "outer"), (n, "inner")], {"type": "multipolygon", "building": "yes"}))
# A school of two buildings that is one relation.
rels.append((len(rels) + 1, [(box(-150, 0, 20, 20, {}), "outer"), (box(-100, 0, 20, 20, {}), "outer")], {"type": "multipolygon", "building": "school"}))
# Land use, land cover, parks and water: neighbours, and others far apart.
for k, (tags, d) in enumerate([
    ({"landuse": "residential"}, 200), ({"landuse": "farmland"}, 200), ({"landuse": "commercial"}, 150),
    ({"landuse": "cemetery"}, 100), ({"leisure": "park"}, 120), ({"natural": "wood"}, 180),
    ({"landuse": "meadow"}, 160), ({"amenity": "school"}, 90), ({"leisure": "pitch"}, 40),
    ({"natural": "water"}, 80), ({"natural": "water", "water": "pond"}, 30), ({"leisure": "nature_reserve"}, 200),
    ({"aeroway": "apron"}, 60), ({"natural": "wetland"}, 100),
]):
    for i in range(6):
        gap = 0 if i % 2 else 260
        box(200 + (i // 2) * 460 + (d if i % 2 else 0), -1300 + k * 210, d, min(d, 180), tags)
# Streets: end to end with the same tags, one-way ones too, and named ones.
for k, tags in enumerate([
    {"highway": "residential"}, {"highway": "residential", "oneway": "yes"}, {"highway": "primary", "ref": "B 1"},
    {"highway": "secondary", "name": "High Street"}, {"highway": "service"}, {"highway": "footway"},
    {"highway": "motorway", "ref": "A 7", "oneway": "yes"}, {"railway": "rail"}, {"waterway": "stream"},
    {"waterway": "river", "name": "Main"}, {"waterway": "ditch"}, {"aeroway": "taxiway"},
]):
    y = 200 + k * 60
    joints = [node(-1400 + i * 150, y + (i % 2) * 15) for i in range(9)]
    for a, b in zip(joints, joints[1:]):
        way([a, b], tags)
    # And some of 8 m.
    for i in range(4):
        way([(-100 + i * 50, y), (-92 + i * 50, y)], tags)
# Points: the same house number twice in a street, shops, stations, places.
for i in range(30):
    node(-1400 + i * 20, 1000, {"addr:housenumber": str(i % 10 + 1), "addr:street": "High Street" if i < 20 else "Main Street"})
for i in range(12):
    node(-1400 + i * 90, 1060, {"shop": "bakery", "name": f"Bakery {i % 3}"})
node(0, 0, {"place": "town", "name": "Apart", "population": "12000"})


# Outlines and lines of many points, north of the town, for how far each is simplified.
def blob(x, y, r, n, tags):
    at = [(2 * math.pi * i / n, r * (1 + 0.12 * math.sin(14 * math.pi * i / n) + random.uniform(-0.05, 0.05))) for i in range(n)]
    return way([(x + d * math.cos(a), y + d * math.sin(a)) for a, d in at], tags, True)


for k, tags in enumerate([
    {"natural": "water"}, {"natural": "wood"}, {"landuse": "residential"}, {"landuse": "farmland"},
    {"leisure": "park"}, {"landuse": "commercial"}, {"landuse": "meadow"},
]):
    blob(-1900 + k * 640, 1500, 230, 400, tags)
    blob(-1900 + k * 640, 1950, 120, 200, tags)
# Winding roads with a bridge of 40 m in the middle: below zoom 12 it is too short to be one.
for k, tags in enumerate([
    {"highway": "primary", "ref": "B 2"}, {"highway": "secondary"}, {"highway": "tertiary"},
    {"highway": "residential"}, {"waterway": "river", "name": "Bend"}, {"railway": "rail"},
]):
    pts = [node(-2200 + i * 10, 2150 + k * 70 + 25 * math.sin(i / 9) + random.uniform(-2, 2)) for i in range(450)]
    way(pts[:223], tags)
    way(pts[222:227], {**tags, "layer": "1", **({"bridge": "yes"} if "waterway" not in tags else {"tunnel": "yes"})})
    way(pts[226:], tags)

with open(out, "w") as f:
    f.write('<?xml version="1.0" encoding="UTF-8"?>\n<osm version="0.6" generator="cosmotiler tests">\n')
    f.write(' <bounds minlat="50.01" minlon="10.03" maxlat="50.06" maxlon="10.10"/>\n')
    v = 'version="1" timestamp="2026-01-01T00:00:00Z"'
    tag = lambda t: "".join(f'  <tag k="{k}" v="{x}"/>\n' for k, x in t.items())
    for i, lat, lon, t in nodes:
        f.write(f' <node id="{i}" {v} lat="{lat:.7f}" lon="{lon:.7f}">\n{tag(t)} </node>\n' if t else f' <node id="{i}" {v} lat="{lat:.7f}" lon="{lon:.7f}"/>\n')
    for i, ids, t in ways:
        f.write(f' <way id="{i}" {v}>\n' + "".join(f'  <nd ref="{n}"/>\n' for n in ids) + tag(t) + " </way>\n")
    for i, ms, t in rels:
        f.write(f' <relation id="{i}" {v}>\n' + "".join(f'  <member type="way" ref="{w}" role="{r}"/>\n' for w, r in ms) + tag(t) + " </relation>\n")
    f.write("</osm>\n")
