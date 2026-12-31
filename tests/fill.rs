//! What a tile shows, against the polygon it was made of: polygons as awkward as they come go
//! through all the work a polygon's tiles take (cut to tiles in every way the tiler has, joined,
//! merged with its neighbours, repaired), and points of each tile are asked for.
//!
//! What must hold is about turns: how often the outline goes round a point, less the holes round
//! it. Cutting to a tile keeps them (LeanComputationalGeometry, `windingNumber_clipRings`), and
//! repairing fills what is gone round to the left. So
//! - a point nothing goes round is never filled;
//! - a point gone round once or more is filled, in a tile where nothing goes round the other way
//!   (there, which side is the inside is a matter of taste: `repair` goes by the larger one).
//!
//! Points close to an edge are left out: rounding to the grid and needles left out move those.
//!
//! The same cases run every time. For others: `FILL_SEED=7 PROPTEST_CASES=100000 cargo test --release
//! --test fill`.

use std::collections::BTreeMap;

use cosmotiler::polymerge::{Poly, merge_nearby};
use cosmotiler::tiler::{self, EXTENT, FaceFeature, FaceGeom, TileFeature, TileGeom};
use cosmotiler::vector::validity::repair;
use proptest::prelude::*;
use proptest::test_runner::RngSeed;

type Pt = [f64; 2];
/// Tiles of a polygon, by column and row.
type Tiles = BTreeMap<(u32, u32), Vec<Poly>>;

/// The zoom the polygons are cut for: 16 tiles a side.
const ZOOM: u8 = 4;
/// Points this near an edge, in units of the grid, are not asked for.
const NEAR: f64 = 6.0;

fn area(r: &[Pt]) -> f64 {
    r.windows(2).map(|w| w[0][0] * w[1][1] - w[1][0] * w[0][1]).sum::<f64>() / 2.0
}

/// How often a closed ring goes round a point, to the left.
fn turns(r: &[Pt], p: Pt) -> i32 {
    r.windows(2)
        .map(|w| {
            let (a, b) = (w[0], w[1]);
            let left = (b[0] - a[0]) * (p[1] - a[1]) - (b[1] - a[1]) * (p[0] - a[0]);
            if a[1] <= p[1] && p[1] < b[1] && left > 0.0 {
                1
            } else if b[1] <= p[1] && p[1] < a[1] && left < 0.0 {
                -1
            } else {
                0
            }
        })
        .sum()
}

fn near(r: &[Pt], p: Pt) -> bool {
    r.windows(2).any(|w| {
        let (a, d) = (w[0], [w[1][0] - w[0][0], w[1][1] - w[0][1]]);
        let l = d[0] * d[0] + d[1] * d[1];
        let t = if l == 0.0 { 0.0 } else { (((p[0] - a[0]) * d[0] + (p[1] - a[1]) * d[1]) / l).clamp(0.0, 1.0) };
        (a[0] + t * d[0] - p[0]).hypot(a[1] + t * d[1] - p[1]) < NEAR
    })
}

/// Points next to the edges wherever something goes round to the right: one at least in each such
/// area of each tile, however thin.
fn gone_round_the_other_way(c: &Case) -> Vec<Pt> {
    let rings: Vec<&Vec<Pt>> = std::iter::once(&c.outer).chain(&c.holes).collect();
    let edges: Vec<(Pt, Pt)> = rings.iter().flat_map(|r| r.windows(2).map(|w| (w[0], w[1]))).collect();
    let lines = || (0..16u32).flat_map(|t| [0.0, -c.buffer, c.buffer].map(|b| f64::from(t) * EXTENT + b));
    let mut out = vec![];
    for &(a, b) in &edges {
        let d = [b[0] - a[0], b[1] - a[1]];
        // Where the edge meets others and the edges of tiles.
        let mut cuts = vec![0.0, 1.0];
        cuts.extend((0..2).filter(|&v| d[v] != 0.0).flat_map(|v| lines().map(move |l| (l - a[v]) / d[v])));
        for &(p, q) in &edges {
            let e = [q[0] - p[0], q[1] - p[1]];
            let across = d[0] * e[1] - d[1] * e[0];
            if across != 0.0 {
                cuts.push(((p[0] - a[0]) * e[1] - (p[1] - a[1]) * e[0]) / across);
            } else {
                let l = d[0] * d[0] + d[1] * d[1];
                cuts.extend([p, q].map(|p| ((p[0] - a[0]) * d[0] + (p[1] - a[1]) * d[1]) / l));
            }
        }
        cuts.retain(|t| (0.0..=1.0).contains(t));
        cuts.sort_by(f64::total_cmp);
        let l = d[0].hypot(d[1]);
        for w in cuts.windows(2).filter(|w| (w[1] - w[0]) * l > 0.01) {
            let t = (w[0] + w[1]) / 2.0;
            for side in [1e-4, -1e-4] {
                let p = [a[0] + t * d[0] - side * d[1] / l, a[1] + t * d[1] + side * d[0] / l];
                if rings.iter().map(|r| turns(r, p)).sum::<i32>() < 0 {
                    out.push(p);
                }
            }
        }
    }
    out
}

