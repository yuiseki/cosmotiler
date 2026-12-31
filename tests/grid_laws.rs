//! Rasters: the quick ways to draw a tile against asking for each pixel, planes and means, and
//! boxes that go round the world. LeanGeodesy proves of bilinear sampling (`Tiles/Resample.lean`)
//! that it stays between the values it is made of and gives planes back.

use cosmotiler::core::projection::{TileProjection, WebMercator};
use cosmotiler::raster::grid::{
    BoxedImageryMosaic, DemGrid, DemMosaic, DemSource, GeoTransform, GridCrs, ImageryMosaic, ImagerySource, LonLatBounds, Resampling, RgbaGrid, WEB_MERCATOR_HALF_WORLD,
    lon_lat_to_mercator_m, mercator_lon_lats, mercator_m_to_lon_lat, mercator_tile_bounds,
};
use proptest::prelude::*;
use proptest::test_runner::RngSeed;

type Pixel = Option<[u8; 4]>;
const MODES: [Resampling; 2] = [Resampling::Nearest, Resampling::Bilinear];

fn config(cases: u32) -> ProptestConfig {
    let var = |name: &str| std::env::var(name).ok().and_then(|s| s.parse().ok());
    ProptestConfig {
        cases: var("PROPTEST_CASES").unwrap_or(cases),
        rng_seed: RngSeed::Fixed(u64::from(var("LAWS_SEED").unwrap_or(1))),
        failure_persistence: None,
        ..Default::default()
    }
}

/// A source that can only be asked for a pixel: tiles are then drawn as the trait has it.
struct PixelByPixel<'a>(&'a dyn ImagerySource);

impl ImagerySource for PixelByPixel<'_> {
    fn bounds(&self) -> LonLatBounds {
        self.0.bounds()
    }
    fn sample(&self, lon: f64, lat: f64, mode: Resampling) -> Pixel {
        self.0.sample(lon, lat, mode)
    }
    fn sample_mercator(&self, fx: f64, fy: f64, mode: Resampling) -> Pixel {
        self.0.sample_mercator(fx, fy, mode)
    }
}

/// Pixels of any colour, a few of them clear or half so.
fn pixels(n: usize) -> impl Strategy<Value = Vec<u8>> {
    let pixel = (any::<[u8; 3]>(), prop::sample::select(vec![0u8, 0, 128, 255, 255, 255, 255]));
    prop::collection::vec(pixel, n).prop_map(|v| v.into_iter().flat_map(|([r, g, b], a)| [r, g, b, a]).collect())
}

/// A raster somewhere, small or around the world, north up or not, in degrees or metres.
fn raster() -> impl Strategy<Value = RgbaGrid> {
    let place = (-180.0..200.0f64, -80.0..80.0f64, 0.3..30.0f64, 0.3..30.0f64, any::<bool>());
    let size = (1..9usize, 1..7usize);
    (place, size, 0..4u8).prop_flat_map(|((west, north, dx, dy, down), (w, h), kind)| {
        let dy = if down { -dy } else { dy };
        let (crs, tf) = match kind {
            0 => (GridCrs::Geographic, GeoTransform { origin_lon: west, origin_lat: north, pixel_lon: dx, pixel_lat: dy }),
            // Around the world, from anywhere.
            1 => (GridCrs::Geographic, GeoTransform { origin_lon: west, origin_lat: 90.0, pixel_lon: 360.0 / w as f64, pixel_lat: -180.0 / h as f64 }),
            2 => (GridCrs::WebMercator3857, GeoTransform { origin_lon: west * 1e5, origin_lat: north * 1.5e5, pixel_lon: dx * 1e5, pixel_lat: dy * 1e5 }),
            _ => {
                let side = 2.0 * WEB_MERCATOR_HALF_WORLD;
                (
                    GridCrs::WebMercator3857,
                    GeoTransform { origin_lon: -WEB_MERCATOR_HALF_WORLD, origin_lat: WEB_MERCATOR_HALF_WORLD, pixel_lon: side / w as f64, pixel_lat: -side / h as f64 },
                )
            }
        };
        pixels(w * h).prop_map(move |data| RgbaGrid::new_with_crs(w, h, tf, crs, data))
    })
}

