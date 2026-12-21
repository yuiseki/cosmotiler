# Makes tests/fixtures/wood-town.osm (turn it into .osm.pbf with `osmium cat`): three woods in the
# middle of tile 12/2162/1388.
#  - way 101 "big": a ring of 400 points about 1 km around the centre, its radius going 20 m in and
#    out from one point to the next. Simplified as Planetiler does for land cover (0.25 pixels
#    below zoom 10, 0.1 from there), it keeps all 400 points from zoom 10 and a few below.
#  - ways 102 and 103: two squares of 600 m that overlap each other; 102 overlaps the big one too.
import math, sys
out = sys.argv[1]
cx, cy = 10.0634765625, 50.035973672195496
mx, my = 111_320 * math.cos(math.radians(cy)), 111_320
nodes, ways = [], []
def way(wid, pts, tags):
    ids = []
    for x, y in pts:
        nodes.append((len(nodes) + 1, cy + y / my, cx + x / mx))
        ids.append(len(nodes))
    ways.append((wid, ids + [ids[0]], tags))
n = 400
way(101, [((1000 + (20 if i % 2 else -20)) * math.cos(2 * math.pi * i / n), (1000 + (20 if i % 2 else -20)) * math.sin(2 * math.pi * i / n)) for i in range(n)], {"natural": "wood"})
sq = lambda x, y, d: [(x, y), (x + d, y), (x + d, y + d), (x, y + d)]
way(102, sq(800, -300, 600), {"natural": "wood"})
way(103, sq(1200, -100, 600), {"landuse": "forest"})
with open(out, "w") as f:
    f.write('<?xml version="1.0" encoding="UTF-8"?>\n<osm version="0.6" generator="cosmotiler tests">\n')
    f.write(' <bounds minlat="50.01" minlon="10.03" maxlat="50.06" maxlon="10.10"/>\n')
    for i, lat, lon in nodes:
        f.write(f' <node id="{i}" version="1" timestamp="2026-01-01T00:00:00Z" lat="{lat:.7f}" lon="{lon:.7f}"/>\n')
    for wid, ids, tags in ways:
        f.write(f' <way id="{wid}" version="1" timestamp="2026-01-01T00:00:00Z">\n')
        f.writelines(f'  <nd ref="{i}"/>\n' for i in ids)
        f.writelines(f'  <tag k="{k}" v="{v}"/>\n' for k, v in tags.items())
        f.write(' </way>\n')
    f.write('</osm>\n')
