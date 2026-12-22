//! A tile's buffer: what lies within a margin outside the tile is written into it too, as
//! Planetiler does with each layer's `buffer_size` (in pixels of a 256-pixel tile). Renderers need
//! it so that an icon or a label near the edge is not cut, and lines and areas meet across tiles.

use cosmotiler::openmaptiles::layer;
use cosmotiler::schema::{self, Schema};
use cosmotiler::tiler::{self, EXTENT, FaceFeature, FaceGeom, TileGeom, cut_area, cut_area_buffered, cut_buffered};
use std::collections::BTreeMap;

const K: u8 = 4;
/// One tile of Norder 4 in face units.
const T: f64 = 1.0 / 16.0;
/// A unit of a tile's 4096 grid at Norder 4, in face units.
const U: f64 = T / EXTENT;
/// 4 pixels of a 256-pixel tile, in units of the 4096 grid.
const B4: f64 = 64.0;

fn feature(geom: FaceGeom) -> FaceFeature {
    FaceFeature { face: 0, layer: 0, props: 0, min: K, max: K, geom }
}

fn tiles(pieces: &[((u8, u8, u32, u32), TileGeom)]) -> Vec<(u32, u32)> {
    let mut t: Vec<(u32, u32)> = pieces.iter().map(|((_, _, x, y), _)| (*x, *y)).collect();
    t.sort();
    t
}

#[test]
fn a_point_near_an_edge_goes_into_the_neighbour_too() {
    // 10 units left of the edge between tiles 5 and 6, in the middle of row 3.
    let f = feature(FaceGeom::Point([6.0 * T - 10.0 * U, 3.5 * T]));
    assert_eq!(tiles(&cut_buffered(&f, K, 0.0, None, 0.0)), vec![(5, 3)]);
    let got = cut_buffered(&f, K, 0.0, None, B4);
    assert_eq!(tiles(&got), vec![(5, 3), (6, 3)]);
    for ((_, _, x, _), g) in &got {
        let TileGeom::Point(p) = g else { panic!("{g:?}") };
        assert_eq!(p[0], if *x == 5 { 4086 } else { -10 });
        assert_eq!(p[1], 2048);
    }
}

#[test]
fn a_point_near_a_corner_goes_into_three_neighbours() {
    let f = feature(FaceGeom::Point([6.0 * T + 5.0 * U, 4.0 * T - 7.0 * U]));
    assert_eq!(tiles(&cut_buffered(&f, K, 0.0, None, B4)), vec![(5, 3), (5, 4), (6, 3), (6, 4)]);
}

#[test]
fn a_point_away_from_edges_and_the_face_edge_stay_alone() {
    let f = feature(FaceGeom::Point([5.5 * T, 3.5 * T]));
    assert_eq!(tiles(&cut_buffered(&f, K, 0.0, None, B4)), vec![(5, 3)]);
    // No tile beyond the face's edge.
    let f = feature(FaceGeom::Point([3.0 * U, 3.0 * U]));
    assert_eq!(tiles(&cut_buffered(&f, K, 0.0, None, B4)), vec![(0, 0)]);
}

#[test]
fn a_line_is_cut_at_the_buffer_not_at_the_edge() {
    let y = 3.5 * T;
    let f = feature(FaceGeom::Lines(vec![vec![[5.5 * T, y], [6.5 * T, y]]]));
    let got = cut_buffered(&f, K, 0.0, None, B4);
    assert_eq!(tiles(&got), vec![(5, 3), (6, 3)]);
    for ((_, _, x, _), g) in &got {
        let TileGeom::Lines(ls) = g else { panic!("{g:?}") };
        assert_eq!(ls.len(), 1);
        let xs: Vec<i32> = ls[0].iter().map(|p| p[0]).collect();
        assert_eq!(xs, if *x == 5 { vec![2048, 4160] } else { vec![-64, 2048] });
    }
    // A line that stops within the buffer reaches the neighbour; one that stops short does not.
    let near = feature(FaceGeom::Lines(vec![vec![[5.5 * T, y], [6.0 * T - 20.0 * U, y]]]));
    assert_eq!(tiles(&cut_buffered(&near, K, 0.0, None, B4)), vec![(5, 3), (6, 3)]);
    let far = feature(FaceGeom::Lines(vec![vec![[5.5 * T, y], [6.0 * T - 100.0 * U, y]]]));
    assert_eq!(tiles(&cut_buffered(&far, K, 0.0, None, B4)), vec![(5, 3)]);
}

