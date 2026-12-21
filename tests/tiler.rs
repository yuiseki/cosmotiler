use cosmotiler::osm::{Feature, Geom};
use cosmotiler::equaltiles::{self as schema, LANDUSE, PLACES, ROADS, WATER};
use cosmotiler::schema::{Class, Props};
use cosmotiler::tiler::{self, EXTENT, FaceFeature, FaceGeom, TileFeature, TileGeom};

fn rect_ring(x0: f64, y0: f64, x1: f64, y1: f64) -> Vec<[f64; 2]> {
    vec![[x0, y0], [x1, y0], [x1, y1], [x0, y1], [x0, y0]]
}

fn ring_area_i32(ring: &[[i32; 2]]) -> f64 {
    let mut a = 0.0;
    for w in ring.windows(2) {
        a += (w[0][0] as f64) * (w[1][1] as f64) - (w[1][0] as f64) * (w[0][1] as f64);
    }
    a / 2.0
}

#[test]
fn tile_pipeline_merges_unnamed_roads_below_name_min_and_splits_above() {
    let r1 = Feature {
        class: schema::line(&[("highway", "motorway"), ("name", "Road A")][..]).unwrap(),
        geom: Geom::Line(vec![[139.70, 35.68], [139.72, 35.68]]),
    };
    let r2 = Feature {
        class: schema::line(&[("highway", "motorway"), ("name", "Road B")][..]).unwrap(),
        geom: Geom::Line(vec![[139.72, 35.68], [139.74, 35.68]]),
    };
    let (ffs, props, _) = tiler::project(vec![r1, r2]);
    let tiled = tiler::tile(&ffs, &props, 8, 9);

    // At Norder 8 (< name_min 9), both roads lose their names and merge into one feature.
    let z8: Vec<_> = tiled.tiles.iter().filter(|(k, _)| k.0 == 8).collect();
    assert!(!z8.is_empty());
    for (_, fs) in &z8 {
        let road_fs: Vec<_> = fs.iter().filter(|f| f.layer == ROADS).collect();
        assert_eq!(road_fs.len(), 1, "roads without names at z8 should merge");
        assert_eq!(tiled.props[road_fs[0].props as usize].str("name"), None);
    }

    // At Norder 9 (>= name_min 9), they keep distinct names and stay separate where both appear.
    let z9_names: std::collections::HashSet<_> = tiled
        .tiles
        .iter()
        .filter(|(k, _)| k.0 == 9)
        .flat_map(|(_, fs)| fs.iter().filter_map(|f| tiled.props[f.props as usize].str("name").map(str::to_string)))
        .collect();
    assert!(z9_names.contains("Road A"));
    assert!(z9_names.contains("Road B"));
}

#[test]
fn polygon_cut_across_many_tiles_preserves_total_area() {
    // A face-space polygon spanning multiple tiles at Norder 6 (64x64 grid), with a hole.
    let outer = rect_ring(0.12, 0.15, 0.37, 0.42);
    let hole = vec![[0.20, 0.22], [0.20, 0.30], [0.28, 0.30], [0.28, 0.22], [0.20, 0.22]]; // clockwise
    let expected_face_area = (0.37 - 0.12) * (0.42 - 0.15) - (0.28 - 0.20) * (0.30 - 0.22);

    let ff = FaceFeature {
        face: 1,
        layer: LANDUSE,
        props: 0,
        min: 4,
        max: 6,
        geom: FaceGeom::Polygons(vec![(outer, vec![hole])]),
    };
    let props = vec![Props::new().with("kind", "forest")];

    for k in 4..=6u8 {
        let pieces = tiler::cut(&ff, k);
        assert!(pieces.len() > 1, "expected polygon to span multiple tiles at z={k}");
        let total_px_area: f64 = pieces
            .iter()
            .map(|(_, g)| match g {
                TileGeom::Polygons(ps) => ps
                    .iter()
                    .map(|rings| rings.iter().map(|r| ring_area_i32(r)).sum::<f64>())
                    .sum::<f64>(),
                _ => 0.0,
            })
            .sum();
        let scale = ((1u64 << k) as f64) * EXTENT;
        let expected_px_area = expected_face_area * scale * scale;
        let rel_err = (total_px_area - expected_px_area).abs() / expected_px_area;
        assert!(rel_err < 1e-3, "z={k}: got {total_px_area}, expected {expected_px_area} (rel_err={rel_err})");

        // All quantized coordinates must lie within [0, 4096].
        for (_, g) in &pieces {
            if let TileGeom::Polygons(ps) = g {
                for rings in ps {
                    for r in rings {
                        for &[x, y] in r {
                            assert!((0..=4096).contains(&x) && (0..=4096).contains(&y), "coord out of tile bounds: [{x}, {y}]");
                        }
                    }
                }
            }
        }
        // Also verify grouping and MLT encoding succeed.
        let tiled = tiler::tile(std::slice::from_ref(&ff), &props, k, k);
        for (_, fs) in &tiled.tiles {
            let bytes = tiler::encode(fs, &tiled.props).unwrap();
            assert!(!bytes.is_empty());
        }
    }
}

