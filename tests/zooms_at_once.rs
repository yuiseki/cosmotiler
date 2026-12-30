//! A feature cut for many zooms at once is simplified once for all of them: the pieces have to be
//! those of each zoom cut on its own.

use cosmotiler::tiler::{self, FaceFeature, FaceGeom, TileGeom, TileKey};

type Pt = [f64; 2];

const TOP: u8 = 12;

fn cut(f: &FaceFeature) -> Vec<(TileKey, TileGeom)> {
    let mut out = vec![];
    // As a schema: coarser below the highest zoom.
    tiler::pieces_of_buffered_into(f, 0, TOP, None, |_| 4.0, |k| if k == TOP { 0.0625 } else { 0.1 + f64::from(k % 3) }, &mut vec![], &mut out);
    out.into_iter().map(|(key, piece)| (key, piece.geom)).collect()
}

/// A ring around `c` with a jagged edge.
fn ring(c: Pt, r: f64, n: usize, seed: usize) -> Vec<Pt> {
    let mut pts: Vec<Pt> = (0..n)
        .map(|i| {
            let a = i as f64 / n as f64 * std::f64::consts::TAU;
            let r = r * (1.0 + 0.2 * (a * 7.0).sin() + 0.02 * ((i * 7919 + seed) % 13) as f64);
            [c[0] + r * a.cos(), c[1] + r * a.sin()]
        })
        .collect();
    pts.push(pts[0]);
    pts
}

fn polygon(c: Pt, r: f64, n: usize) -> (Vec<Pt>, Vec<Vec<Pt>>) {
    let hole = |dx: f64, r: f64| {
        let mut h = ring([c[0] + dx, c[1]], r, n / 4 + 3, 5);
        h.reverse();
        h
    };
    (ring(c, r, n, 1), vec![hole(-r / 2.0, r / 8.0), hole(r / 2.0, r / 300.0), hole(0.0, r / 5.0)])
}

#[test]
fn many_zooms_at_once_are_each_zoom_on_its_own() {
    let line = |c, r, n| ring(c, r, n, 3)[..n - 2].to_vec();
    let (big, small) = (polygon([0.4, 0.4], 0.003, 1500), polygon([0.52, 0.5], 0.0005, 24));
    let geoms = [
        FaceGeom::Polygons(vec![big.clone()]),
        FaceGeom::Polygons(vec![small.clone()]),
        FaceGeom::Polygons(vec![small, big]),
        FaceGeom::Lines(vec![line([0.4, 0.4], 0.003, 1500)]),
        FaceGeom::Lines(vec![line([0.4, 0.6], 0.001, 30), line([0.4, 0.4], 0.003, 900)]),
    ];
    for (i, geom) in geoms.into_iter().enumerate() {
        let f = FaceFeature { face: 0, layer: 2, props: 7, min: 0, max: 14, geom };
        let want: Vec<_> = (0..=TOP).flat_map(|k| cut(&FaceFeature { min: k, max: k, ..f.clone() })).collect();
        assert!(want.len() > 12, "{i}: {}", want.len());
        assert!(cut(&f) == want, "{i}");
    }
}
