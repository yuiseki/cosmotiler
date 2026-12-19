use cosmotiler::core::bundle::{DemEncoding, ImageFormat};
use cosmotiler::raster::encode::{decode_dem_pixel, encode_dem, encode_dem_pixel, encode_imagery};
use cosmotiler::raster::grid::{DemGrid, DemSource, GeoTransform, ImagerySource, Resampling, RgbaGrid};
use cosmotiler::raster::tiler::{RasterOptions, build_dem, build_imagery};

#[test]
fn dem_pixel_encodings_roundtrip_within_precision() {
    let heights = [-9500.0f32, -123.4, 0.0, 42.5, 3776.24, 8848.86];
    for &h in &heights {
        let t_rgb = encode_dem_pixel(h, DemEncoding::Terrarium);
        let t_back = decode_dem_pixel(t_rgb, DemEncoding::Terrarium);
        assert!((t_back - h).abs() <= 0.01, "terrarium {h}: got {t_back}");

        let m_rgb = encode_dem_pixel(h, DemEncoding::Mapbox);
        let m_back = decode_dem_pixel(m_rgb, DemEncoding::Mapbox);
        assert!((m_back - h).abs() <= 0.1, "mapbox {h}: got {m_back}");
    }
    // Terrarium supports deep ocean trenches down to -32768m.
    let trench = decode_dem_pixel(encode_dem_pixel(-10900.0, DemEncoding::Terrarium), DemEncoding::Terrarium);
    assert!((trench - (-10900.0)).abs() <= 0.01);
}

#[test]
fn imagery_encoders_produce_valid_png_webp_and_jpeg() {
    let size = 16u32;
    let mut rgba = vec![0u8; (size * size * 4) as usize];
    for i in 0..(size * size) as usize {
        rgba[i * 4] = (i % 256) as u8;
        rgba[i * 4 + 1] = 128;
        rgba[i * 4 + 2] = 64;
        rgba[i * 4 + 3] = 255;
    }
    let png = encode_imagery(&rgba, size, ImageFormat::Png).unwrap();
    assert_eq!(&png[..8], b"\x89PNG\r\n\x1a\n");

    let webp = encode_imagery(&rgba, size, ImageFormat::Webp).unwrap();
    assert_eq!(&webp[..4], b"RIFF");
    assert_eq!(&webp[8..12], b"WEBP");

    let jpg = encode_imagery(&rgba, size, ImageFormat::Jpeg).unwrap();
    assert_eq!(&jpg[..2], &[0xff, 0xd8]);
}

#[test]
fn dem_grid_bilinear_ignores_nodata() {
    let tf = GeoTransform { origin_lon: 0.0, origin_lat: 2.0, pixel_lon: 1.0, pixel_lat: -1.0 };
    // 2x2 grid: top-left=100, top-right=nodata, bottom-left=200, bottom-right=300
    let grid = DemGrid::new(2, 2, tf, vec![100.0, -9999.0, 200.0, 300.0], Some(-9999.0));
    // Sample near top-right (nodata) and top-left (100): must ignore -9999.
    let v = grid.sample(1.2, 1.5, Resampling::Bilinear).unwrap();
    assert!(v >= 100.0 && v <= 300.0, "nodata leaked into bilinear interpolation: {v}");
    // Pure nodata pixel with nearest returns None.
    assert_eq!(grid.sample(1.5, 1.5, Resampling::Nearest), None);
    // Out of bounds returns None.
    assert_eq!(grid.sample(10.0, 10.0, Resampling::Bilinear), None);
}

#[test]
fn build_global_imagery_bundle_covers_all_12_faces_and_pyramid() {
    let w = 72usize;
    let h = 36usize;
    let tf = GeoTransform { origin_lon: -180.0, origin_lat: 90.0, pixel_lon: 5.0, pixel_lat: -5.0 };
    let mut data = vec![0u8; w * h * 4];
    for r in 0..h {
        for c in 0..w {
            let idx = (r * w + c) * 4;
            data[idx] = ((c * 255) / w) as u8;
            data[idx + 1] = ((r * 255) / h) as u8;
            data[idx + 2] = 200;
            data[idx + 3] = 255;
        }
    }
    let grid = RgbaGrid::new(w, h, tf, data);
    // Verify antimeridian wrap works.
    assert!(grid.sample(179.9, 0.0, Resampling::Bilinear).is_some());

    let out = tempfile::tempdir().unwrap();
    let cache = tempfile::tempdir().unwrap();
    let opts = RasterOptions {
        min_order: 0,
        max_order: 1,
        tile_size: 32,
        resampling: Resampling::Bilinear,
        attribution: "Test Imagery".into(),
        source: "synthetic-imagery".into(),
    };
    let st = build_imagery(&grid, ImageFormat::Webp, &opts, out.path(), cache.path()).unwrap();
    assert_eq!(st.faces.len(), 12);
    // Per face: 1 tile at z=0 + 4 tiles at z=1 = 5 tiles; 12 * 5 = 60 tiles.
    assert_eq!(st.tiles, 60);

    let idx: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(out.path().join("index.json")).unwrap()).unwrap();
    assert_eq!(idx["kind"], "imagery");
    assert_eq!(idx["format"], "webp");
    assert_eq!(idx["tileSize"], 32);
    assert_eq!(idx["tiles"], 60);
    assert_eq!(idx["faces"].as_array().unwrap().len(), 12);
}