#[test]
fn tiny_polygon_below_min_area_is_dropped() {
    // At Norder 4, 1 tile = 4096 px, face = 16 * 4096 = 65536 px.
    // A 1px x 1px square in face units is 1 / 65536 (~1.5e-5), area = 1 px^2 < MIN_AREA_PX (4.0).
    let d = 1.0 / (16.0 * EXTENT);
    let ff = FaceFeature {
        face: 0,
        layer: WATER,
        props: 0,
        min: 4,
        max: 4,
        geom: FaceGeom::Polygons(vec![(rect_ring(0.5, 0.5, 0.5 + d, 0.5 + d), vec![])]),
    };
    assert!(tiler::cut(&ff, 4).is_empty());
}

#[test]
fn encode_handles_all_geometry_types_and_properties_deterministically() {
    let features = vec![
        Feature {
            class: Class {
                layer: PLACES,
                props: Props::new().with("kind", "locality").with("kind_detail", "city").with("name", "Tokyo"),
                min: 5,
                max: 5,
                min_px: None,
            },
            geom: Geom::Point([139.767, 35.681]),
        },
        Feature {
            class: Class {
                layer: ROADS,
                props: Props::new()
                    .with("kind", "highway")
                    .with("kind_detail", "motorway")
                    .with("name", "Shuto")
                    .with("ref", "C1")
                    .with("layer", 1i64)
                    .with("is_bridge", true),
                min: 5,
                max: 5,
                min_px: None,
            },
            geom: Geom::Line(vec![[139.70, 35.65], [139.77, 35.68], [139.82, 35.70]]),
        },
        Feature {
            class: Class {
                layer: WATER,
                props: Props::new().with("kind", "water").with("kind_detail", "lake"),
                min: 5,
                max: 5,
                min_px: None,
            },
            geom: Geom::Area(vec![(rect_ring(139.72, 35.66, 139.79, 35.72), vec![])]),
        },
    ];
    let (ffs, props, _) = tiler::project(features);
    let tiled1 = tiler::tile(&ffs, &props, 5, 5);
    let tiled2 = tiler::tile(&ffs, &props, 5, 5);
    assert_eq!(tiled1.tiles.len(), tiled2.tiles.len());
    for (key, fs1) in &tiled1.tiles {
        let fs2 = &tiled2.tiles[key];
        let b1 = tiler::encode(fs1, &tiled1.props).unwrap();
        let b2 = tiler::encode(fs2, &tiled2.props).unwrap();
        assert!(!b1.is_empty());
        assert_eq!(b1, b2, "MLT encoding must be deterministic for tile {key:?}");
    }
}

mod split_matches_direct {
    // Splitting an area in halves along tile edges first is only a speed-up: every tile must cover
    // what it covers when each tile is cut from the whole area. Rings that cross themselves are
    // where it went wrong (a half with a net area of nothing or less was left out, and a half with
    // the rectangle's area taken for the full rectangle): land along Hudson Bay was lost in a
    // regional extract whose coastline ends were joined across the land. With such rings the pieces
    // can come out joined differently (two overlapping polygons, or one ring over itself), so what is
    // compared is the winding number, summed over a tile's rings, at points inside the tile.
    use cosmotiler::tiler::{EXTENT, cut_area};
    use std::collections::{BTreeMap, BTreeSet};

    type Per = BTreeMap<(u32, u32), Vec<Vec<Vec<[i32; 2]>>>>;

    fn per(o: &[[f64; 2]], hs: &[Vec<[f64; 2]>], subdivide_from: u64) -> Per {
        let mut p = Per::new();
        cut_area(9, o, hs, subdivide_from, &mut p);
        p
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

    /// Tiles where the two differ, with the first point that differs.
    fn differ(a: &Per, b: &Per) -> Vec<((u32, u32), [f64; 2], i32, i32)> {
        let keys: BTreeSet<_> = a.keys().chain(b.keys()).collect();
        let total = |p: &Per, k: &(u32, u32), x: f64, y: f64| -> i32 {
            p.get(k).map_or(0, |ps| ps.iter().flatten().map(|r| winding(r, x, y)).sum())
        };
        let mut out = vec![];
        for k in keys {
            'tile: for i in 0..32 {
                for j in 0..32 {
                    let (x, y) = ((i as f64 + 0.37) * 128.0, (j as f64 + 0.61) * 128.0);
                    let (wa, wb) = (total(a, k, x, y), total(b, k, x, y));
                    if wa != wb {
                        out.push((*k, [x, y], wa, wb));
                        break 'tile;
                    }
                }
            }
        }
        out
    }

