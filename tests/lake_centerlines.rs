// Lake centerlines (Planetiler's lake_centerline.parquet): the lines OpenMapTiles' `water_name`
// labels large lakes and bays along, joined to the water polygons by their OpenStreetMap id.
//
// tests/fixtures/lake-town.osm has three waters about 2 km long: way 301 "Long Lake", relation 401
// "Wide Bay" and way 303 "Bare Lake". tests/fixtures/lake-centerlines.parquet
// (make_lake_centerlines.py) has two lines for 301, one for the relation (as -401) and one far away
// for 999, one line per row group.

use std::path::Path;

use cosmotiler::core::projection::WebMercator;
use cosmotiler::geom::Rect;
use cosmotiler::lake_centerlines;
use cosmotiler::openmaptiles::OpenMapTiles;
use cosmotiler::osm;
use cosmotiler::props::Val;
use cosmotiler::schema::{Draw, Schema, Shape};
use cosmotiler::spill::Spill;
use cosmotiler::tiler::{self, TileGeom};

const LINES: &str = "tests/fixtures/lake-centerlines.parquet";
const TOWN: &str = "tests/fixtures/lake-town.osm.pbf";
const TOWN_BOUNDS: Rect = Rect { x0: 9.99, y0: 49.99, x1: 10.04, y1: 50.04 };

#[test]
fn lines_are_read_by_the_id_of_their_water() {
    let (lines, st) = lake_centerlines::read(Path::new(LINES), None).unwrap();
    assert_eq!((st.row_groups, st.row_groups_read, st.rows_read), (4, 4, 4));
    assert_eq!(lines.len(), 3);
    assert_eq!(lines[&301].len(), 2, "the two lines of way 301 are kept together");
    assert_eq!(lines[&301][0], vec![[10.002, 50.0025], [10.015, 50.0025]]);
    assert_eq!(lines[&401].len(), 1, "a relation's negative id is taken as positive");
    assert_eq!(lines[&401][0].len(), 3);
    assert_eq!(lines[&999][0][1], [20.1, 60.0]);
}

#[test]
fn row_groups_outside_the_bounds_are_not_read() {
    let (lines, st) = lake_centerlines::read(Path::new(LINES), Some(TOWN_BOUNDS)).unwrap();
    assert_eq!((st.row_groups, st.row_groups_read), (4, 3));
    assert!(lines.contains_key(&301) && lines.contains_key(&401) && !lines.contains_key(&999));
}

/// The `water_name` features of the town at zoom `z` of a run up to zoom 14: (name, class,
/// geometry kind), sorted.
fn water_names(z: u8, centerlines: bool) -> Vec<(String, String, &'static str)> {
    let schema = OpenMapTiles::new();
    if centerlines {
        assert!(schema.reads_lake_centerlines());
        schema.keep_lake_centerlines(lake_centerlines::read(Path::new(LINES), Some(TOWN_BOUNDS)).unwrap().0);
    }
    let schema: &dyn Schema = &schema;
    let dir = tempfile::tempdir().unwrap();
    let mut spill = Spill::create(dir.path()).unwrap();
    let (props, _) = osm::read_schema_with(schema, &WebMercator, Path::new(TOWN), dir.path(), z, 14, vec![], &mut spill).unwrap();
    let layer = schema.layers().iter().position(|l| *l == "water_name").unwrap() as u8;
    let mut out = vec![];
    for b in spill.finish().unwrap().iter() {
        let tiler::Tiled { tiles, props: tp } = tiler::group(b.read().unwrap(), &props);
        for (_, fs) in tiles.iter().filter(|(key, _)| key.0 == z) {
            for f in fs.iter().filter(|f| f.layer == layer) {
                let p = &tp[f.props as usize];
                let s = |k: &str| match p.get(k) {
                    Some(Val::Str(s)) => s.to_string(),
                    other => panic!("{k}: {other:?}"),
                };
                let g = match f.geom {
                    TileGeom::Points(_) => unreachable!("only house numbers are joined"),
                    TileGeom::Point(_) => "point",
                    TileGeom::Lines(_) => "line",
                    TileGeom::Polygons(_) | TileGeom::Full { .. } => "polygon",
                };
                out.push((s("name"), s("class"), g));
            }
        }
    }
    out.sort();
    out.dedup();
    out
}

fn row(name: &str, class: &str, geom: &'static str) -> (String, String, &'static str) {
    (name.to_string(), class.to_string(), geom)
}

#[test]
fn without_centerlines_each_water_has_a_point() {
    assert_eq!(water_names(14, false), vec![row("Bare Lake", "lake", "point"), row("Long Lake", "lake", "point"), row("Wide Bay", "bay", "point")]);
}

#[test]
fn a_water_with_a_centerline_is_labelled_along_it() {
    // The way by its id, the multipolygon by its relation's; the lake without a line keeps its point.
    assert_eq!(water_names(14, true), vec![row("Bare Lake", "lake", "point"), row("Long Lake", "lake", "line"), row("Wide Bay", "bay", "line")]);
}

#[test]
fn a_centerline_shorter_than_its_name_is_left_out_up_to_zoom_13() {
    // About 0.93 km and 1.86 km long: 76 and 152 pixels at zoom 13, 38 and 76 at zoom 12, 19 and 38
    // at zoom 11. "Long Lake" needs 54 pixels a line (6 a letter), "Wide Bay" 48.
    assert_eq!(water_names(13, true), vec![row("Long Lake", "lake", "line"), row("Wide Bay", "bay", "line")]);
    assert_eq!(water_names(12, true), vec![row("Wide Bay", "bay", "line")]);
    assert_eq!(water_names(11, true), vec![]);
}

/// What `water_name` makes of a named water of this id, 10% of the world across (128 pixels at
/// zoom 3): (how it is drawn, first zoom, last zoom).
fn made(schema: &OpenMapTiles, id: i64, natural: &str) -> Vec<(Draw, u8, u8)> {
    let layer = schema.layers().iter().position(|l| *l == "water_name").unwrap() as u8;
    let shape = Shape { id, area_world: 0.01, ..Shape::polygon(1e12) };
    let made = schema.relation(&[("type", "multipolygon"), ("natural", natural), ("name", "Wide Water")], shape);
    made.into_iter().filter(|(c, _)| c.layer == layer).map(|(c, d)| (d, c.min, c.max)).collect()
}

#[test]
fn a_bay_keeps_its_point_below_its_centerline_and_a_lake_does_not() {
    let schema = OpenMapTiles::new();
    schema.keep_lake_centerlines(lake_centerlines::read(Path::new(LINES), None).unwrap().0);
    // A lake's line starts at zoom 3 as its point would: the point goes.
    assert_eq!(made(&schema, 301, "water"), vec![(Draw::KeptLines, 3, u8::MAX)]);
    // A bay's line starts at zoom 9: its point stays below.
    assert_eq!(made(&schema, 401, "bay"), vec![(Draw::KeptLines, 9, u8::MAX), (Draw::PointOnSurface, 3, 8)]);
    assert_eq!(made(&schema, 402, "bay"), vec![(Draw::PointOnSurface, 3, u8::MAX)], "no centerline: the point at every zoom");
}
