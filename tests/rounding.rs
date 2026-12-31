//! What rounding to a tile's grid may not do: move a point one way in a tile and another way in the
//! next, or leave a ring that reads as something else. The cases are those of LeanGeodesy's
//! docs/tile-specifications/for-map-developers.md (sections 1, 4 and 5).

use std::collections::BTreeMap;

use cosmotiler::core::projection::{TileProjection, WebMercator};
use cosmotiler::tiler::{self, EXTENT, FaceFeature, FaceGeom, TileFeature, TileGeom};
use cosmotiler::vector::validity::repair;

const ZOOM: u8 = 4;

/// The tiles of a geometry given on the grid of the whole of [`ZOOM`], with a buffer of 64.
fn tiles(geom: FaceGeom) -> BTreeMap<(u32, u32), Vec<TileGeom>> {
    let f = FaceFeature { face: 0, layer: 0, props: 0, min: 0, max: ZOOM, geom };
    let mut pieces = vec![];
    tiler::pieces_of_buffered_into(&f, ZOOM, ZOOM, None, |_| 4.0, |_| 0.0, &mut vec![], &mut pieces);
    let mut out: BTreeMap<_, Vec<_>> = BTreeMap::new();
    for ((_, _, x, y), f) in pieces.into_iter().flat_map(tiler::unfold) {
        let f = repair(vec![TileFeature { layer: 0, props: 0, geom: f.geom }]);
        out.entry((x, y)).or_default().extend(f.into_iter().map(|f| f.geom));
    }
    out
}

fn face(p: [f64; 2]) -> [f64; 2] {
    p.map(|v| v / (f64::from(1u32 << ZOOM) * EXTENT))
}

fn twice_area(r: &[[i32; 2]]) -> i64 {
    r.windows(2).map(|w| i64::from(w[0][0]) * i64::from(w[1][1]) - i64::from(w[1][0]) * i64::from(w[0][1])).sum()
}

/// A point in the buffer of the tile beside its own is at the same place in both, also where it is
/// halfway between two points of the grid.
#[test]
fn neighbours_round_a_point_to_the_same_place() {
    for dx in [-40.5, -1.5, -0.75, -0.5, -0.25, 0.0, 0.25, 0.5, 1.5, 40.5] {
        for dy in [-20.5, -0.5, 0.5, 20.5] {
            let p = [8.0 * 4096.0 + dx, 5.0 * 4096.0 + dy];
            let mut places = vec![];
            for ((x, y), geoms) in tiles(FaceGeom::Point(face(p))) {
                let TileGeom::Point(q) = geoms[0] else { panic!("{geoms:?}") };
                places.push([q[0] + x as i32 * 4096, q[1] + y as i32 * 4096]);
            }
            assert_eq!(places.len(), 4, "{dx}, {dy}");
            assert!(places.iter().all(|q| *q == places[0]), "{dx}, {dy}: {places:?}");
        }
    }
}

/// A polygon that rounding leaves nothing of but its hole is gone, and the hole with it.
#[test]
fn a_hole_does_not_stand_for_its_polygon() {
    let at = |p: &[[f64; 2]]| -> Vec<[f64; 2]> { p.iter().chain(&p[..1]).map(|p| face([p[0] + 5.0 * 4096.0, p[1] + 5.0 * 4096.0])).collect() };
    let outer = at(&[[2.1, 0.5], [1.3, 3.2], [0.7, 3.0]]);
    let hole = at(&[[1.0, 2.9], [1.2, 2.4], [1.5, 2.2]]);
    let polygon = |s: f64| {
        let far = |r: &Vec<[f64; 2]>| r.iter().map(|p| [p[0] * s, p[1] * s]).collect::<Vec<_>>();
        FaceGeom::Polygons(vec![(far(&outer), vec![far(&hole)])])
    };
    assert!(tiles(polygon(1.0)).is_empty());
    // By itself, so that no least size takes it before.
    let rings = vec![vec![[2, 1], [1, 3], [1, 3], [2, 1]], vec![[1, 3], [1, 2], [2, 2], [1, 3]]];
    assert!(repair(vec![TileFeature { layer: 0, props: 0, geom: TileGeom::Polygons(vec![rings]) }]).is_empty());
}

/// Every polygon that leaves has its outline to the left and its holes to the right, those turned
/// over by rounding too: readers tell holes by which way they go round, some by the first ring.
#[test]
fn rings_go_round_their_own_way() {
    let over = vec![vec![[0, 0], [0, 5], [5, 5], [0, 0]]];
    let right = vec![vec![[10, 0], [20, 0], [20, 10], [10, 0]], vec![[14, 1], [17, 1], [17, 3], [14, 1]]];
    assert!(twice_area(&over[0]) < 0 && twice_area(&right[1]) > 0);
    let got = repair(vec![TileFeature { layer: 0, props: 0, geom: TileGeom::Polygons(vec![right, over]) }]);
    let TileGeom::Polygons(ps) = &got[0].geom else { panic!() };
    assert_eq!(ps.iter().map(Vec::len).collect::<Vec<_>>(), [2, 1]);
    for p in ps {
        assert!(twice_area(&p[0]) > 0 && p[1..].iter().all(|h| twice_area(h) < 0), "{p:?}");
    }
}

/// Every place has a tile, and 180 degrees east is 180 degrees west.
#[test]
fn the_ends_of_the_world_are_in_tiles() {
    for lon in [-180.0, -179.999_999_999_999, 0.0, 90.0, 179.999_999_999_999, 180.0, 180.000_000_000_001] {
        for lat in [-90.0, -85.051_128_8, 0.0, 85.051_128_8, 90.0] {
            let p = WebMercator.to_face(lon, lat);
            let near: Vec<_> =
                tiles(FaceGeom::Point([p.x, p.y])).into_iter().filter(|(_, g)| matches!(g[0], TileGeom::Point(q) if q.iter().all(|v| (0..=4096).contains(v)))).collect();
            assert!(!near.is_empty(), "{lon}, {lat}");
            assert!(near.iter().all(|((x, y), _)| *x < 16 && *y < 16), "{lon}, {lat}: {near:?}");
        }
    }
    let (east, west) = (WebMercator.to_face(180.0, 10.0), WebMercator.to_face(-180.0, 10.0));
    assert_eq!((east.x, east.y), (west.x, west.y));
}