    /// A star of n points around (cx, cy) tiles, radii from a small generator; `step` > 1 makes it
    /// cross itself.
    fn star(seed: u64, n: usize, step: usize, cx: f64, cy: f64, r: f64) -> Vec<[f64; 2]> {
        let mut x = seed;
        let mut rnd = || {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            (x % 10_000) as f64 / 10_000.0
        };
        let pts: Vec<[f64; 2]> = (0..n)
            .map(|i| {
                let a = std::f64::consts::TAU * i as f64 / n as f64;
                let rr = r * (0.4 + 0.6 * rnd());
                [(cx + rr * a.cos()) * EXTENT, (cy + rr * a.sin()) * EXTENT]
            })
            .collect();
        let mut ring: Vec<[f64; 2]> = (0..n).map(|i| pts[(i * step) % n]).collect();
        ring.push(ring[0]);
        ring
    }

    #[test]
    fn on_rings_that_cross_themselves() {
        for seed in 1..40u64 {
            for (n, step) in [(7, 2), (9, 4), (11, 3), (40, 1), (41, 7)] {
                let o = star(seed * 7919 + n as u64, n, step, 20.0, 30.0, 9.0);
                let d = differ(&per(&o, &[], u64::MAX), &per(&o, &[], 5));
                assert!(d.is_empty(), "seed {seed} n {n} step {step}: {} tiles, first {:?}", d.len(), d[0]);
            }
        }
    }

    #[test]
    fn with_holes() {
        for seed in 1..40u64 {
            let o = star(seed, 30, 1, 20.0, 30.0, 9.0);
            let mut h = star(seed + 1000, 9, 2, 20.0, 30.0, 4.0);
            h.reverse();
            let d = differ(&per(&o, &[h.clone()], u64::MAX), &per(&o, &[h], 5));
            assert!(d.is_empty(), "seed {seed}: {} tiles, first {:?}", d.len(), d[0]);
        }
    }

    #[test]
    fn a_bow_tie_whose_one_half_winds_clockwise() {
        // Crosses itself once: one loop counter-clockwise, the other clockwise and larger, so a half
        // of the split has a net area below nothing. Land along Hudson Bay was lost that way, in a
        // regional extract whose coastline ends were joined across the land.
        let t = EXTENT;
        let o = vec![[0.0, 0.0], [16.3 * t, 6.2 * t], [16.3 * t, 0.1 * t], [0.0, 4.1 * t], [0.0, 0.0]];
        let (a, b) = (per(&o, &[], u64::MAX), per(&o, &[], 5));
        assert!(a.len() >= 40, "{}", a.len());
        let d = differ(&a, &b);
        assert!(d.is_empty(), "{} tiles, first {:?}", d.len(), d[0]);
    }
}

#[test]
fn low_zoom_min_area_drops_subpixel_polygons_below_max_order() {
    // At z=10, 1 tile is 4096 grid units; a 16x16 grid square (area 256 px^2 = 1x1 CSS px) is
    // kept at max_order (k == max_order) but dropped below max_order (LOW_ZOOM_MIN_AREA_PX = 1024).
    let d = 16.0 / ((1u64 << 10) as f64 * EXTENT);
    let ring = vec![[0.5, 0.5], [0.5 + d, 0.5], [0.5 + d, 0.5 + d], [0.5, 0.5 + d], [0.5, 0.5]];
    let ff = FaceFeature {
        face: 0,
        layer: LANDUSE,
        props: 0,
        min: 10,
        max: 14,
        geom: FaceGeom::Polygons(vec![(ring, vec![])]),
    };
    let z10_below_max: Vec<_> = tiler::pieces_of(&ff, 10, 14).filter(|(k, _)| k.0 == 10).collect();
    assert!(z10_below_max.is_empty(), "sub-2px polygon at z10 (below max 14) should be dropped");

    let z10_at_max: Vec<_> = tiler::pieces_of(&ff, 10, 10).collect();
    assert!(!z10_at_max.is_empty(), "polygon at max_order=10 should be kept");
}