#[test]
fn build_regional_dem_bundle_prunes_empty_faces_and_writes_terrarium() {
    // Small regional DEM around Mt. Fuji (lon 138..140, lat 34..36).
    let w = 20usize;
    let h = 20usize;
    let tf = GeoTransform { origin_lon: 138.0, origin_lat: 36.0, pixel_lon: 0.1, pixel_lat: -0.1 };
    let data = vec![1500.0f32; w * h];
    let grid = DemGrid::new(w, h, tf, data, Some(-9999.0));

    let out = tempfile::tempdir().unwrap();
    let cache = tempfile::tempdir().unwrap();
    let opts = RasterOptions {
        min_order: 0,
        max_order: 2,
        tile_size: 32,
        resampling: Resampling::Bilinear,
        attribution: "Test DEM".into(),
        source: "synthetic-dem".into(),
    };
    let st = build_dem(&grid, DemEncoding::Terrarium, &opts, out.path(), cache.path()).unwrap();
    // Regional DEM around Japan should only touch 1-2 faces (face 1), not all 12.
    assert!(st.faces.len() <= 2, "expected regional pruning, got {} faces", st.faces.len());
    assert!(st.tiles >= 3, "expected tiles across z=0..=2");

    let idx: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(out.path().join("index.json")).unwrap()).unwrap();
    assert_eq!(idx["kind"], "dem");
    assert_eq!(idx["format"], "png");
    assert_eq!(idx["encoding"], "terrarium");
    assert_eq!(idx["tileSize"], 32);

    // Also check encode_dem with and without nodata.
    let png_solid = encode_dem(&[Some(100.0); 16], 4, DemEncoding::Terrarium).unwrap();
    let png_alpha = encode_dem(&[Some(100.0), None, Some(200.0), None], 2, DemEncoding::Mapbox).unwrap();
    assert_eq!(&png_solid[..8], b"\x89PNG\r\n\x1a\n");
    assert_eq!(&png_alpha[..8], b"\x89PNG\r\n\x1a\n");
}

#[test]
fn read_imagery_geotiff_parses_standard_geotiff_tags() {
    use cosmotiler::raster::geotiff::read_imagery_geotiff;
    use tiff::encoder::colortype::RGB8;
    use tiff::encoder::TiffEncoder;
    use tiff::tags::Tag;

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("sample.tif");
    {
        let mut f = std::fs::File::create(&path).unwrap();
        let mut enc = TiffEncoder::new(&mut f).unwrap();
        let mut img = enc.new_image::<RGB8>(4, 2).unwrap();
        img.encoder().write_tag(Tag::ModelPixelScaleTag, &[0.5f64, 0.25, 0.0][..]).unwrap();
        img.encoder().write_tag(Tag::ModelTiepointTag, &[0.0f64, 0.0, 0.0, 139.0, 36.0, 0.0][..]).unwrap();
        let pixels = vec![10u8, 20, 30, 40, 50, 60, 70, 80, 90, 100, 110, 120, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12];
        img.write_data(&pixels).unwrap();
    }
    let grid = read_imagery_geotiff(&path).unwrap();
    assert_eq!((grid.width, grid.height), (4, 2));
    assert!((grid.transform.origin_lon - 139.0).abs() < 1e-12);
    assert!((grid.transform.origin_lat - 36.0).abs() < 1e-12);
    assert!((grid.transform.pixel_lon - 0.5).abs() < 1e-12);
    assert!((grid.transform.pixel_lat - -0.25).abs() < 1e-12);
    assert_eq!(&grid.data[0..4], &[10, 20, 30, 255]);
}