/// What a raster has at a place, worked out plainly: its four pixels around it and their shares.
fn plain(g: &RgbaGrid, x: f64, y: f64, around: bool, mode: Resampling) -> Pixel {
    let col = (x - g.transform.origin_lon) / g.transform.pixel_lon - 0.5;
    let row = (y - g.transform.origin_lat) / g.transform.pixel_lat - 0.5;
    let at = |c: f64, r: f64| -> Option<[f64; 4]> {
        let c = if around { c.rem_euclid(g.width as f64) } else { c };
        let within = c >= 0.0 && c < g.width as f64 && r >= 0.0 && r < g.height as f64;
        within.then(|| [0, 1, 2, 3].map(|b| f64::from(g.data[(r as usize * g.width + c as usize) * 4 + b])))
    };
    if mode == Resampling::Nearest {
        return at(col.round(), row.round()).map(|p| p.map(|v| v as u8));
    }
    let (c, r) = (col.floor(), row.floor());
    let shares = [
        (c, r, (c + 1.0 - col) * (r + 1.0 - row)),
        (c + 1.0, r, (col - c) * (r + 1.0 - row)),
        (c, r + 1.0, (c + 1.0 - col) * (row - r)),
        (c + 1.0, r + 1.0, (col - c) * (row - r)),
    ];
    let there: Vec<([f64; 4], f64)> = shares.iter().filter_map(|&(c, r, w)| Some((at(c, r)?, w))).collect();
    let all: f64 = there.iter().map(|(_, w)| w).sum();
    let seen: f64 = there.iter().map(|(p, w)| w * p[3]).sum();
    if all == 0.0 {
        return None;
    }
    if seen == 0.0 {
        return Some([0; 4]);
    }
    let colour = |b: usize| there.iter().map(|(p, w)| w * p[3] * p[b]).sum::<f64>() / seen;
    Some([colour(0), colour(1), colour(2), seen / all].map(|v| v.round() as u8))
}

/// `x` on the turns on which a raster may have it: that which leads into it if one does, else all
/// (just beyond the edge a pixel still gives a part of itself).
fn turned(x: f64, b: LonLatBounds, world: f64, around: bool) -> Vec<f64> {
    if around {
        return vec![b.west + (x - b.west).rem_euclid(world)];
    }
    let all = [x, x + world, x - world];
    let within: Vec<f64> = all.iter().copied().filter(|x| (b.west..=b.east).contains(x)).collect();
    if within.is_empty() { all.to_vec() } else { within }
}

/// Alike but for the last unit of a colour, where rounding may go either way.
fn alike(a: &Pixel, b: &Pixel) -> bool {
    match (a, b) {
        (Some(a), Some(b)) => a.iter().zip(b).all(|(a, b)| a.abs_diff(*b) <= 1),
        // Of a place on the edge itself no share is left, or next to none.
        (None, Some(p)) | (Some(p), None) => p[3] == 0,
        _ => true,
    }
}

fn same_tile(a: &Option<Vec<u8>>, b: &Option<Vec<u8>>) -> bool {
    match (a, b) {
        (Some(a), Some(b)) => a.len() == b.len() && a.chunks(4).zip(b.chunks(4)).all(|(a, b)| a.iter().zip(b).all(|(a, b)| a.abs_diff(*b) <= 1)),
        (a, b) => a.is_none() && b.is_none(),
    }
}

/// The same but where one is as good as clear: of several rasters the next may show there.
fn same_but_faint(a: &Option<Vec<u8>>, b: &Option<Vec<u8>>) -> bool {
    let none = vec![0; a.as_ref().or(b.as_ref()).map_or(0, Vec::len)];
    let (a, b) = (a.as_ref().unwrap_or(&none), b.as_ref().unwrap_or(&none));
    a.len() == b.len() && a.chunks(4).zip(b.chunks(4)).all(|(a, b)| a[3].min(b[3]) <= 1 || a.iter().zip(b).all(|(a, b)| a.abs_diff(*b) <= 1))
}

/// Places on tiles: a zoom, a column and a row.
fn tile() -> impl Strategy<Value = (u8, u32, u32)> {
    (0..6u8).prop_flat_map(|z| (Just(z), 0..1u32 << z, 0..1u32 << z))
}

