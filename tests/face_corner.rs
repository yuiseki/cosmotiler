// Areas over a corner where faces meet, cut into tiles: every point of a tile is covered once or
// not at all. Land over the corner of faces 2, 3 and 7 (lon -90, lat 41.8) came out at Norder 9
// as rings larger than their tile (face 7, tiles 510/511 and 511/510), in an extract around Lake
// Superior. The cause was the land ring itself, which ran past the corner twice (coast pieces
// closed across the land; see tests/coast.rs); projecting and cutting at the corner was right, and
// these keep it so.

use cosmotiler::project::{TOL, project_polygon};
use cosmotiler::tiler::{EXTENT, cut_area};
use std::collections::BTreeMap;

type Per = BTreeMap<(u32, u32), Vec<Vec<Vec<[i32; 2]>>>>;

fn rect(lon0: f64, lat0: f64, lon1: f64, lat1: f64) -> Vec<[f64; 2]> {
    let mut r = vec![];
    let n = 40;
    for i in 0..n {
        r.push([lon0 + (lon1 - lon0) * i as f64 / n as f64, lat0]);
    }
    for i in 0..n {
        r.push([lon1, lat0 + (lat1 - lat0) * i as f64 / n as f64]);
    }
    for i in 0..n {
        r.push([lon1 - (lon1 - lon0) * i as f64 / n as f64, lat1]);
    }
    for i in 0..n {
        r.push([lon0, lat1 - (lat1 - lat0) * i as f64 / n as f64]);
    }
    r.push(r[0]);
    r
}

fn winding(ring: &[[i32; 2]], x: f64, y: f64) -> i32 {
    let mut w = 0;
    for s in ring.windows(2) {
        let (a, b) = ([s[0][0] as f64, s[0][1] as f64], [s[1][0] as f64, s[1][1] as f64]);
        let side = (b[0] - a[0]) * (y - a[1]) - (x - a[0]) * (b[1] - a[1]);
        if a[1] <= y && b[1] > y && side > 0.0 {
            w += 1;
        } else if a[1] > y && b[1] <= y && side < 0.0 {
            w -= 1;
        }
    }
    w
}

/// Tiles (face, ix, iy) with a sample point covered other than 0 or 1 times, at Norder k.
fn bad_tiles(outer: &[[f64; 2]], k: u8) -> Vec<(u8, (u32, u32), i32)> {
    let scale = (1u64 << k) as f64 * EXTENT;
    let mut bad = vec![];
    for (face, polys) in project_polygon(outer, &[], TOL) {
        let mut per = Per::new();
        for (o, hs) in polys {
            let px = |r: &Vec<[f64; 2]>| r.iter().map(|p| [p[0] * scale, p[1] * scale]).collect::<Vec<_>>();
            cut_area(k, &px(&o), &hs.iter().map(px).collect::<Vec<_>>(), 5, &mut per);
        }
        for (t, ps) in &per {
            'tile: for i in 0..16 {
                for j in 0..16 {
                    let (x, y) = ((i as f64 + 0.37) * 256.0, (j as f64 + 0.61) * 256.0);
                    let w: i32 = ps.iter().flatten().map(|r| winding(r, x, y)).sum();
                    if w != 0 && w != 1 {
                        bad.push((face, *t, w));
                        break 'tile;
                    }
                }
            }
        }
    }
    bad
}

#[test]
fn land_over_the_corner_of_faces_2_3_and_7() {
    for k in [4u8, 6, 8, 9] {
        let bad = bad_tiles(&rect(-100.0, 35.0, -80.0, 50.0), k);
        assert!(bad.is_empty(), "Norder {k}: {} tiles, {:?}", bad.len(), &bad[..bad.len().min(6)]);
    }
}

#[test]
fn land_over_the_corner_of_faces_0_4_and_5() {
    // The same corner shape elsewhere: lon 0, lat 41.8 (faces 0, 4 and 5 meet... and 3).
    for k in [4u8, 8, 9] {
        let bad = bad_tiles(&rect(-10.0, 35.0, 10.0, 50.0), k);
        assert!(bad.is_empty(), "Norder {k}: {} tiles, {:?}", bad.len(), &bad[..bad.len().min(6)]);
    }
}