/// A polygon on the grid of [`ZOOM`], and the buffer its tiles have.
#[derive(Debug, Clone)]
struct Case {
    outer: Vec<Pt>,
    holes: Vec<Vec<Pt>>,
    buffer: f64,
}

/// A coordinate over a few tiles, often where things go wrong: on a tile's edge or its buffer's, or
/// the same as others' so that rings touch.
fn coordinate() -> impl Strategy<Value = i32> {
    let within = prop_oneof![
        4 => Just(0),
        1 => Just(64),
        1 => Just(4032),
        3 => prop::sample::select(vec![1024, 2048, 3072]),
        1 => -3..4i32,
        3 => 0..4096i32,
    ];
    (2..7i32, within).prop_map(|(tile, within)| tile * 4096 + within)
}

fn point() -> impl Strategy<Value = Pt> {
    (coordinate(), coordinate()).prop_map(|(x, y)| [f64::from(x), f64::from(y)])
}

fn closed(mut r: Vec<Pt>, left: bool) -> Vec<Pt> {
    r.dedup();
    r.push(r[0]);
    if (area(&r) > 0.0) != left {
        r.reverse();
    }
    r
}

/// Any points one after another: a ring that crosses, touches and follows itself.
fn tangle() -> impl Strategy<Value = Vec<Pt>> {
    prop::collection::vec(point(), 3..14)
}

/// A bar with teeth, which a tile's edge cuts into many pieces.
fn comb() -> impl Strategy<Value = Vec<Pt>> {
    (prop::collection::btree_set(coordinate(), 4..12), prop::collection::vec(coordinate(), 6), coordinate(), any::<bool>(), any::<bool>()).prop_map(
        |(xs, deep, bar, turned, up)| {
            let xs: Vec<f64> = xs.into_iter().map(f64::from).collect();
            let mut r = vec![];
            for (t, d) in xs.as_chunks::<2>().0.iter().zip(&deep) {
                r.extend([[t[0], f64::from(bar)], [t[0], f64::from(*d)], [t[1], f64::from(*d)], [t[1], f64::from(bar)]]);
            }
            let beyond = f64::from(bar) + if up { 3000.0 } else { -3000.0 };
            r.extend([[r[r.len() - 1][0], beyond], [xs[0], beyond]]);
            if turned { r.into_iter().map(|p| [p[1], p[0]]).collect() } else { r }
        },
    )
}

/// Around a point at growing angles: a ring that does not cross itself.
fn star() -> impl Strategy<Value = Vec<Pt>> {
    (point(), prop::collection::vec((0.05..0.95f64, 30.0..14_000.0f64), 4..24)).prop_map(|(c, spokes)| {
        let n = spokes.len() as f64;
        spokes
            .iter()
            .enumerate()
            .map(|(i, (a, d))| {
                let a = (i as f64 + a) / n * std::f64::consts::TAU;
                [(c[0] + d * a.cos()).round(), (c[1] + d * a.sin()).round()]
            })
            .collect()
    })
}

/// A hole that does not cross itself; holes may cross each other and the outline.
fn hole() -> impl Strategy<Value = Vec<Pt>> {
    let corner = || (point(), point());
    prop_oneof![corner().prop_map(|(a, b)| vec![a, [b[0], a[1]], b, [a[0], b[1]]]), (point(), corner()).prop_map(|(a, (b, c))| vec![a, b, c]),]
}

fn case() -> impl Strategy<Value = Case> {
    (prop_oneof![3 => tangle(), 1 => comb(), 1 => star()], prop::collection::vec(hole(), 0..4), prop::sample::select(vec![0.0, 64.0]))
        .prop_map(|(outer, holes, buffer)| {
            let outer = closed(outer, true);
            // A hole larger than what it is in is none: the reader gives holes to the outline
            // around them.
            let holes = holes.into_iter().map(|h| closed(h, false)).filter(|h| area(h) < -4.0 && -area(h) < area(&outer)).collect();
            Case { outer, holes, buffer }
        })
        .prop_filter("no area", |c| area(&c.outer) > 4.0)
}