proptest! {
    #![proptest_config(config(6_000))]

    /// A place in degrees and in the square of Web Mercator, against the plain sum.
    #[test]
    fn a_raster_has_its_pixels_where_they_are(g in raster(), lon in -180.0..180.0f64, fy in 0.0..1.0f64, near in any::<bool>(), at in (0.0..1.0f64, 0.0..1.0f64)) {
        let b = g.bounds();
        // Half the time within the raster.
        let (lon, lat) = if near { (b.west + at.0 * (b.east - b.west), b.south + at.1 * (b.north - b.south)) } else { (lon, WebMercator.to_lon_lat(0, 0.5, fy).1) };
        let raw = g.transform.bounds(g.width, g.height);
        for mode in MODES {
            let got = g.sample(lon, lat, mode);
            let (x, y, world) = if g.crs == GridCrs::Geographic { (lon, lat, 360.0) } else { let (x, y) = lon_lat_to_mercator_m(lon, lat); (x, y, 2.0 * WEB_MERCATOR_HALF_WORLD) };
            let around = (raw.east - raw.west) / world >= 0.9999;
            // A raster of metres that goes round starts where the world does.
            let want: Vec<Pixel> = turned(x, raw, world, around && g.crs == GridCrs::Geographic).into_iter().map(|x| plain(&g, x, y, around, mode)).collect();
            prop_assert!(want.iter().any(|want| alike(&got, want)), "{got:?} for {want:?} at {lon} {lat}, {mode:?}");
            if (-180.0..180.0).contains(&lon) && lat.abs() < 85.0 {
                let p = WebMercator.to_face(lon, lat);
                let by_square = g.sample_mercator(p.x, p.y, mode);
                // Next to the line between two pixels the nearest is a matter of the last bit.
                prop_assert!(alike(&by_square, &got) || mode == Resampling::Nearest, "{by_square:?} for {got:?}");
            }
        }
        if g.crs == GridCrs::Geographic && raw.east - raw.west >= 359.9 {
            for turn in [-720.0, -360.0, 360.0, 1080.0] {
                prop_assert!(alike(&g.sample(lon + turn, lat, Resampling::Bilinear), &g.sample(lon, lat, Resampling::Bilinear)));
            }
        }
    }

    /// Tiles drawn at once are those drawn pixel by pixel, of one raster and of several, the first
    /// that has something at a place showing there.
    #[test]
    fn tiles_drawn_at_once_are_the_same(grids in prop::collection::vec(raster(), 1..5), (z, x, y) in tile(), size in 1..9u32, mode in prop::sample::select(MODES.to_vec())) {
        let first = &grids[0];
        let slow = PixelByPixel(first);
        prop_assert!(same_tile(&first.render_tile_mercator(z, x, y, size, mode), &slow.render_tile_mercator(z, x, y, size, mode)));
        let places = mercator_lon_lats(z, x, y, size);
        let bounds = mercator_tile_bounds(z, x, y);
        let one = first.render_tile_lon_lats(&places, bounds, size, mode);
        prop_assert!(same_tile(&one, &slow.render_tile_lon_lats(&places, bounds, size, mode)));

        // What several show, worked out from what each has.
        let of_all = |have: &dyn Fn(&RgbaGrid, usize) -> Pixel| -> Option<Vec<u8>> {
            let tile: Vec<u8> = (0..(size * size) as usize).flat_map(|i| grids.iter().filter_map(|g| have(g, i)).find(|p| p[3] > 0).unwrap_or([0; 4])).collect();
            tile.chunks(4).any(|p| p[3] > 0).then_some(tile)
        };
        let clear = |t: Option<Vec<u8>>| t.map(|t| t.chunks(4).flat_map(|p| if p[3] == 0 { [0; 4] } else { [p[0], p[1], p[2], p[3]] }).collect::<Vec<u8>>());
        let mosaic = ImageryMosaic::new(grids.clone()).unwrap();
        let boxed = BoxedImageryMosaic::new(grids.iter().map(|g| Box::new(g.clone()) as Box<dyn ImagerySource>).collect()).unwrap();
        // A box in degrees around each: beyond it a raster's edge pixels still give half a pixel.
        let drawn: Vec<Option<Vec<u8>>> = grids.iter().map(|g| g.render_tile_mercator(z, x, y, size, mode)).collect();
        let want = of_all(&|g, i| {
            let k = grids.iter().position(|h| std::ptr::eq(g, h)).unwrap();
            drawn[k].as_ref().filter(|_| g.bounds().overlaps(&bounds)).map(|t| [t[i * 4], t[i * 4 + 1], t[i * 4 + 2], t[i * 4 + 3]])
        });
        let boxed_tile = clear(boxed.render_tile_mercator(z, x, y, size, mode));
        prop_assert!(same_tile(&boxed_tile, &want), "{boxed_tile:?} for {want:?}");
        prop_assert!(same_but_faint(&clear(boxed.render_tile_lon_lats(&places, bounds, size, mode)), &want) || mode == Resampling::Nearest);
        // This one asks a raster only within its box, when there are others.
        let within = of_all(&|g, i| {
            let (lon, lat) = places[i];
            let alone = grids.iter().filter(|g| g.bounds().overlaps(&bounds)).count() == 1;
            let asked = if alone { g.bounds().overlaps(&bounds) } else { g.bounds().contains(lon, lat) };
            asked.then(|| g.sample(lon, lat, mode)).flatten()
        });
        prop_assert!(same_tile(&clear(mosaic.render_tile_lon_lats(&places, bounds, size, mode)), &within));
        prop_assert!(same_but_faint(&clear(mosaic.render_tile_mercator(z, x, y, size, mode)), &within) || mode == Resampling::Nearest);
        for (lon, lat) in places {
            let want = grids.iter().filter(|g| g.bounds().contains(lon, lat)).filter_map(|g| g.sample(lon, lat, mode)).find(|p| p[3] > 0);
            prop_assert_eq!(mosaic.sample(lon, lat, mode), want);
            prop_assert_eq!(boxed.sample(lon, lat, mode), want);
            let p = WebMercator.to_face(lon, lat);
            let want = grids.iter().filter(|g| g.bounds().contains(lon, lat)).filter_map(|g| g.sample_mercator(p.x, p.y, mode)).find(|p| p[3] > 0);
            if mode == Resampling::Bilinear {
                let faint = |p: &Pixel| p.is_none_or(|p| p[3] <= 1);
                for got in [mosaic.sample_mercator(p.x, p.y, mode), boxed.sample_mercator(p.x, p.y, mode)] {
                    prop_assert!(alike(&got, &want) || faint(&got) || faint(&want));
                }
            }
        }
        let all = mosaic.bounds();
        prop_assert_eq!(all, boxed.bounds());
        let ends = |f: fn(&LonLatBounds) -> f64, g: fn(f64, f64) -> f64| grids.iter().map(|b| f(&b.bounds())).reduce(g).unwrap();
        prop_assert_eq!([all.west, all.south, all.east, all.north], [ends(|b| b.west, f64::min), ends(|b| b.south, f64::min), ends(|b| b.east, f64::max), ends(|b| b.north, f64::max)]);
    }

    /// Boxes in longitude and latitude, against whole turns tried one by one.
    #[test]
    fn boxes_meet_on_some_turn(a in (-360..360i32, -9..9i32, 0..400i32, 0..9i32), b in (-180..180i32, -9..9i32, 0..180i32, 0..9i32), p in (-180..180i32, -9..9i32)) {
        let bounds = |(w, s, dx, dy): (i32, i32, i32, i32)| LonLatBounds { west: w.into(), south: (s * 10).into(), east: (w + dx).into(), north: ((s + dy) * 10).into() };
        let (a, b, p) = (bounds(a), bounds(b), (f64::from(p.0), f64::from(p.1 * 10)));
        let turns = [-720.0, -360.0, 0.0, 360.0, 720.0];
        let contains = |b: &LonLatBounds, near: &[f64]| p.1 >= b.south && p.1 <= b.north && (b.east - b.west >= 359.5 || near.iter().any(|t| p.0 + t >= b.west && p.0 + t <= b.east));
        prop_assert_eq!(a.contains(p.0, p.1), contains(&a, &turns), "{:?} {:?}", a, p);
        prop_assert_eq!(b.contains(p.0, p.1), contains(&b, &turns), "{:?} {:?}", b, p);
        // Two boxes are looked at one turn apart at most, as tiles and rasters are.
        let round = [&a, &b].iter().any(|b| b.east - b.west >= 359.5);
        let meet = a.south <= b.north && b.south <= a.north && (round || turns[1..4].iter().any(|t| a.west + t <= b.east && b.west <= a.east + t));
        prop_assert_eq!(a.overlaps(&b), meet, "{:?} {:?}", a, b);
        prop_assert_eq!(b.overlaps(&a), meet);
        prop_assert_eq!(a.is_global_lon(), a.east - a.west > 359.0);
    }

    /// A plane comes back from its pixels, and any elevation stays between those around it, with the
    /// missing ones left out.
    #[test]
    fn elevations_stay_between_their_neighbours(
        plane in (-100.0..100.0f64, -9.0..9.0f64, -9.0..9.0f64), given in prop::collection::vec(prop_oneof![5 => (-500.0..9000.0f64).prop_map(|v| v as f32), 1 => Just(f32::NAN), 1 => Just(-9999.0f32), 1 => Just(f32::INFINITY)], 30),
        at in (0.0..6.0f64, 0.0..5.0f64), metres in any::<bool>(),
    ) {
        // Six by five pixels, two degrees (or 200 km) wide, from 10 E, 40 N on.
        let tf = if metres { GeoTransform { origin_lon: 1.0e6, origin_lat: 5.0e6, pixel_lon: 2.0e5, pixel_lat: -2.0e5 } } else { GeoTransform { origin_lon: 10.0, origin_lat: 40.0, pixel_lon: 2.0, pixel_lat: -2.0 } };
        let crs = if metres { GridCrs::WebMercator3857 } else { GridCrs::Geographic };
        let place = |c: f64, r: f64| {
            let (x, y) = (tf.origin_lon + c * tf.pixel_lon, tf.origin_lat + r * tf.pixel_lat);
            if metres { mercator_m_to_lon_lat(x, y) } else { (x, y) }
        };
        let (lon, lat) = place(at.0, at.1);
        let height = |c: f64, r: f64| plane.0 + plane.1 * c + plane.2 * r;
        let flat = DemGrid::new_with_crs(6, 5, tf, crs, (0..30).map(|i| height(f64::from(i % 6) + 0.5, f64::from(i / 6) + 0.5) as f32).collect(), None);
        let inner = (0.5..=5.5).contains(&at.0) && (0.5..=4.5).contains(&at.1);
        let got = flat.sample(lon, lat, Resampling::Bilinear).unwrap();
        if inner {
            prop_assert!((f64::from(got) - height(at.0, at.1)).abs() < 1e-3, "{got} for {}", height(at.0, at.1));
        }
        let nearest = flat.sample(lon, lat, Resampling::Nearest).unwrap();
        let (c, r) = (at.0.floor().min(5.0), at.1.floor().min(4.0));
        let to_line = [at.0, at.1].iter().map(|v| (v - v.round()).abs()).fold(1.0, f64::min);
        prop_assert!(to_line < 1e-6 || (f64::from(nearest) - height(c + 0.5, r + 0.5)).abs() < 1e-3);

        let dem = DemGrid::new_with_crs(6, 5, tf, crs, given.clone(), Some(-9999.0));
        let there = |c: i32, r: i32| ((0..6).contains(&c) && (0..5).contains(&r)).then(|| given[(r * 6 + c) as usize]).filter(|v| v.is_finite() && *v != -9999.0);
        let (c, r) = ((at.0 - 0.5).floor() as i32, (at.1 - 0.5).floor() as i32);
        let (u, v) = (at.0 - 0.5 - f64::from(c), at.1 - 0.5 - f64::from(r));
        let around: Vec<(f64, f64)> = [(0, 0, (1.0 - u) * (1.0 - v)), (1, 0, u * (1.0 - v)), (0, 1, (1.0 - u) * v), (1, 1, u * v)].iter().filter_map(|&(i, j, w)| Some((f64::from(there(c + i, r + j)?), w))).collect();
        let share: f64 = around.iter().map(|(_, w)| w).sum();
        let p = WebMercator.to_face(lon, lat);
        for got in [dem.sample(lon, lat, Resampling::Bilinear), dem.sample_mercator(p.x, p.y, Resampling::Bilinear), DemMosaic::new(vec![dem.clone(), flat.clone()]).unwrap().sample(lon, lat, Resampling::Bilinear).filter(|_| share > 0.0)] {
            if share > 1e-6 {
                let want = around.iter().map(|(h, w)| h * w).sum::<f64>() / share;
                let got = f64::from(got.unwrap());
                prop_assert!((got - want).abs() < 0.05, "{got} for {want}");
                let (lo, hi) = around.iter().fold((f64::MAX, f64::MIN), |(a, b), (h, _)| (a.min(*h), b.max(*h)));
                prop_assert!((lo - 1e-2..=hi + 1e-2).contains(&got));
            } else if share == 0.0 {
                prop_assert_eq!(got, None);
            }
        }
        // Where the first has nothing the next does; beyond them there is nothing.
        let both = DemMosaic::new(vec![dem.clone(), flat.clone()]).unwrap();
        for mode in MODES {
            prop_assert_eq!(both.sample(lon, lat, mode), dem.sample(lon, lat, mode).or(flat.sample(lon, lat, mode)));
            prop_assert_eq!(both.sample(lon - 90.0, lat, mode), None);
            prop_assert_eq!(dem.sample(lon - 90.0, lat, mode), None);
        }
        prop_assert_eq!(both.bounds(), flat.bounds());
    }

    /// The middle of each pixel of a tile, from its north-west corner on.
    #[test]
    fn the_pixels_of_a_tile_are_where_they_are((z, x, y) in tile(), size in 1..9u32) {
        let n = f64::from(1u32 << z);
        let b = mercator_tile_bounds(z, x, y);
        prop_assert_eq!((b.west, b.south), WebMercator.to_lon_lat(0, f64::from(x) / n, f64::from(y) / n));
        prop_assert_eq!((b.east, b.north), WebMercator.to_lon_lat(0, f64::from(x + 1) / n, f64::from(y + 1) / n));
        let all = mercator_lon_lats(z, x, y, size);
        prop_assert_eq!(all.len(), (size * size) as usize);
        for (i, (lon, lat)) in all.into_iter().enumerate() {
            let (c, r) = (i as u32 % size, i as u32 / size);
            let part = |k: u32| (f64::from(k) + 0.5) / f64::from(size);
            let want = WebMercator.to_lon_lat(0, (f64::from(x) + part(c)) / n, (f64::from(y) + 1.0 - part(r)) / n);
            prop_assert!((lon - want.0).abs() < 1e-9 && (lat - want.1).abs() < 1e-9);
            // Metres and back.
            let (mx, my) = lon_lat_to_mercator_m(lon, lat);
            let p = WebMercator.to_face(lon, lat);
            prop_assert!((mx - (p.x * 2.0 - 1.0) * WEB_MERCATOR_HALF_WORLD).abs() < 1e-6 && (my - (p.y * 2.0 - 1.0) * WEB_MERCATOR_HALF_WORLD).abs() < 1e-6);
            let (lo, la) = mercator_m_to_lon_lat(mx, my);
            prop_assert!((lo - lon).abs() < 1e-9 && (la - lat).abs() < 1e-9);
        }
    }
}

