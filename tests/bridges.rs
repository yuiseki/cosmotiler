// Cutting a polygon ring by ring (Sutherland-Hodgman), as the tile clipper falls back on for rings
// that cross themselves, leaves zero-width bridges along the tile's edge. What comes after it has to
// take them for nothing: merged with its neighbours, and repaired, a polygon with bridges covers what
// the one cut without them does.

use cosmotiler::geom::{Pt, Rect, clip_polygon, clip_ring, signed_area};
use cosmotiler::polymerge::{Poly, merge_nearby};
use cosmotiler::tiler::{TileFeature, TileGeom};
use cosmotiler::vector::validity::repair;

const TILE: f64 = 4096.0;

fn numbers(mut s: u64) -> impl FnMut() -> f64 {
    move || {
        s ^= s << 13;
        s ^= s >> 7;
        s ^= s << 17;
        (s >> 11) as f64 / (1u64 << 53) as f64
    }
}

fn grid(r: &[Pt]) -> Vec<[i32; 2]> {
    let mut out: Vec<[i32; 2]> = r.iter().map(|p| [p[0].round() as i32, p[1].round() as i32]).collect();
    out.dedup();
    if out.len() < 4 { vec![] } else { out }
}

/// A comb: a bar beyond one edge of the tile, with teeth into it. Cut ring by ring, its teeth stay
/// joined along the edge.
fn comb(rnd: &mut impl FnMut() -> f64) -> Vec<Pt> {
    let n = 2 + (rnd() * 6.0) as usize;
    let mut xs: Vec<f64> = (0..2 * n).map(|_| rnd() * 4600.0 - 250.0).collect();
    xs.sort_by(f64::total_cmp);
    let beyond = TILE + 50.0 + rnd() * 500.0;
    let mut r = vec![];
    for t in xs.chunks(2) {
        let deep = rnd() * 4500.0 - 300.0;
        r.extend([[t[0], beyond], [t[0] + rnd() * 5.0, deep], [t[1] - rnd() * 5.0, deep + rnd() * 90.0], [t[1], beyond]]);
    }
    r.extend([[xs[2 * n - 1], beyond + 300.0], [xs[0], beyond + 300.0], [xs[0], beyond]]);
    r.dedup();
    let turns = (rnd() * 4.0) as usize;
    let mut r: Vec<Pt> = r.into_iter().map(|p| (0..turns).fold(p, |p, _| [TILE - p[1], p[0]])).collect();
    if signed_area(&r) < 0.0 {
        r.reverse();
    }
    r
}

/// Which of the points of a grid over the tile the polygons cover.
fn covered(ps: &[Poly]) -> Vec<bool> {
    const N: usize = 48;
    let inside = |r: &[[i32; 2]], p: Pt| {
        r.windows(2).fold(false, |c, w| {
            let (a, b) = (w[0].map(f64::from), w[1].map(f64::from));
            c != ((a[1] > p[1]) != (b[1] > p[1]) && p[0] < a[0] + (p[1] - a[1]) / (b[1] - a[1]) * (b[0] - a[0]))
        })
    };
    let closed: Vec<Poly> = ps.iter().map(|p| p.iter().map(|r| r.iter().copied().chain([r[0]]).collect()).collect()).collect();
    (0..N * N)
        .map(|i| [(i % N) as f64 + 0.503, (i / N) as f64 + 0.497].map(|v| v * TILE / N as f64))
        .map(|p| closed.iter().any(|q| inside(&q[0], p) && !q[1..].iter().any(|h| inside(h, p))))
        .collect()
}

fn repaired(ps: Vec<Poly>) -> Vec<Poly> {
    match repair(vec![TileFeature { layer: 0, props: 0, geom: TileGeom::Polygons(ps) }]).pop() {
        Some(TileFeature { geom: TileGeom::Polygons(ps), .. }) => ps,
        _ => vec![],
    }
}

#[test]
fn bridges_change_nothing_that_merging_and_repairing_give() {
    let mut rnd = numbers(0x2545_F491_4F6C_DD1D);
    let tile = Rect { x0: 0.0, y0: 0.0, x1: TILE, y1: TILE };
    let mut bridged = 0;
    for i in 0..1000 {
        let shapes: Vec<Vec<Pt>> = (0..1 + i % 3).map(|_| comb(&mut rnd)).collect();
        let (mut with, mut without): (Vec<Poly>, Vec<Poly>) = (vec![], vec![]);
        for s in &shapes {
            let ring = grid(&clip_ring(s, &tile));
            if !ring.is_empty() {
                with.push(vec![ring]);
            }
            without.extend(clip_polygon(s, &[], &tile).iter().map(|(o, _)| vec![grid(o)]).filter(|p| !p[0].is_empty()));
        }
        bridged += (with.len() < without.len()) as u32;
        // As Protomaps and OpenMapTiles merge, and as Shortbread, which does not.
        for (area, dist, buffer) in [(0.0, 0.5, 0.0625), (1.0, 0.5, 0.0625), (3.125, 0.5, 0.5), (4.0, 0.0, 0.0), (0.0, 0.0, 0.0)] {
            let merged = |ps: &[Poly]| repaired(if area + dist > 0.0 { merge_nearby(ps.to_vec(), area, area, dist, buffer) } else { ps.to_vec() });
            let off = covered(&merged(&with)).iter().zip(covered(&merged(&without))).filter(|(a, b)| **a != *b).count();
            // A tooth or a gap too small to keep, or at the edge of being near, may differ.
            assert!(off < 48 * 48 / 50, "{i} {area} {dist} {buffer}: {off} points\n{with:?}\n{without:?}");
        }
    }
    assert!(bridged > 300, "{bridged}");
}
