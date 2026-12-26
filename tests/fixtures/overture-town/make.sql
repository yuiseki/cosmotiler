-- An invented town in the columns of Overture Maps that the Protomaps schema reads.
-- Run in this folder: duckdb < make.sql
INSTALL spatial; LOAD spatial;
CREATE TYPE flag AS STRUCT("values" VARCHAR[], "between" DOUBLE[]);
CREATE TYPE lvl AS STRUCT("value" INTEGER, "between" DOUBLE[]);
CREATE TYPE deny AS STRUCT(access_type VARCHAR, "when" STRUCT(heading VARCHAR), "between" DOUBLE[]);
CREATE MACRO named(n) AS {'primary': n::VARCHAR};
-- A square of `s` degrees with its lower left corner at x, y.
CREATE MACRO box(x, y, s) AS ST_MakeEnvelope(x, y, x + s, y + s);
CREATE MACRO road(y) AS ST_GeomFromText('LINESTRING(7.0 ' || y || ', 7.5 ' || y || ', 8.0 ' || y || ')');

COPY (SELECT id, subtype, class, subclass, named(n) AS names, road_flags::flag[] AS road_flags, NULL::flag[] AS rail_flags,
  access_restrictions::deny[] AS access_restrictions, level_rules::lvl[] AS level_rules, road(43.730 + 0.001 * row_number() OVER ()) AS geometry FROM (VALUES
  ('motorway', 'road', 'motorway', NULL, 'Nimitz Freeway', NULL, [{'access_type': 'denied', 'when': {'heading': 'backward'}, 'between': NULL}], NULL),
  ('link', 'road', 'trunk', 'link', NULL, [{'values': ['is_link'], 'between': NULL}], NULL, NULL),
  ('service', 'road', 'service', 'driveway', 'Derby Street', NULL, NULL, NULL),
  ('sidewalk', 'road', 'footway', 'sidewalk', NULL, NULL, NULL, NULL),
  ('split', 'road', 'primary', NULL, 'Split Street', [{'values': ['is_bridge'], 'between': [0.25, 0.5]}], [{'access_type': 'denied', 'when': {'heading': 'backward'}, 'between': [0.5, 1.0]}], [{'value': 1, 'between': [0.25, 0.5]}]),
  ('forward', 'road', 'residential', NULL, 'Forward Street', NULL, [{'access_type': 'denied', 'when': {'heading': 'forward'}, 'between': NULL}], NULL),
  ('classless', 'road', NULL, NULL, 'No Class', NULL, NULL, NULL),
  ('tram', 'rail', 'tram', NULL, 'Line 1', NULL, NULL, NULL),
  ('rail', 'rail', 'standard_gauge', NULL, 'Main Line', NULL, NULL, NULL),
  ('ferry', 'water', NULL, NULL, 'Harbour Ferry', NULL, NULL, NULL)
) v(id, subtype, class, subclass, n, road_flags, access_restrictions, level_rules)) TO 'theme=transportation/type=segment/part.parquet' (FORMAT parquet);

COPY (SELECT id, basic_category, {'primary': category} AS categories, confidence::DOUBLE AS confidence, named(n) AS names, ST_Point(7.41 + 0.001 * row_number() OVER (), 43.735) AS geometry FROM (VALUES
  ('a', 'hospital', 'hospital', 0.99, 'General'),
  ('b', 'airport', 'airport', 0.9, 'Heliport'),
  ('c', 'accommodation', 'hostel', 0.8, 'Hostel'),
  ('d', 'accommodation', 'resort', 0.8, 'Resort'),
  ('e', 'grocery_store', 'grocery_store', 0.7, 'Market'),
  ('f', 'restaurant', 'restaurant', 0.64, 'Unsure'),
  ('g', NULL, NULL, 0.99, 'No Category'),
  ('h', 'hospital', 'hospital', 0.7, 'Clinic')
) v(id, basic_category, category, confidence, n)) TO 'theme=places/type=place/part.parquet' (FORMAT parquet);