#[test]
fn a_line_shorter_than_its_classes_min_size_is_dropped_below_max_order() {
    // As Planetiler's setMinPixelSize on a line: its length in pixels of a 256-pixel tile. A line
    // 1.5 px long at z10 goes with a 2 px minimum and stays with 1 px, with none given (the
    // default keeps lines), and at the highest zoom.
    let px = 1.0 / ((1u64 << 10) as f64 * 256.0);
    let line = vec![[0.5, 0.5], [0.5 + 1.5 * px, 0.5]];
    let ff = FaceFeature { face: 0, layer: ROADS, props: 0, min: 10, max: 14, geom: FaceGeom::Lines(vec![line]) };
    static TWO: [(u8, f64); 1] = [(u8::MAX, 2.0)];
    static ONE: [(u8, f64); 1] = [(u8::MAX, 1.0)];
    let at10 = |max: u8, min_px: Option<&'static [(u8, f64)]>| tiler::pieces_of_sized(&ff, 10, max, min_px).filter(|(k, _)| k.0 == 10).count();
    assert_eq!(at10(14, Some(&TWO)), 0);
    assert_eq!(at10(14, Some(&ONE)), 1);
    assert_eq!(at10(14, None), 1);
    assert_eq!(at10(10, Some(&TWO)), 1);
}

#[test]
fn a_tiny_line_of_a_class_with_no_minimum_is_kept_where_it_rounds_to_two_points() {
    // Under a sixteenth of a pixel, across a rounding boundary of the 4096 grid: kept with an
    // explicit minimum of 0 (Planetiler keeps it, and merging then joins the lines it links),
    // dropped with none given, as before.
    let unit = 1.0 / ((1u64 << 10) as f64 * EXTENT);
    let line = vec![[0.5 + 0.3 * unit, 0.5], [0.5 + 0.9 * unit, 0.5]];
    let ff = FaceFeature { face: 0, layer: ROADS, props: 0, min: 10, max: 14, geom: FaceGeom::Lines(vec![line]) };
    static ZERO: [(u8, f64); 1] = [(u8::MAX, 0.0)];
    let at10 = |min_px: Option<&'static [(u8, f64)]>| tiler::pieces_of_sized(&ff, 10, 14, min_px).filter(|(k, _)| k.0 == 10).count();
    assert_eq!(at10(Some(&ZERO)), 1);
    assert_eq!(at10(None), 0);
}

#[test]
fn thin_point_labels_keeps_highest_population_per_grid_cell() {
    use cosmotiler::props::Props;

    let layer_id = 11u8;
    let other_layer = 16u8;
    let props = vec![
        Props::new().with("name", "SmallA").with("population", 100i64),
        Props::new().with("name", "BigCity").with("population", 100_000i64),
        Props::new().with("name", "MediumB").with("population", 5_000i64),
        Props::new().with("name", "OtherCell").with("population", 50i64),
    ];
    let fs = vec![
        TileFeature { layer: layer_id, props: 0, geom: TileGeom::Point([100, 100]) },
        TileFeature { layer: layer_id, props: 1, geom: TileGeom::Point([200, 200]) }, // same 512x512 cell
        TileFeature { layer: layer_id, props: 2, geom: TileGeom::Point([300, 150]) }, // same 512x512 cell
        TileFeature { layer: layer_id, props: 3, geom: TileGeom::Point([1000, 1000]) }, // different cell
        TileFeature { layer: other_layer, props: 0, geom: TileGeom::Point([120, 120]) }, // untouched layer
    ];
    let kept = tiler::thin_point_labels(fs, &props, layer_id, 8, 1);
    let label_props: Vec<u32> = kept.iter().filter(|f| f.layer == layer_id).map(|f| f.props).collect();
    assert_eq!(label_props.len(), 2);
    assert!(label_props.contains(&1), "highest population in cell 0 must survive");
    assert!(label_props.contains(&3), "label in separate cell must survive");
    assert_eq!(kept.iter().filter(|f| f.layer == other_layer).count(), 1);
}

#[test]
fn a_line_shorter_than_a_grid_unit_stays_only_with_a_minimum_size_of_zero() {
    // 0.6 of a unit of the 4096 grid at Norder 9, across a grid line so that its ends differ.
    let u = 1.0 / (512.0 * 4096.0);
    let geom = FaceGeom::Lines(vec![vec![[100.2 * u, 50.0 * u], [100.8 * u, 50.0 * u]]]);
    let ff = FaceFeature { face: 0, layer: 0, props: 0, min: 9, max: 9, geom };
    static ZERO: [(u8, f64); 1] = [(u8::MAX, 0.0)];
    assert_eq!(tiler::pieces_of_sized(&ff, 9, 14, None).count(), 0);
    let kept: Vec<_> = tiler::pieces_of_sized(&ff, 9, 14, Some(&ZERO)).collect();
    assert_eq!(kept.len(), 1);
    let TileGeom::Lines(ls) = &kept[0].1.geom else { panic!() };
    assert_eq!(ls, &vec![vec![[100, 50], [101, 50]]]);
}