fn rect(x0: f64, y0: f64, x1: f64, y1: f64) -> Vec<[f64; 2]> {
    // Counter-clockwise in a y-down grid as the tiler takes outer rings.
    vec![[x0, y0], [x1, y0], [x1, y1], [x0, y1], [x0, y0]]
}

fn bounds(rings: &[Vec<[i32; 2]>]) -> [i32; 4] {
    let r = &rings[0];
    [r.iter().map(|p| p[0]).min().unwrap(), r.iter().map(|p| p[1]).min().unwrap(), r.iter().map(|p| p[0]).max().unwrap(), r.iter().map(|p| p[1]).max().unwrap()]
}

#[test]
fn a_polygon_over_many_tiles_fills_each_with_its_buffer() {
    // 2..9 x 2..9 tiles: split in halves first; the tiles inside are whole, buffer included.
    let o = rect(2.0 * T, 2.0 * T, 10.0 * T, 10.0 * T);
    let f = feature(FaceGeom::Polygons(vec![(o.clone(), vec![])]));
    let got = cut_buffered(&f, K, 0.0, None, B4);
    let by: BTreeMap<(u32, u32), Vec<[i32; 4]>> = got.iter().fold(BTreeMap::new(), |mut m, ((_, _, x, y), g)| {
        let TileGeom::Polygons(ps) = g else { panic!("{g:?}") };
        m.entry((*x, *y)).or_default().extend(ps.iter().map(|p| bounds(p)));
        m
    });
    // The tiles around it hold the 64-unit strip of it that lies in their buffer.
    assert_eq!(by.keys().next(), Some(&(1, 1)));
    assert_eq!(by.keys().last(), Some(&(10, 10)));
    assert_eq!(by[&(5, 5)], vec![[-64, -64, 4160, 4160]]);
    assert_eq!(by[&(2, 5)], vec![[0, -64, 4160, 4160]]);
    assert_eq!(by[&(1, 5)], vec![[4096, -64, 4160, 4160]]);
    assert_eq!(by[&(1, 1)], vec![[4096, 4096, 4160, 4160]]);
    assert_eq!(by.len(), 10 * 10);
}

#[test]
fn splitting_in_halves_first_does_not_change_the_buffered_tiles() {
    // An L-shaped area with a hole, cut tile by tile and split in halves first.
    let o = vec![[0.13, 0.14], [0.52, 0.14], [0.52, 0.31], [0.30, 0.31], [0.30, 0.55], [0.13, 0.55], [0.13, 0.14]];
    let h = vec![[0.17, 0.2], [0.17, 0.4], [0.24, 0.4], [0.24, 0.2], [0.17, 0.2]];
    let px = |r: &[[f64; 2]]| r.iter().map(|p| [p[0] * 16.0 * EXTENT, p[1] * 16.0 * EXTENT]).collect::<Vec<_>>();
    let (o, h) = (px(&o), px(&h));
    let area = |per: &BTreeMap<(u32, u32), Vec<Vec<Vec<[i32; 2]>>>>| -> BTreeMap<(u32, u32), i64> {
        per.iter()
            .map(|(k, ps)| {
                let a: i64 = ps.iter().flat_map(|p| p.iter()).map(|r| r.windows(2).map(|w| w[0][0] as i64 * w[1][1] as i64 - w[1][0] as i64 * w[0][1] as i64).sum::<i64>()).sum();
                (*k, a)
            })
            .collect()
    };
    let (mut direct, mut split) = (BTreeMap::new(), BTreeMap::new());
    cut_area_buffered(K, &o, std::slice::from_ref(&h), u64::MAX, B4, &mut direct);
    cut_area_buffered(K, &o, std::slice::from_ref(&h), 5, B4, &mut split);
    assert_eq!(area(&direct), area(&split));
    // Without a buffer, as before.
    let (mut plain, mut zero) = (BTreeMap::new(), BTreeMap::new());
    cut_area(K, &o, std::slice::from_ref(&h), 5, &mut plain);
    cut_area_buffered(K, &o, std::slice::from_ref(&h), 5, 0.0, &mut zero);
    assert_eq!(plain, zero);
    // The buffers overlap, so the tiles together cover more than the area once.
    assert!(area(&direct).values().sum::<i64>() > area(&plain).values().sum::<i64>());
}