COPY (SELECT id, subtype, class, population::INTEGER AS population, wikidata, named(n) AS names, ST_Point(5 + 0.5 * row_number() OVER (), 43.738) AS geometry FROM (VALUES
  ('a', 'locality', 'city', 700000, NULL, 'Big City'),
  ('b', 'locality', 'town', NULL, NULL, 'Little Town'),
  ('c', 'locality', 'village', 300, NULL, 'Village'),
  ('d', 'macrohood', NULL, NULL, NULL, 'Quarter'),
  ('e', 'microhood', NULL, NULL, NULL, 'Block'),
  ('f', 'country', NULL, 38857, 'Q235', 'Country'),
  ('g', 'locality', 'city', NULL, NULL, NULL)
) v(id, subtype, class, population, wikidata, n)) TO 'theme=divisions/type=division/part.parquet' (FORMAT parquet);

COPY (SELECT id, box(7.41 + 0.002 * row_number() OVER (), 43.74, 0.001) AS geometry FROM (VALUES ('a')) v(id)) TO 'theme=buildings/type=building/part.parquet' (FORMAT parquet);
COPY (SELECT id, box(7.41, 43.744, 0.001) AS geometry FROM (VALUES ('a')) v(id)) TO 'theme=buildings/type=building_part/part.parquet' (FORMAT parquet);

COPY (SELECT id, subtype, class, g AS geometry FROM (VALUES
  ('a', 'land', 'land', box(7.40, 43.72, 0.03)),
  ('b', 'forest', 'wood', box(7.405, 43.725, 0.003)),
  ('c', 'shrub', 'shrub', box(7.409, 43.725, 0.003)),
  ('d', 'physical', 'cliff', box(7.413, 43.725, 0.003)),
  ('e', 'tree', 'tree', ST_Point(7.41, 43.73))
) v(id, subtype, class, g)) TO 'theme=base/type=land/part.parquet' (FORMAT parquet);
COPY (SELECT id, subtype, class, g AS geometry FROM (VALUES
  ('a', 'park', 'park', box(7.417, 43.725, 0.003)),
  ('b', 'recreation', 'track', ST_GeomFromText('LINESTRING(7.41 43.75, 7.42 43.75)'))
) v(id, subtype, class, g)) TO 'theme=base/type=land_use/part.parquet' (FORMAT parquet);
COPY (SELECT id, subtype, {'min_zoom': 8, 'max_zoom': 15} AS cartography, g AS geometry FROM (VALUES
  ('a', 'mangrove', box(7.0, 43.0, 1.0)), ('b', 'crop', box(8.0, 43.0, 1.0))
) v(id, subtype, g)) TO 'theme=base/type=land_cover/part.parquet' (FORMAT parquet);
COPY (SELECT id, subtype, class, named(n) AS names, g AS geometry FROM (VALUES
  ('a', 'lake', 'lake', 'Blue Lake', box(7.421, 43.725, 0.003)),
  ('b', 'river', 'river', 'Long River', ST_GeomFromText('LINESTRING(7.41 43.751, 7.42 43.751)'))
) v(id, subtype, class, n, g)) TO 'theme=base/type=water/part.parquet' (FORMAT parquet);
COPY (SELECT id, subtype, class, named(NULL) AS names, g AS geometry FROM (VALUES
  ('a', 'airport', 'runway', ST_GeomFromText('LINESTRING(7.3 43.752, 7.5 43.752)')),
  ('b', 'airport', 'taxilane', ST_GeomFromText('LINESTRING(7.3 43.753, 7.5 43.753)')),
  ('c', 'airport', 'runway', box(7.425, 43.725, 0.003)),
  ('d', 'power', 'power_line', ST_GeomFromText('LINESTRING(7.41 43.754, 7.42 43.754)'))
) v(id, subtype, class, g)) TO 'theme=base/type=infrastructure/part.parquet' (FORMAT parquet);

-- All of it in one file, the theme and type as columns.
COPY (SELECT * FROM read_parquet('theme=*/type=*/part.parquet', hive_partitioning = true, union_by_name = true) ORDER BY theme, type, id) TO '../overture-town.parquet' (FORMAT parquet);