/// As the reader makes tiles.
fn by_the_reader(c: &Case) -> Tiles {
    let world = f64::from(1u32 << ZOOM) * EXTENT;
    let face = |r: &Vec<Pt>| -> Vec<Pt> { r.iter().map(|p| [p[0] / world, p[1] / world]).collect() };
    let f = FaceFeature { face: 0, layer: 0, props: 0, min: 0, max: ZOOM, geom: FaceGeom::Polygons(vec![(face(&c.outer), c.holes.iter().map(face).collect())]) };
    let mut pieces = vec![];
    tiler::pieces_of_buffered_into(&f, ZOOM, ZOOM, None, |_| c.buffer / 16.0, |_| 0.0, &mut vec![], &mut pieces);
    let mut tiles = Tiles::new();
    for ((_, _, x, y), f) in pieces.into_iter().flat_map(tiler::unfold) {
        let TileGeom::Polygons(ps) = f.geom else { panic!("{:?}", f.geom) };
        tiles.entry((x, y)).or_default().extend(ps);
    }
    tiles
}

/// Cut to tiles, polygons over `halves` tiles or more in halves first.
fn in_halves(c: &Case, halves: u64) -> Tiles {
    let mut tiles = Tiles::new();
    tiler::cut_area_buffered(ZOOM, &c.outer, &c.holes, halves, c.buffer, &mut tiles);
    tiles
}

fn repaired(ps: Vec<Poly>) -> Vec<Poly> {
    match repair(vec![TileFeature { layer: 0, props: 0, geom: TileGeom::Polygons(ps) }]).pop() {
        Some(TileFeature { geom: TileGeom::Polygons(ps), .. }) => ps,
        _ => vec![],
    }
}

/// Points over a tile and its buffer, with some along the edges of both.
fn asked(buffer: f64) -> impl Iterator<Item = Pt> {
    let b = buffer;
    let mut at = vec![-b + 0.5, 0.5, 4095.5, 4095.5 + b];
    at.extend((0..15).map(|i| 137.25 + 273.0 * f64::from(i)));
    let ys = at.clone();
    at.into_iter().flat_map(move |x| ys.clone().into_iter().map(move |y| [x, y]))
}

/// A tile, whether nothing goes round the other way in it, and points of it with how often the
/// polygon goes round each.
type Asked = ((u32, u32), bool, Vec<(Pt, i32)>);

/// What is asked of the tiles over and around a polygon.
fn questions(c: &Case) -> Vec<Asked> {
    let other_way = gone_round_the_other_way(c);
    let rings: Vec<&Vec<Pt>> = std::iter::once(&c.outer).chain(&c.holes).collect();
    let mut out = vec![];
    // The tiles the outline's box meets, and one more around.
    let range = |v: usize| {
        let (lo, hi) = c.outer.iter().fold((f64::MAX, f64::MIN), |(l, h), p| (l.min(p[v]), h.max(p[v])));
        ((lo / EXTENT) as u32).saturating_sub(1)..=((hi / EXTENT) as u32 + 1).min(15)
    };
    for x in range(0) {
        for y in range(1) {
            let origin = [f64::from(x) * EXTENT, f64::from(y) * EXTENT];
            let one_way = !other_way.iter().any(|p| (0..2).all(|v| p[v] >= origin[v] - c.buffer && p[v] <= origin[v] + EXTENT + c.buffer));
            let points = asked(c.buffer)
                .map(|p| (p, [p[0] + origin[0], p[1] + origin[1]]))
                .filter(|(_, w)| !rings.iter().any(|r| near(r, *w)))
                .map(|(p, w)| (p, rings.iter().map(|r| turns(r, w)).sum()))
                .collect();
            out.push(((x, y), one_way, points));
        }
    }
    out
}

