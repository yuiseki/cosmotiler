//! OpenMapTiles' post-processing of a tile's features, as Planetiler's OpenMapTiles profile does
//! it (planetiler-openmaptiles, BSD-3-Clause): lines and polygons of the same attributes merged.

use cosmotiler::openmaptiles::layer;
use cosmotiler::props::{Props, TileProps};
use cosmotiler::schema::{self, Schema};
use cosmotiler::tiler::{TileFeature, TileGeom};

fn omt() -> &'static dyn Schema {
    schema::by_name("openmaptiles").unwrap()
}

/// A square of `d` pixels at (`x`, `y`) pixels.
fn sq(x: f64, y: f64, d: f64) -> Vec<Vec<[i32; 2]>> {
    let u = |v: f64| (v * 16.0).round() as i32;
    vec![vec![[u(x), u(y)], [u(x + d), u(y)], [u(x + d), u(y + d)], [u(x), u(y + d)], [u(x), u(y)]]]
}

fn polygons(fs: &[TileFeature], l: &str) -> usize {
    fs.iter().filter(|f| f.layer == layer(l)).map(|f| if let TileGeom::Polygons(ps) = &f.geom { ps.len() } else { 0 }).sum()
}

fn lines(fs: &[TileFeature], l: &str) -> usize {
    fs.iter().filter(|f| f.layer == layer(l)).map(|f| if let TileGeom::Lines(ls) = &f.geom { ls.len() } else { 0 }).sum()
}

fn run(zoom: u8, props: &[Props], fs: Vec<TileFeature>) -> Vec<TileFeature> {
    omt().tile(zoom, 14, fs, &mut TileProps::new(props))
}

#[test]
fn residential_areas_close_together_merge_up_to_zoom_12() {
    let props = vec![Props::new().with("class", "residential"), Props::new().with("class", "commercial")];
    // Gaps of 0.05 px: under the 0.1 px Planetiler merges across from zoom 9.
    let fs = || {
        vec![
            TileFeature { layer: layer("landuse"), props: 0, geom: TileGeom::Polygons(vec![sq(10.0, 10.0, 4.0), sq(14.05, 10.0, 4.0)]) },
            TileFeature { layer: layer("landuse"), props: 1, geom: TileGeom::Polygons(vec![sq(40.0, 10.0, 4.0), sq(44.05, 10.0, 4.0)]) },
        ]
    };
    assert_eq!(polygons(&run(10, &props, fs()), "landuse"), 3);
    assert_eq!(polygons(&run(13, &props, fs()), "landuse"), 4);
}

#[test]
fn buildings_merge_at_zoom_13_only() {
    let props = vec![Props::new()];
    let fs = || vec![TileFeature { layer: layer("building"), props: 0, geom: TileGeom::Polygons(vec![sq(10.0, 10.0, 4.0), sq(14.25, 10.0, 4.0)]) }];
    assert_eq!(polygons(&run(13, &props, fs()), "building"), 1);
    assert_eq!(polygons(&run(14, &props, fs()), "building"), 2);
}

#[test]
fn overlapping_water_merges() {
    let props = vec![Props::new().with("class", "lake")];
    let fs = vec![TileFeature { layer: layer("water"), props: 0, geom: TileGeom::Polygons(vec![sq(10.0, 10.0, 4.0), sq(12.0, 10.0, 4.0)]) }];
    assert_eq!(polygons(&run(10, &props, fs), "water"), 1);
}

#[test]
fn boundary_and_road_lines_that_meet_merge() {
    let props = vec![Props::new().with("admin_level", 2i64), Props::new().with("class", "primary")];
    let a = vec![[0, 0], [800, 0]];
    let b = vec![[800, 0], [1600, 300]];
    let fs = vec![
        TileFeature { layer: layer("boundary"), props: 0, geom: TileGeom::Lines(vec![a.clone(), b.clone()]) },
        TileFeature { layer: layer("transportation"), props: 1, geom: TileGeom::Lines(vec![b.clone(), a.clone()]) },
    ];
    let out = run(10, &props, fs);
    assert_eq!(lines(&out, "boundary"), 1);
    assert_eq!(lines(&out, "transportation"), 1);
}

