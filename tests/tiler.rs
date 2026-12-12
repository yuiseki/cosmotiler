use equaltiles_builder_rs::osm::{Feature, Geom};
use equaltiles_builder_rs::schema::{self, Class, LANDUSE, PLACES, Props, ROADS, WATER};
use equaltiles_builder_rs::tiler::{self, EXTENT, FaceFeature, FaceGeom, TileGeom};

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
        assert_eq!(tiled.props[road_fs[0].props as usize].name, None);
    }

    // At Norder 9 (>= name_min 9), they keep distinct names and stay separate where both appear.
    let z9_names: std::collections::HashSet<_> = tiled
        .tiles
        .iter()
        .filter(|(k, _)| k.0 == 9)
        .flat_map(|(_, fs)| fs.iter().filter_map(|f| tiled.props[f.props as usize].name.clone()))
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
    let props = vec![Props { kind: "forest".into(), ..Default::default() }];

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
                props: Props { kind: "locality".into(), kind_detail: Some("city".into()), name: Some("Tokyo".into()), name_min: 0, ..Default::default() },
                min: 5,
                max: 5,
            },
            geom: Geom::Point([139.767, 35.681]),
        },
        Feature {
            class: Class {
                layer: ROADS,
                props: Props {
                    kind: "highway".into(),
                    kind_detail: Some("motorway".into()),
                    name: Some("Shuto".into()),
                    name_min: 0,
                    r#ref: Some("C1".into()),
                    layer: Some(1),
                    is_bridge: true,
                    is_tunnel: false,
                },
                min: 5,
                max: 5,
            },
            geom: Geom::Line(vec![[139.70, 35.65], [139.77, 35.68], [139.82, 35.70]]),
        },
        Feature {
            class: Class {
                layer: WATER,
                props: Props { kind: "water".into(), kind_detail: Some("lake".into()), name_min: 0, ..Default::default() },
                min: 5,
                max: 5,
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