fn check(c: &Case, questions: &[Asked], how: &str, tiles: &Tiles) -> Result<(), TestCaseError> {
    let b = c.buffer as i32;
    if let Some(t) = tiles.keys().find(|t| !questions.iter().any(|(q, ..)| q == *t)) {
        return Err(TestCaseError::fail(format!("{how}: a tile away from the polygon: {t:?}")));
    }
    for ((x, y), one_way, points) in questions {
        let polys = tiles.get(&(*x, *y)).cloned().unwrap_or_default();
        let merged = repaired(merge_nearby(polys.clone(), 0.0, 0.0, 0.5, 0.0625));
        for (then, polys) in [("repaired", repaired(polys)), ("merged", merged)] {
            for r in polys.iter().flatten() {
                prop_assert!(r.len() >= 4 && r[0] == r[r.len() - 1], "{how}, {then}: {x}/{y}: a ring is not closed: {r:?}");
                prop_assert!(r.iter().flatten().all(|v| (-b..=4096 + b).contains(v)), "{how}, {then}: {x}/{y}: out of the tile: {r:?}");
            }
            let rings: Vec<Vec<Vec<Pt>>> = polys.iter().map(|p| p.iter().map(|r| r.iter().map(|q| q.map(f64::from)).collect()).collect()).collect();
            for &(p, t) in points {
                let filled = rings.iter().any(|q| turns(&q[0], p) != 0 && !q[1..].iter().any(|h| turns(h, p) != 0));
                prop_assert!(!filled || t != 0, "{how}, {then}: {x}/{y}: {p:?} is outside and filled: {polys:?}");
                prop_assert!(filled || t <= 0 || !one_way, "{how}, {then}: {x}/{y}: {p:?} is inside, {t} times, and not filled: {polys:?}");
            }
        }
    }
    Ok(())
}

fn config() -> ProptestConfig {
    let seed = std::env::var("FILL_SEED").ok().and_then(|s| s.parse().ok()).unwrap_or(1);
    let cases = std::env::var("PROPTEST_CASES").ok().and_then(|s| s.parse().ok()).unwrap_or(1500);
    ProptestConfig { cases, rng_seed: RngSeed::Fixed(seed), failure_persistence: None, max_shrink_iters: 5_000, ..Default::default() }
}

proptest! {
    #![proptest_config(config())]

    #[test]
    fn tiles_are_filled_where_the_polygon_is(c in case()) {
        let q = questions(&c);
        check(&c, &q, "as read", &by_the_reader(&c))?;
        check(&c, &q, "tile by tile", &in_halves(&c, u64::MAX))?;
        check(&c, &q, "in halves", &in_halves(&c, 1))?;
    }
}

/// Smallest forms of what the test above found, some once in tens of thousands of cases.
#[test]
fn tiles_are_filled_where_these_polygons_are() {
    let ring = |r: &[[i32; 2]]| -> Vec<Pt> { r.iter().chain(&r[..1]).map(|p| p.map(f64::from)).collect() };
    let cases: [(&str, Vec<Pt>, Vec<Vec<Pt>>); 6] = [
        (
            "two pieces of a tile go round a part of it opposite ways",
            ring(&[[21504, 19456], [13312, 8192], [20662, 17408], [8192, 12377], [19456, 15360], [8192, 8192], [12288, 8192]]),
            vec![],
        ),
        (
            "a hole covers tiles that the outline goes round twice",
            ring(&[[25600, 8192], [8192, 16384], [20416, 8192], [24576, 25600], [8192, 8192]]),
            vec![ring(&[[8192, 16448], [20544, 16448], [20544, 8192], [8192, 8192]])],
        ),
        ("a hole's first point is outside", ring(&[[8192, 8192], [12288, 20480], [8192, 12288]]), vec![ring(&[[8192, 12289], [8192, 16384], [8336, 16384], [8336, 12289]])]),
        (
            "a hole crosses the outline with no point inside",
            ring(&[[8192, 8192], [12288, 21867], [8192, 20416]]),
            vec![ring(&[[8192, 22528], [12288, 22528], [12288, 21504], [8192, 21504]])],
        ),
        (
            "a half of the tiles is gone round as much one way as the other",
            ring(&[[8192, 26624], [20480, 26624], [16384, 13312], [20480, 10240], [27648, 24576], [12288, 20480]]),
            vec![],
        ),
        (
            "a loop the other way touches the tile's edges",
            ring(&[[24512, 8192], [16448, 16384], [16384, 16384], [16384, 12224], [12288, 12288], [16448, 16384], [8192, 12288]]),
            vec![],
        ),
    ];
    for (what, outer, holes) in cases {
        for buffer in [0.0, 64.0] {
            let c = Case { outer: outer.clone(), holes: holes.clone(), buffer };
            let q = questions(&c);
            for (how, tiles) in [("as read", by_the_reader(&c)), ("tile by tile", in_halves(&c, u64::MAX)), ("in halves", in_halves(&c, 1))] {
                check(&c, &q, how, &tiles).unwrap_or_else(|e| panic!("{what}: {e}"));
            }
        }
    }
}