#[test]
fn short_waterways_go_from_zoom_9_to_11_after_merging() {
    // At zoom 10, 4 km is about 26 pixels: a 20-pixel stream goes, a 40-pixel one stays, and two
    // 20-pixel halves that meet make 40 and stay. At zoom 12 nothing is dropped.
    let props = vec![Props::new().with("class", "stream")];
    let px = |v: i32| v * 16;
    let fs = || {
        vec![TileFeature {
            layer: layer("waterway"),
            props: 0,
            geom: TileGeom::Lines(vec![
                vec![[0, px(10)], [px(20), px(10)]],
                vec![[0, px(50)], [px(40), px(50)]],
                vec![[0, px(90)], [px(20), px(90)]],
                vec![[px(20), px(90)], [px(40), px(90)]],
            ]),
        }]
    };
    assert_eq!(lines(&run(10, &props, fs()), "waterway"), 2);
    assert_eq!(lines(&run(12, &props, fs()), "waterway"), 4);
}

#[test]
fn a_tag_is_true_unless_it_is_empty_0_false_or_no_as_imposm_reads_it() {
    use cosmotiler::openmaptiles::util::truthy;
    for (val, want) in [("yes", true), ("culvert", true), ("building_passage", true), ("1", true), ("-1", true), ("no", false), ("false", false), ("0", false), ("", false)] {
        assert_eq!(truthy(&[("tunnel", val)], "tunnel"), want, "{val}");
    }
    assert!(!truthy(&[], "tunnel"));
}

#[test]
fn a_lake_is_named_where_it_is_128_pixels_across_and_at_zoom_14_at_the_latest() {
    use cosmotiler::schema::Shape;
    let lake = |px_at_13: f64| {
        let side = px_at_13 / 256.0 / 8192.0;
        let shape = Shape { polygon: true, area_world: side * side, bbox_world: side * side, ..Default::default() };
        let made = omt().way(&[("natural", "water"), ("name", "Pond")], shape);
        made.iter().find(|(c, _)| c.layer == layer("water_name")).map(|(c, _)| c.min)
    };
    // 100 pixels across at zoom 13: under Planetiler's 128 at and below 13, so from 14.
    assert_eq!(lake(100.0), Some(14));
    // 1024 pixels at 13 is 128 at 10.
    assert_eq!(lake(1024.0), Some(10));
}

#[test]
fn an_unnamed_junction_point_stays_where_unnamed_name_lines_go() {
    // At zooms 12 and 13 a line of transportation_name without a name or a ref goes (it has no
    // label to be long enough for); Planetiler's line merge leaves points alone.
    let props = vec![Props::new().with("class", "motorway").with("subclass", "junction"), Props::new().with("class", "primary")];
    let me = layer("transportation_name");
    let fs = vec![
        TileFeature { layer: me, props: 0, geom: TileGeom::Point([100, 100]) },
        TileFeature { layer: me, props: 1, geom: TileGeom::Lines(vec![vec![[0, 0], [4000, 0]]]) },
    ];
    let out = run(12, &props, fs);
    assert_eq!(out.len(), 1);
    assert!(matches!(out[0].geom, TileGeom::Point(_)));
}

#[test]
fn name_lines_take_a_wider_buffer_from_zoom_6_to_11() {
    // Planetiler's setBufferPixelOverrides(MIN_LENGTH): at these zooms a name line is cut with a
    // buffer as wide as the length it must have (20 km at zooms 6 and 7, 14 km at 8, 8 km at 9,
    // 4 km at 10 and 2 km at 11, in pixels at the equator), so that a line reaching the edge is
    // measured with what follows it in the next tile.
    let me = layer("transportation_name");
    assert_eq!(omt().buffer_px(me), 8.0);
    let at = |z: u8| omt().buffer_px_at(me, z);
    assert!((at(6) - 8.18).abs() < 0.01, "{}", at(6));
    assert!((at(7) - 16.35).abs() < 0.01, "{}", at(7));
    assert!((at(8) - 22.89).abs() < 0.01, "{}", at(8));
    assert!((at(9) - 26.16).abs() < 0.01, "{}", at(9));
    assert!((at(11) - 26.16).abs() < 0.01, "{}", at(11));
    assert_eq!(at(5), 8.0);
    assert_eq!(at(12), 8.0);
    // Other layers keep their one buffer.
    let water = layer("water");
    assert_eq!(omt().buffer_px_at(water, 8), omt().buffer_px(water));
}

