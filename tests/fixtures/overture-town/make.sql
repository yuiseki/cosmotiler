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

COPY (SELECT id, subtype, class, country, population::INTEGER AS population, wikidata, {'primary': n::VARCHAR, 'common': common::MAP(VARCHAR, VARCHAR)} AS names, ST_Point(5 + 0.5 * row_number() OVER (), 43.738) AS geometry FROM (VALUES
  ('a', 'locality', 'city', 'FR', 700000, NULL, 'Big City', NULL),
  ('b', 'locality', 'town', 'FR', NULL, NULL, 'Little Town', NULL),
  ('c', 'locality', 'village', 'FR', 300, NULL, 'Village', NULL),
  ('d', 'macrohood', NULL, 'FR', NULL, NULL, 'Quarter', NULL),
  ('e', 'microhood', NULL, 'FR', NULL, NULL, 'Block', NULL),
  ('f', 'country', NULL, 'JP', 127360000, 'Q17', '日本', MAP {'en': 'Japan', 'ja': '日本', 'zh': '日本国', 'tlh': 'nIpon'}),
  ('g', 'locality', 'city', 'FR', NULL, NULL, NULL, NULL),
  ('h', 'dependency', NULL, 'XX', NULL, NULL, 'Dependency', NULL),
  ('i', 'region', NULL, 'US', 1939033, NULL, 'Some State', NULL),
  ('j', 'region', NULL, 'JP', 900000, NULL, 'Some Prefecture', NULL),
  ('k', 'locality', 'hamlet', 'FR', NULL, NULL, 'Hamlet', NULL),
  ('l', 'locality', NULL, 'FR', NULL, NULL, 'Nowhere', NULL),
  ('m', 'county', NULL, 'FR', NULL, NULL, 'County', NULL)
) v(id, subtype, class, country, population, wikidata, n, common)) TO 'theme=divisions/type=division/part.parquet' (FORMAT parquet);

COPY (SELECT id, subtype, admin_level::INTEGER AS admin_level, class, is_land, NOT is_land AS is_territorial, is_disputed, ST_GeomFromText('LINESTRING(7 ' || y || ', 7.5 ' || y || ', 8 ' || y || ')') AS geometry FROM (VALUES
  ('a', 'country', 1, 'land', true, false, 43.76), ('b', 'country', 1, 'land', true, true, 43.77), ('c', 'country', 1, 'maritime', false, false, 43.78),
  ('d', 'region', 1, 'land', true, false, 43.79), ('e', 'county', 2, 'land', true, false, 43.80)
) v(id, subtype, admin_level, class, is_land, is_disputed, y)) TO 'theme=divisions/type=division_boundary/part.parquet' (FORMAT parquet);

COPY (SELECT id, height, num_floors::INTEGER AS num_floors, level::INTEGER AS level, box(7.41 + 0.002 * row_number() OVER (), 43.74, 0.001) AS geometry FROM (VALUES
  ('a', 12.3456::DOUBLE, 9, NULL), ('b', NULL, 4, -1), ('c', NULL, NULL, NULL)
) v(id, height, num_floors, level)) TO 'theme=buildings/type=building/part.parquet' (FORMAT parquet);
COPY (SELECT id, 40.0::DOUBLE AS height, 12.0::DOUBLE AS min_height, box(7.41, 43.744, 0.001) AS geometry FROM (VALUES ('a')) v(id)) TO 'theme=buildings/type=building_part/part.parquet' (FORMAT parquet);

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
