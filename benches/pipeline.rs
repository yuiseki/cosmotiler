use std::time::Instant;

use equaltiles_builder_rs::archive;
use equaltiles_builder_rs::geom::{Pt, Rect, clip_polygon, simplify};
use equaltiles_builder_rs::osm::{Feature, Geom};
use equaltiles_builder_rs::project::{TOL, project_line, project_polygon};
use equaltiles_builder_rs::schema::{self, LANDUSE, Props};
use equaltiles_builder_rs::tiler::{self, FaceFeature, FaceGeom};

fn bench(name: &str, iters: u32, mut f: impl FnMut()) {
    // Warmup
    f();
    let t = Instant::now();
    for _ in 0..iters {
        f();
    }
    let dt = t.elapsed();
    let per_us = dt.as_secs_f64() * 1e6 / iters as f64;
    println!("{name:<36} {:>9.2} us/iter  ({iters} iters, {:.3}s total)", per_us, dt.as_secs_f64());
}

fn noisy_ring(cx: f64, cy: f64, r: f64, n: usize) -> Vec<Pt> {
    let mut pts = Vec::with_capacity(n + 1);
    for i in 0..n {
        let a = 2.0 * std::f64::consts::PI * (i as f64) / (n as f64);
        let wobble = 1.0 + 0.08 * (a * 7.0).sin() + 0.03 * (a * 23.0).cos();
        pts.push([cx + r * wobble * a.cos(), cy + r * wobble * a.sin()]);
    }
    pts.push(pts[0]);
    pts
}

fn main() {
    println!("=== equaltiles-builder-rs micro-benchmarks ===");

    let line_ll: Vec<Pt> = (0..500).map(|i| [139.0 + i as f64 * 0.002, 35.5 + (i as f64 * 0.05).sin() * 0.05]).collect();
    bench("project_line (500 pts)", 200, || {
        let out = project_line(&line_ll, TOL);
        std::hint::black_box(out);
    });

    let poly_ll = noisy_ring(139.7, 35.7, 0.3, 1000);
    bench("project_polygon (1000 pts)", 50, || {
        let out = project_polygon(&poly_ll, &[], TOL);
        std::hint::black_box(out);
    });

    let face_ring = noisy_ring(0.5, 0.5, 0.15, 2000);
    bench("simplify (2000 pts)", 500, || {
        let out = simplify(&face_ring, 0.5 / (4096.0 * 64.0));
        std::hint::black_box(out);
    });

    let tile_r = Rect { x0: 0.45, y0: 0.45, x1: 0.55, y1: 0.55 };
    bench("clip_polygon (2000 pts)", 500, || {
        let out = clip_polygon(&face_ring, &[], &tile_r);
        std::hint::black_box(out);
    });

    let ff = FaceFeature {
        face: 1,
        layer: LANDUSE,
        props: 0,
        min: 4,
        max: 9,
        geom: FaceGeom::Polygons(vec![(face_ring.clone(), vec![])]),
    };
    bench("tiler::cut z=8 (2000-pt poly)", 20, || {
        let out = tiler::cut(&ff, 8);
        std::hint::black_box(out);
    });

    let road_features: Vec<Feature> = (0..200)
        .map(|i| Feature {
            class: schema::line(&[("highway", "primary"), ("name", "Route 1")][..]).unwrap(),
            geom: Geom::Line(vec![
                [139.65 + (i % 20) as f64 * 0.005, 35.65 + (i / 20) as f64 * 0.005],
                [139.655 + (i % 20) as f64 * 0.005, 35.652 + (i / 20) as f64 * 0.005],
                [139.66 + (i % 20) as f64 * 0.005, 35.655 + (i / 20) as f64 * 0.005],
            ]),
        })
        .collect();
    let (ffs, props, _) = tiler::project(road_features);
    let tiled = tiler::tile(&ffs, &props, 8, 8);
    let (_, sample_fs) = tiled.tiles.iter().max_by_key(|(_, fs)| fs.len()).unwrap();
    let sample_props = &tiled.props;

    let mut last_mlt = vec![];
    bench("tiler::encode (MLT)", 500, || {
        last_mlt = tiler::encode(sample_fs, sample_props).unwrap();
        std::hint::black_box(&last_mlt);
    });

    bench("archive::gzip", 500, || {
        let gz = archive::gzip(&last_mlt).unwrap();
        std::hint::black_box(gz);
    });

    let _ = Props::default();
}