#[test]
fn a_name_line_long_enough_with_its_wider_buffer_stays_and_is_trimmed_to_8_pixels() {
    // Zoom 8: a name line must be 22.9 pixels long. This one has 6 pixels in the tile and 20
    // beyond its right edge. It stays, and of what lies beyond the 8-pixel buffer only the first
    // point after it is kept (Planetiler's removeDetailOutsideTile).
    let props = vec![Props::new().with("class", "trunk").with("name", "Route")];
    let me = layer("transportation_name");
    let u = |x: f64, y: f64| [(x * 16.0) as i32, (y * 16.0) as i32];
    let line = vec![u(250.0, 100.0), u(262.0, 104.0), u(270.0, 100.0), u(276.0, 104.0)];
    let out = run(8, &props, vec![TileFeature { layer: me, props: 0, geom: TileGeom::Lines(vec![line]) }]);
    assert_eq!(out.len(), 1);
    let TileGeom::Lines(ls) = &out[0].geom else { panic!("{:?}", out[0].geom) };
    assert_eq!(ls.len(), 1);
    let mut xs: Vec<i32> = ls[0].iter().map(|p| p[0]).collect();
    xs.sort();
    assert_eq!(xs, vec![250 * 16, 262 * 16, 270 * 16]);

    // A line wholly beyond the 8-pixel buffer goes, however long.
    let far = vec![u(266.0, 100.0), u(272.0, 130.0), u(266.0, 160.0)];
    let out = run(8, &props, vec![TileFeature { layer: me, props: 0, geom: TileGeom::Lines(vec![far]) }]);
    assert!(out.is_empty(), "{out:?}");

    // One too short even with what lies in the wider buffer goes.
    let short = vec![u(250.0, 100.0), u(262.0, 104.0)];
    let out = run(8, &props, vec![TileFeature { layer: me, props: 0, geom: TileGeom::Lines(vec![short]) }]);
    assert!(out.is_empty(), "{out:?}");
}

#[test]
fn a_junction_point_beyond_the_8_pixel_buffer_goes() {
    // Points keep Planetiler's 8-pixel buffer at zooms 10 and 11 too.
    let props = vec![Props::new().with("class", "motorway").with("subclass", "junction")];
    let me = layer("transportation_name");
    let fs = vec![
        TileFeature { layer: me, props: 0, geom: TileGeom::Point([4096 + 100, 100]) },
        TileFeature { layer: me, props: 0, geom: TileGeom::Point([4096 + 300, 100]) },
        TileFeature { layer: me, props: 0, geom: TileGeom::Point([100, -200]) },
    ];
    let out = run(10, &props, fs);
    assert_eq!(out.len(), 1);
    assert!(matches!(out[0].geom, TileGeom::Point([4196, 100])));
}

#[test]
fn land_cover_merges_by_zoom_and_by_the_number_of_points_of_wood() {
    // Three pairs of overlapping squares: wood, wood told to have few points, and grass.
    let wood = Props::new().with("class", "wood").with("subclass", "wood");
    let few = omt().few_points(layer("landcover"), &wood).unwrap().props;
    let grass = Props::new().with("class", "grass").with("subclass", "park");
    let props = vec![wood, few, grass];
    let me = layer("landcover");
    let pair = |x: f64| TileGeom::Polygons(vec![sq(x, 10.0, 8.0), sq(x + 4.0, 10.0, 8.0)]);
    let fs = |with_few: bool| {
        let mut v = vec![TileFeature { layer: me, props: 0, geom: pair(10.0) }, TileFeature { layer: me, props: 2, geom: pair(110.0) }];
        if with_few {
            v.push(TileFeature { layer: me, props: 1, geom: pair(60.0) });
        }
        v
    };
    let parts = |zoom: u8, with_few: bool| -> Vec<usize> {
        let mut tp = TileProps::new(&props);
        let out = omt().tile(zoom, 14, fs(with_few), &mut tp);
        out.iter().map(|f| {
            assert_eq!(tp.get(f.props).attrs.len(), 2, "only class and subclass are written: {:?}", tp.get(f.props));
            if let TileGeom::Polygons(ps) = &f.geom { ps.len() } else { 0 }
        }).collect()
    };
    // Zoom 7: every subclass merges. (Wood is not told apart by its points there.)
    assert_eq!(parts(7, false), vec![1, 1]);
    // Zooms 8 and 9: wood merges, each kind on its own; grass does not.
    assert_eq!(parts(9, true), vec![1, 2, 1]);
    // Zooms 10 to 13: only wood of few points merges.
    assert_eq!(parts(12, true), vec![2, 2, 1]);
    // Zoom 14 and below 7: nothing merges.
    assert_eq!(parts(14, false), vec![2, 2]);
    assert_eq!(parts(6, false), vec![2, 2]);
}