/// The numbers that are known: the half of the world's width, and its top.
#[test]
fn metres_of_web_mercator() {
    assert!((WEB_MERCATOR_HALF_WORLD - 20_037_508.342_789_244).abs() < 1e-6);
    let near = |a: (f64, f64), b: (f64, f64)| (a.0 - b.0).abs() < 1e-3 && (a.1 - b.1).abs() < 1e-3;
    assert!(near(lon_lat_to_mercator_m(180.0, 0.0), (20_037_508.343, 0.0)));
    assert!(near(lon_lat_to_mercator_m(139.767, 35.681), (15_558_791.270, 4_256_815.777)));
    for lat in [85.06, 89.9, 90.0] {
        assert!(near(lon_lat_to_mercator_m(0.0, lat), (0.0, 20_037_508.343)));
        assert!(near(lon_lat_to_mercator_m(0.0, -lat), (0.0, -20_037_508.343)));
    }
}

/// Across the antimeridian, from either side of it, in degrees and in metres: a raster shows on both
/// sides, by pixels and by tiles. What was beyond 180 degrees used to be left out.
#[test]
fn a_raster_across_the_antimeridian() {
    let metres = WEB_MERCATOR_HALF_WORLD / 180.0;
    for west in [170.0, -190.0] {
        for (crs, unit) in [(GridCrs::Geographic, 1.0), (GridCrs::WebMercator3857, metres)] {
            let tf = GeoTransform { origin_lon: west * unit, origin_lat: 10.0 * unit, pixel_lon: 2.0 * unit, pixel_lat: -2.0 * unit };
            // Each column its own shade: 10, 20 to 100 from west to east.
            let shades: Vec<u8> = (0..100).flat_map(|i| [i % 10 * 10 + 10, 0, 0, 255]).collect();
            let g = RgbaGrid::new_with_crs(10, 10, tf, crs, shades);
            let dem = DemGrid::new_with_crs(10, 10, tf, crs, (0..100).map(|i| (i % 10 * 10 + 10) as f32).collect(), None);
            let mosaic = ImageryMosaic::new(vec![g.clone(), g.clone()]).unwrap();
            for mode in MODES {
                for (lon, shade) in [(171.0, 10), (179.0, 50), (-179.0, 60), (-171.0, 100)] {
                    assert_eq!(g.sample(lon, 1.0, mode).map(|p| p[0]), Some(shade), "{lon} of {west}, {crs:?}");
                    assert_eq!(dem.sample(lon, 1.0, mode).map(|v| v.round()), Some(f32::from(shade)));
                    assert_eq!(mosaic.sample(lon, 1.0, mode).map(|p| p[0]), Some(shade));
                    let p = WebMercator.to_face(lon, 1.0);
                    assert_eq!(g.sample_mercator(p.x, p.y, mode).map(|p| p[0]), Some(shade));
                    assert_eq!(dem.sample_mercator(p.x, p.y, mode).map(|v| v.round()), Some(f32::from(shade)));
                }
                assert_eq!((g.sample(160.0, 1.0, mode), g.sample(-160.0, 1.0, mode), g.sample(0.0, 1.0, mode)), (None, None, None));
                // The tiles on both sides, 45 degrees wide: opaque where the raster is.
                for s in [&g as &dyn ImagerySource, &mosaic] {
                    let opaque = |x: u32| s.render_tile_mercator(3, x, 4, 18, mode).unwrap().chunks(4).filter(|p| p[3] == 255).count();
                    assert_eq!((opaque(7), opaque(0)), (4 * 4, 4 * 4));
                    assert!(s.render_tile_mercator(3, 6, 4, 18, mode).is_none() && s.render_tile_mercator(3, 1, 4, 18, mode).is_none());
                }
            }
        }
    }
}