#[test]
fn a_small_polygon_near_an_edge_shows_in_the_neighbour() {
    let o = rect(6.0 * T - 40.0 * U, 3.5 * T, 6.0 * T - 8.0 * U, 3.5 * T + 32.0 * U);
    let f = feature(FaceGeom::Polygons(vec![(o, vec![])]));
    assert_eq!(tiles(&cut_buffered(&f, K, 0.0, None, 0.0)), vec![(5, 3)]);
    let got = cut_buffered(&f, K, 0.0, None, B4);
    assert_eq!(tiles(&got), vec![(5, 3), (6, 3)]);
}

#[test]
fn pieces_take_the_buffer_in_pixels_of_a_256_pixel_tile() {
    let mut f = feature(FaceGeom::Point([6.0 * T - 100.0 * U, 3.5 * T]));
    f.min = 0;
    let at = |px: f64| tiler::pieces_of_buffered(&f, K, K, None, px).count();
    assert_eq!(at(4.0), 1);
    assert_eq!(at(8.0), 2);
}

#[test]
fn openmaptiles_buffers_are_planetilers() {
    let s: &dyn Schema = schema::by_name("openmaptiles").unwrap();
    for (l, px) in [
        ("water", 4.0),
        ("waterway", 4.0),
        ("landcover", 4.0),
        ("landuse", 4.0),
        ("mountain_peak", 64.0),
        ("park", 4.0),
        ("boundary", 4.0),
        ("aeroway", 4.0),
        ("transportation", 4.0),
        ("building", 4.0),
        ("water_name", 256.0),
        ("transportation_name", 8.0),
        ("place", 256.0),
        ("housenumber", 8.0),
        ("poi", 64.0),
        ("aerodrome_label", 64.0),
    ] {
        assert_eq!(s.buffer_px(layer(l)), px, "{l}");
    }
}

#[test]
fn protomaps_buffers_are_its_profiles() {
    // protomaps/basemaps 4.15.2: setBufferPixels on each kind of feature, Planetiler's 4 pixels
    // where there is none.
    use cosmotiler::schema::Drawn::{Line, Point, Polygon};
    let s = schema::by_name("protomaps").unwrap();
    let l = |name: &str| s.layers().iter().position(|x| *x == name).unwrap() as u8;
    for (name, drawn, zoom, px) in [
        ("water", Polygon, 3, 8.0),
        ("water", Polygon, 12, 8.0),
        ("water", Line, 12, 4.0),
        ("water", Point, 12, 128.0),
        ("earth", Polygon, 12, 8.0),
        ("earth", Line, 12, 4.0),
        ("earth", Point, 12, 4.0),
        ("places", Point, 8, 24.0),
        ("pois", Point, 14, 8.0),
        // Natural Earth's boundaries (to zoom 5) have 8, OpenStreetMap's (from 6) none of their own.
        ("boundaries", Line, 5, 8.0),
        ("boundaries", Line, 6, 4.0),
        ("roads", Line, 12, 4.0),
        ("transit", Line, 12, 4.0),
        ("buildings", Polygon, 14, 4.0),
        ("buildings", Point, 15, 4.0),
        ("landuse", Polygon, 10, 4.0),
        ("landcover", Polygon, 5, 4.0),
    ] {
        assert_eq!(s.buffer_px_of(l(name), zoom, drawn), px, "{name} {drawn:?} z{zoom}");
    }
}