/// No raster at all is no mosaic.
#[test]
fn a_mosaic_of_nothing() {
    assert!(ImageryMosaic::new(vec![]).is_err() && BoxedImageryMosaic::new(vec![]).is_err() && DemMosaic::new(vec![]).is_err());
    assert_eq!(LonLatBounds::global(), LonLatBounds { west: -180.0, south: -90.0, east: 180.0, north: 90.0 });
}

/// A fault in one of the rasters is one of the mosaic.
#[test]
fn a_mosaic_says_what_went_wrong() {
    struct Faulty;
    impl ImagerySource for Faulty {
        fn bounds(&self) -> LonLatBounds {
            LonLatBounds::global()
        }
        fn sample(&self, _: f64, _: f64, _: Resampling) -> Pixel {
            None
        }
        fn check_error(&self) -> anyhow::Result<()> {
            anyhow::bail!("a hole")
        }
    }
    let sound = || Box::new(RgbaGrid::new(1, 1, GeoTransform { origin_lon: 0.0, origin_lat: 1.0, pixel_lon: 1.0, pixel_lat: -1.0 }, vec![1; 4])) as Box<dyn ImagerySource>;
    assert!(BoxedImageryMosaic::new(vec![sound(), sound()]).unwrap().check_error().is_ok());
    assert!(BoxedImageryMosaic::new(vec![sound(), Box::new(Faulty)]).unwrap().check_error().is_err());
}