#[test]
fn the_buffer_of_a_kind_of_geometry_is_the_layers_unless_the_schema_says() {
    use cosmotiler::schema::Drawn;
    let omt = schema::by_name("openmaptiles").unwrap();
    assert_eq!(omt.buffer_px_of(layer("poi"), 14, Drawn::Point), 64.0);
    let eq = schema::by_name("equaltiles").unwrap();
    assert_eq!(eq.buffer_px_of(0, 14, Drawn::Polygon), 0.0);
}

#[test]
fn shortbread_buffers_every_layer_by_planetilers_4_pixels() {
    // shortbread.yml names no buffer_size, so each layer has Planetiler's default.
    let s = schema::by_name("shortbread").unwrap();
    assert_eq!(s.layers().len(), 26);
    assert!((0..26).all(|l| s.buffer_px(l) == 4.0 && s.buffer_px_at(l, 9) == 4.0));
}

#[test]
fn shortbread_keeps_what_is_a_pixel_big_and_streets_and_boundaries_of_any_length() {
    // Planetiler leaves out polygons under a pixel square and lines under a pixel below the
    // highest zoom (min_feature_size), but for the two layers shortbread.yml gives min_size: 0.
    use cosmotiler::schema::Shape;
    let s = schema::by_name("shortbread").unwrap();
    let px = |made: &cosmotiler::schema::Made, l: &str| {
        let i = s.layers().iter().position(|x| *x == l).unwrap() as u8;
        made.iter().find(|(c, _)| c.layer == i).unwrap_or_else(|| panic!("no {l}")).0.min_px.unwrap().to_vec()
    };
    let glacier = s.way(&[("natural", "glacier")], Shape::polygon(1e4));
    assert_eq!(px(&glacier, "water_polygons"), [(u8::MAX, 1.0)]);
    let building = s.way(&[("building", "yes")], Shape::polygon(1e2));
    assert_eq!(px(&building, "buildings"), [(u8::MAX, 1.0)]);
    let river = s.way(&[("waterway", "river")], Shape::line());
    assert_eq!(px(&river, "water_lines"), [(u8::MAX, 1.0)]);
    let road = s.way(&[("highway", "residential")], Shape::line());
    assert_eq!(px(&road, "streets"), [(u8::MAX, 0.0)]);
    let border = s.way(&[("boundary", "administrative"), ("admin_level", "2")], Shape::line());
    assert_eq!(px(&border, "boundaries"), [(u8::MAX, 0.0)]);
    assert_eq!(s.ocean().unwrap().min_px.unwrap(), [(u8::MAX, 1.0)]);
}

#[test]
fn equaltiles_tiles_have_no_buffer() {
    // EqualTiles SPEC section 5: vector geometry is cut exactly at the tile edge, with no buffer.
    // Web Mercator tiles take the schema's buffer.
    use cosmotiler::core::body::Grs80;
    use cosmotiler::core::projection::{Healpix, HealpixAuthalic, TileProjection, WebMercator};
    assert!(WebMercator.buffers_tiles());
    assert!(!Healpix.buffers_tiles());
    assert!(!HealpixAuthalic::new(&Grs80).buffers_tiles());
}

#[test]
fn pieces_take_the_buffer_of_their_own_zoom() {
    // A point 40 units left of an edge at Norder 4, 20 units at Norder 3: with a buffer of 4
    // pixels (64 units) at Norder 4 only, it goes into the neighbour there alone.
    let f = FaceFeature { face: 0, layer: 0, props: 0, min: 3, max: 4, geom: FaceGeom::Point([6.0 * T - 40.0 * U, 3.5 * T]) };
    let at = |k: u8| tiler::pieces_of_buffered_by(&f, 3, 4, None, |z| if z == 4 { 4.0 } else { 0.0 }).filter(|(key, _)| key.0 == k).count();
    assert_eq!(at(3), 1);
    assert_eq!(at(4), 2);
}
