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
        ..Default::default()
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
        ..Default::default()
    };
    let st = build_dem(&grid, DemEncoding::Terrarium, &opts, out.path(), cache.path()).unwrap();
    // Regional DEM around Japan should only touch 1-2 faces (face 1), not all 12.
    assert!(st.faces.len() <= 2, "expected regional pruning, got {} faces", st.faces.len());
    assert!(st.tiles >= 3, "expected tiles across z=0..=2");

    let idx: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(out.path().join("index.json")).unwrap()).unwrap();
    assert_eq!(idx["kind"], "dem");
    assert_eq!(idx["format"], "webp");
    assert_eq!(idx["encoding"], "terrarium");
    assert_eq!(idx["tileSize"], 32);

    // Mapterhorn default: lossless WebP roundtrips Terrarium elevation bits exactly (with and without nodata).
    use cosmotiler::core::bundle::DemFormat;
    use cosmotiler::raster::encode::encode_dem_with_format;
    let webp_solid = encode_dem(&[Some(3776.25); 16], 4, DemEncoding::Terrarium).unwrap();
    assert_eq!(&webp_solid[..4], b"RIFF");
    assert_eq!(&webp_solid[8..12], b"WEBP");
    let dec_solid = image::load_from_memory(&webp_solid).unwrap().to_rgba8();
    let px = dec_solid.get_pixel(0, 0).0;
    assert_eq!(px[3], 255);
    assert!((decode_dem_pixel([px[0], px[1], px[2]], DemEncoding::Terrarium) - 3776.25).abs() < 0.01);

    let webp_alpha = encode_dem(&[Some(100.5), None, Some(-420.25), None], 2, DemEncoding::Terrarium).unwrap();
    assert_eq!(&webp_alpha[..4], b"RIFF");
    let dec_alpha = image::load_from_memory(&webp_alpha).unwrap().to_rgba8();
    assert_eq!(dec_alpha.get_pixel(1, 0).0[3], 0);
    let p0 = dec_alpha.get_pixel(0, 0).0;
    assert_eq!(p0[3], 255);
    assert!((decode_dem_pixel([p0[0], p0[1], p0[2]], DemEncoding::Terrarium) - 100.5).abs() < 0.01);

    // PNG container remains supported as an explicit option.
    let png_solid = encode_dem_with_format(&[Some(100.0); 16], 4, DemEncoding::Terrarium, DemFormat::Png).unwrap();
    assert_eq!(&png_solid[..8], b"\x89PNG\r\n\x1a\n");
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

#[test]
fn imagery_mosaic_samples_across_multiple_grids() {
    use cosmotiler::raster::grid::{ImageryMosaic, ImagerySource};

    let tf_west = GeoTransform { origin_lon: -180.0, origin_lat: 90.0, pixel_lon: 18.0, pixel_lat: -18.0 };
    let g_west = RgbaGrid::new(10, 10, tf_west, vec![10, 20, 30, 255].repeat(100));
    let tf_east = GeoTransform { origin_lon: 0.0, origin_lat: 90.0, pixel_lon: 18.0, pixel_lat: -18.0 };
    let g_east = RgbaGrid::new(10, 10, tf_east, vec![200, 150, 100, 255].repeat(100));

    let mosaic = ImageryMosaic::new(vec![g_west, g_east]).unwrap();
    let b = mosaic.bounds();
    assert!((b.west - -180.0).abs() < 1e-9 && (b.east - 180.0).abs() < 1e-9);
    assert_eq!(mosaic.sample(-90.0, 0.0, Resampling::Nearest), Some([10, 20, 30, 255]));
    assert_eq!(mosaic.sample(90.0, 0.0, Resampling::Nearest), Some([200, 150, 100, 255]));
}

#[test]
fn read_imagery_file_loads_equirectangular_png_as_global_grid() {
    use cosmotiler::raster::geotiff::read_imagery_file;

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("moon.png");
    let img = image::RgbaImage::from_pixel(8, 4, image::Rgba([180, 180, 175, 255]));
    img.save(&path).unwrap();

    let grid = read_imagery_file(&path).unwrap();
    assert_eq!((grid.width, grid.height), (8, 4));
    assert!((grid.transform.origin_lon - -180.0).abs() < 1e-9);
    assert!((grid.transform.origin_lat - 90.0).abs() < 1e-9);
    assert!((grid.transform.pixel_lon - 45.0).abs() < 1e-9);
    assert!((grid.transform.pixel_lat - -45.0).abs() < 1e-9);
    assert_eq!(&grid.data[0..4], &[180, 180, 175, 255]);
}

#[test]
fn build_imagery_with_web_mercator_writes_single_xyz_pmtiles() {
    use cosmotiler::core::projection::WebMercator;
    use cosmotiler::raster::tiler::build_imagery_with;

    let tf = GeoTransform { origin_lon: -180.0, origin_lat: 90.0, pixel_lon: 10.0, pixel_lat: -10.0 };
    let grid = RgbaGrid::new(36, 18, tf, vec![120, 130, 140, 255].repeat(36 * 18));
    let out = tempfile::tempdir().unwrap();
    let cache = tempfile::tempdir().unwrap();
    let archive_path = out.path().join("moon.pmtiles");
    let opts = RasterOptions {
        min_order: 0,
        max_order: 1,
        tile_size: 32,
        resampling: Resampling::Bilinear,
        attribution: "NASA LRO".into(),
        source: "moon".into(),
        ..Default::default()
    };
    let st = build_imagery_with(&WebMercator, true, &grid, ImageFormat::Webp, &opts, &archive_path, cache.path()).unwrap();
    // Web Mercator z=0 (1 tile) + z=1 (4 tiles) = 5 tiles in 1 archive.
    assert_eq!(st.faces.len(), 1);
    assert_eq!(st.tiles, 5);
    assert!(archive_path.exists());
    assert!(!out.path().join("index.json").exists());
}

#[test]
fn projected_equirectangular_moon_geotiff_converts_meters_to_lon_lat_and_applies_nodata() {
    use cosmotiler::raster::geotiff::read_imagery_geotiff;
    use cosmotiler::raster::grid::ImagerySource;
    use tiff::encoder::TiffEncoder;
    use tiff::encoder::colortype::RGB8;
    use tiff::tags::Tag;

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("moon_equirect.tif");
    let r_moon = 1_737_400.0f64;
    let deg_to_m = r_moon * std::f64::consts::PI / 180.0;
    // Tile covering 180..270 E (== -180..-90 deg), 0..70 N in Moon Equirectangular metres.
    let origin_x = 180.0 * deg_to_m;
    let origin_y = 70.0 * deg_to_m;
    let scale_x = 45.0 * deg_to_m; // 2 px wide -> 90 deg
    let scale_y = 35.0 * deg_to_m; // 2 px tall -> 70 deg
    {
        let f = std::fs::File::create(&path).unwrap();
        let mut enc = TiffEncoder::new(f).unwrap();
        let mut img = enc.new_image::<RGB8>(2, 2).unwrap();
        img.encoder().write_tag(Tag::ModelPixelScaleTag, &[scale_x, scale_y, 0.0][..]).unwrap();
        img.encoder().write_tag(Tag::ModelTiepointTag, &[0.0f64, 0.0, 0.0, origin_x, origin_y, 0.0][..]).unwrap();
        // GeoKeyDirectory: header(1,1,0,4), GTModelType=1(Projected), ProjCoordTrans=17(Equirectangular),
        // GeogSemiMajorAxis(2057) -> GeoDoubleParams[0], ProjStdParallel1(3078) -> GeoDoubleParams[1]
        let geo_keys: [u16; 20] = [
            1, 1, 0, 4,
            1024, 0, 1, 1,
            3075, 0, 1, 17,
            2057, 34736, 1, 0,
            3078, 34736, 1, 1,
        ];
        img.encoder().write_tag(Tag::GeoKeyDirectoryTag, &geo_keys[..]).unwrap();
        img.encoder().write_tag(Tag::GeoDoubleParamsTag, &[r_moon, 0.0f64][..]).unwrap();
        img.encoder().write_tag(Tag::GdalNodata, "0").unwrap();
        // Top-left pixel is (0,0,0) = nodata; remaining pixels are valid gray.
        let pixels = vec![
            0u8, 0, 0,   120, 125, 130,
            80, 85, 90,  200, 205, 210,
        ];
        img.write_data(&pixels).unwrap();
    }

    let grid = read_imagery_geotiff(&path).unwrap();
    let b = grid.bounds();
    assert!((b.west - -180.0).abs() < 1e-6, "west={}", b.west);
    assert!((b.east - -90.0).abs() < 1e-6, "east={}", b.east);
    assert!((b.south - 0.0).abs() < 1e-6, "south={}", b.south);
    assert!((b.north - 70.0).abs() < 1e-6, "north={}", b.north);
    // Top-left (-157.5, 52.5) is nodata -> alpha=0.
    assert_eq!(grid.sample(-157.5, 52.5, Resampling::Nearest), Some([0, 0, 0, 0]));
    // Top-right (-112.5, 52.5) is valid.
    assert_eq!(grid.sample(-112.5, 52.5, Resampling::Nearest), Some([120, 125, 130, 255]));
}

#[test]
fn read_imagery_geotiff_reads_float32_rgb_with_nodata() {
    use cosmotiler::raster::geotiff::read_imagery_geotiff;
    use cosmotiler::raster::grid::ImagerySource;
    use tiff::encoder::TiffEncoder;
    use tiff::encoder::colortype::RGB32Float;
    use tiff::tags::Tag;

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("mars_f32.tif");
    {
        let f = std::fs::File::create(&path).unwrap();
        let mut enc = TiffEncoder::new(f).unwrap();
        let mut img = enc.new_image::<RGB32Float>(2, 1).unwrap();
        img.encoder().write_tag(Tag::ModelPixelScaleTag, &[180.0f64, 180.0, 0.0][..]).unwrap();
        img.encoder().write_tag(Tag::ModelTiepointTag, &[0.0f64, 0.0, 0.0, -180.0, 90.0, 0.0][..]).unwrap();
        img.encoder().write_tag(Tag::GdalNodata, "-1e+32").unwrap();
        // Left pixel: nodata; Right pixel: Mars ochre (0.8, 0.4, 0.2)
        let pixels: Vec<f32> = vec![-1e32, -1e32, -1e32, 0.8, 0.4, 0.2];
        img.write_data(&pixels).unwrap();
    }

    let grid = read_imagery_geotiff(&path).unwrap();
    assert_eq!((grid.width, grid.height), (2, 1));
    assert_eq!(grid.sample(-90.0, 0.0, Resampling::Nearest), Some([0, 0, 0, 0]));
    assert_eq!(grid.sample(90.0, 0.0, Resampling::Nearest), Some([204, 102, 51, 255]));
}

/// Read `(center_lon, center_lat, center_zoom)` from a PMTiles v3 file header (bytes 118..127).
fn read_pmtiles_center(path: &std::path::Path) -> (f64, f64, u8) {
    let bytes = std::fs::read(path).unwrap();
    assert!(bytes.len() >= 127 && &bytes[0..7] == b"PMTiles");
    let cz = bytes[118];
    let clon = i32::from_le_bytes(bytes[119..123].try_into().unwrap()) as f64 / 1e7;
    let clat = i32::from_le_bytes(bytes[123..127].try_into().unwrap()) as f64 / 1e7;
    (clon, clat, cz)
}

#[test]
fn imagery_pmtiles_header_center_default_and_explicit_override() {
    use cosmotiler::core::projection::WebMercator;
    use cosmotiler::raster::tiler::build_imagery_with;

    // Tokyo + Ogasawara-like bounds whose midpoint lies in open ocean (~146.45E, 28N).
    let tf = GeoTransform { origin_lon: 138.9, origin_lat: 35.9, pixel_lon: 1.51, pixel_lat: -1.58 };
    let grid = RgbaGrid::new(10, 10, tf, vec![50, 100, 150, 255].repeat(100));
    let out = tempfile::tempdir().unwrap();
    let cache = tempfile::tempdir().unwrap();

    // Default center = midpoint of bounds.
    let default_path = out.path().join("default.pmtiles");
    let opts_default = RasterOptions {
        min_order: 0,
        max_order: 2,
        tile_size: 32,
        resampling: Resampling::Nearest,
        ..Default::default()
    };
    build_imagery_with(&WebMercator, true, &grid, ImageFormat::Png, &opts_default, &default_path, cache.path()).unwrap();
    let (dlon, dlat, _dz) = read_pmtiles_center(&default_path);
    assert!((dlon - 146.45).abs() < 1e-4, "expected default midpoint ~146.45, got {dlon}");
    assert!((dlat - 28.0).abs() < 1e-4, "expected default midpoint ~28.0, got {dlat}");

    // Explicit center override (lon, lat, zoom).
    let custom_path = out.path().join("custom.pmtiles");
    let opts_custom = RasterOptions {
        min_order: 0,
        max_order: 12,
        tile_size: 16,
        resampling: Resampling::Nearest,
        center: Some((139.69, 35.69, Some(11))),
        ..Default::default()
    };
    // Build only z0..2 with center zoom clamped or z0..11? Keep test fast with z0..2 and center zoom 2,
    // plus test unclamped zoom <= max_order.
    let opts_fast = RasterOptions {
        min_order: 0,
        max_order: 2,
        tile_size: 16,
        resampling: Resampling::Nearest,
        center: Some((139.69, 35.69, Some(2))),
        ..Default::default()
    };
    let _ = opts_custom;
    build_imagery_with(&WebMercator, true, &grid, ImageFormat::Png, &opts_fast, &custom_path, cache.path()).unwrap();
    let (clon, clat, cz) = read_pmtiles_center(&custom_path);
    assert!((clon - 139.69).abs() < 1e-5, "clon={clon}");
    assert!((clat - 35.69).abs() < 1e-5, "clat={clat}");
    assert_eq!(cz, 2);
}

#[test]
fn imagery_lossy_webp_and_jpeg_quality_options() {
    use cosmotiler::raster::encode::{ImageryEncodeOptions, encode_imagery_with};

    // Noisy gradient 64x64 tile where lossy compression is meaningfully smaller than lossless.
    let size = 64u32;
    let mut rgba = vec![0u8; (size * size * 4) as usize];
    for r in 0..size {
        for c in 0..size {
            let idx = ((r * size + c) * 4) as usize;
            let hash = (r.wrapping_mul(73856093) ^ c.wrapping_mul(19349663)) & 0x1f;
            rgba[idx] = ((c * 4 + hash) & 0xff) as u8;
            rgba[idx + 1] = ((r * 4 + (hash >> 1)) & 0xff) as u8;
            rgba[idx + 2] = (((r + c) * 2 + hash) & 0xff) as u8;
            rgba[idx + 3] = 255;
        }
    }

    let lossy = encode_imagery_with(&rgba, size, ImageFormat::Webp, ImageryEncodeOptions { quality: 82, lossless: false, webp_method: 4 }).unwrap();
    let lossless = encode_imagery_with(&rgba, size, ImageFormat::Webp, ImageryEncodeOptions { quality: 82, lossless: true, webp_method: 4 }).unwrap();
    assert_eq!(&lossy[..4], b"RIFF");
    assert_eq!(&lossy[8..12], b"WEBP");
    assert!(lossy.len() < lossless.len(), "expected lossy ({}) < lossless ({})", lossy.len(), lossless.len());
    let dec = image::load_from_memory(&lossy).unwrap().to_rgba8();
    assert_eq!(dec.dimensions(), (size, size));

    // Lossy WebP across methods 0, 2, 4, 6 produces valid WebP images.
    for m in [0u8, 2, 4, 6] {
        let encoded = encode_imagery_with(&rgba, size, ImageFormat::Webp, ImageryEncodeOptions { quality: 82, lossless: false, webp_method: m }).unwrap();
        assert_eq!(&encoded[..4], b"RIFF");
        assert_eq!(&encoded[8..12], b"WEBP");
        let d = image::load_from_memory(&encoded).unwrap().to_rgba8();
        assert_eq!(d.dimensions(), (size, size));
    }

    // Transparent tile in lossy WebP preserves alpha=0 corner.
    let mut rgba_alpha = rgba.clone();
    rgba_alpha[3] = 0;
    let lossy_a = encode_imagery_with(&rgba_alpha, size, ImageFormat::Webp, ImageryEncodeOptions { quality: 82, lossless: false, webp_method: 2 }).unwrap();
    let dec_a = image::load_from_memory(&lossy_a).unwrap().to_rgba8();
    assert_eq!(dec_a.get_pixel(0, 0).0[3], 0);

    // JPEG quality affects encoded size.
    let jpg_hi = encode_imagery_with(&rgba, size, ImageFormat::Jpeg, ImageryEncodeOptions { quality: 95, lossless: false, webp_method: 4 }).unwrap();
    let jpg_lo = encode_imagery_with(&rgba, size, ImageFormat::Jpeg, ImageryEncodeOptions { quality: 30, lossless: false, webp_method: 4 }).unwrap();
    assert!(jpg_lo.len() < jpg_hi.len(), "expected jpg q30 ({}) < q95 ({})", jpg_lo.len(), jpg_hi.len());
}

#[test]
fn epsg3857_geotiff_with_alpha_builds_aligned_mercator_pmtiles_and_skips_transparent() {
    use cosmotiler::core::projection::WebMercator;
    use cosmotiler::raster::geotiff::read_imagery_geotiff;
    use cosmotiler::raster::grid::{GridCrs, lon_lat_to_mercator_m};
    use cosmotiler::raster::tiler::build_imagery_with;
    use tiff::encoder::TiffEncoder;
    use tiff::encoder::colortype::RGBA8;
    use tiff::tags::Tag;

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("tokyo_3857.tif");

    // 4x4 RGBA8 GeoTIFF in EPSG:3857 covering lon ~139..140, lat ~35..36.
    let (x0, y1) = lon_lat_to_mercator_m(139.0, 36.0);
    let (x1, y0) = lon_lat_to_mercator_m(140.0, 35.0);
    let scale_x = (x1 - x0) / 4.0;
    let scale_y = (y1 - y0) / 4.0;
    {
        let f = std::fs::File::create(&path).unwrap();
        let mut enc = TiffEncoder::new(f).unwrap();
        let mut img = enc.new_image::<RGBA8>(4, 4).unwrap();
        img.encoder().write_tag(Tag::ModelPixelScaleTag, &[scale_x, scale_y, 0.0][..]).unwrap();
        img.encoder().write_tag(Tag::ModelTiepointTag, &[0.0f64, 0.0, 0.0, x0, y1, 0.0][..]).unwrap();
        // GTModelTypeGeoKey(1024)=1 (Projected), ProjectedCSTypeGeoKey(3072)=3857
        let geo_keys: [u16; 12] = [
            1, 1, 0, 2,
            1024, 0, 1, 1,
            3072, 0, 1, 3857,
        ];
        img.encoder().write_tag(Tag::GeoKeyDirectoryTag, &geo_keys[..]).unwrap();
        // Left half opaque green, right half fully transparent (alpha = 0).
        let mut pixels = Vec::with_capacity(4 * 4 * 4);
        for _r in 0..4 {
            for c in 0..4 {
                if c < 2 {
                    pixels.extend_from_slice(&[30, 180, 60, 255]);
                } else {
                    pixels.extend_from_slice(&[0, 0, 0, 0]);
                }
            }
        }
        img.write_data(&pixels).unwrap();
    }

    let grid = read_imagery_geotiff(&path).unwrap();
    assert_eq!(grid.crs, GridCrs::WebMercator3857);
    let b = grid.bounds();
    assert!((b.west - 139.0).abs() < 1e-5, "west={}", b.west);
    assert!((b.east - 140.0).abs() < 1e-5, "east={}", b.east);
    assert!((b.south - 35.0).abs() < 1e-5, "south={}", b.south);
    assert!((b.north - 36.0).abs() < 1e-5, "north={}", b.north);

    // Direct Mercator sample matches geographic sample.
    assert_eq!(grid.sample(139.25, 35.5, Resampling::Nearest), Some([30, 180, 60, 255]));
    assert_eq!(grid.sample(139.75, 35.5, Resampling::Nearest), Some([0, 0, 0, 0]));

    let out = tempfile::tempdir().unwrap();
    let cache = tempfile::tempdir().unwrap();
    let archive = out.path().join("tokyo.pmtiles");
    let opts = RasterOptions {
        min_order: 0,
        max_order: 6,
        tile_size: 32,
        resampling: Resampling::Bilinear,
        ..Default::default()
    };
    let st = build_imagery_with(&WebMercator, true, &grid, ImageFormat::Webp, &opts, &archive, cache.path()).unwrap();
    assert!(archive.exists());
    assert!(st.tiles >= 7, "expected tiles across z0..=6, got {}", st.tiles);
}

#[test]
fn tiled_geotiff_streaming_matches_in_memory_exact_output() {
    use cosmotiler::core::body::Wgs84;
    use cosmotiler::core::projection::WebMercator;
    use cosmotiler::raster::geotiff::{TiledGeoTiff, read_imagery_geotiff};
    use cosmotiler::raster::tiler::build_imagery_with;
    use tiff::encoder::TiffEncoder;
    use tiff::encoder::colortype::RGB8;
    use tiff::tags::Tag;

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("striped_global.tif");
    let (w, h) = (64u32, 32u32);
    {
        let f = std::fs::File::create(&path).unwrap();
        let mut enc = TiffEncoder::new(f).unwrap();
        let mut img = enc.new_image::<RGB8>(w, h).unwrap();
        img.encoder().write_tag(Tag::ModelPixelScaleTag, &[360.0 / w as f64, 180.0 / h as f64, 0.0][..]).unwrap();
        img.encoder().write_tag(Tag::ModelTiepointTag, &[0.0f64, 0.0, 0.0, -180.0, 90.0, 0.0][..]).unwrap();
        let mut pixels = Vec::with_capacity((w * h * 3) as usize);
        for r in 0..h {
            for c in 0..w {
                pixels.push(((c * 4) & 0xff) as u8);
                pixels.push(((r * 8) & 0xff) as u8);
                pixels.push((((r + c) * 3) & 0xff) as u8);
            }
        }
        img.write_data(&pixels).unwrap();
    }

    let in_mem = read_imagery_geotiff(&path).unwrap();
    // Tiny cache budget forces LRU evictions while tiling across z0..=5 (multi-level quadtree recursion).
    let tiled = TiledGeoTiff::open_on(&path, &Wgs84, 1 << 10).unwrap();

    let out_a = tempfile::tempdir().unwrap();
    let out_b = tempfile::tempdir().unwrap();
    let cache_a = tempfile::tempdir().unwrap();
    let cache_b = tempfile::tempdir().unwrap();
    let p_mem = out_a.path().join("same.pmtiles");
    let p_tiled = out_b.path().join("same.pmtiles");
    let opts = RasterOptions {
        min_order: 0,
        max_order: 5,
        tile_size: 16,
        resampling: Resampling::Bilinear,
        lossless: true,
        ..Default::default()
    };

    let st_mem = build_imagery_with(&WebMercator, true, &in_mem, ImageFormat::Png, &opts, &p_mem, cache_a.path()).unwrap();
    let st_tiled = build_imagery_with(&WebMercator, true, &tiled, ImageFormat::Png, &opts, &p_tiled, cache_b.path()).unwrap();
    // z0..=5 global = 1 + 4 + 16 + 64 + 256 + 1024 = 1365 tiles.
    assert_eq!(st_mem.tiles, 1365);
    assert_eq!(st_tiled.tiles, 1365);
    assert_eq!(st_mem.bytes, st_tiled.bytes);
    assert_eq!(std::fs::read(&p_mem).unwrap(), std::fs::read(&p_tiled).unwrap());

    // Issue #11: even with no leaf directories, header leaf_directories_offset must be non-zero
    // and pass go-pmtiles `pmtiles verify` when installed.
    let hdr = std::fs::read(&p_mem).unwrap();
    let leaf_off = u64::from_le_bytes(hdr[40..48].try_into().unwrap());
    let leaf_len = u64::from_le_bytes(hdr[48..56].try_into().unwrap());
    assert_eq!(leaf_len, 0);
    assert!(leaf_off >= 127, "leaf_directories_offset must not be 0 (got {leaf_off})");
    if let Ok(status) = std::process::Command::new("pmtiles").args(["verify", p_mem.to_str().unwrap()]).status() {
        assert!(status.success(), "go-pmtiles verify failed with {status}");
    }
}

#[test]
fn tiled_geotiff_propagates_corrupt_chunk_error_instead_of_transparent_hole() {
    use cosmotiler::core::body::Wgs84;
    use cosmotiler::core::projection::WebMercator;
    use cosmotiler::raster::geotiff::TiledGeoTiff;
    use cosmotiler::raster::tiler::build_imagery_with;
    use tiff::encoder::TiffEncoder;
    use tiff::encoder::colortype::RGB8;
    use tiff::tags::Tag;

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("truncated.tif");
    {
        let f = std::fs::File::create(&path).unwrap();
        let mut enc = TiffEncoder::new(f).unwrap();
        let mut img = enc.new_image::<RGB8>(64, 32).unwrap();
        img.encoder().write_tag(Tag::ModelPixelScaleTag, &[360.0 / 64.0, 180.0 / 32.0, 0.0][..]).unwrap();
        img.encoder().write_tag(Tag::ModelTiepointTag, &[0.0f64, 0.0, 0.0, -180.0, 90.0, 0.0][..]).unwrap();
        img.write_data(&vec![100u8; 64 * 32 * 3]).unwrap();
    }
    // Truncate pixel payload (leaving IFD intact or cutting mid-strip) so chunk decode fails.
    let mut bytes = std::fs::read(&path).unwrap();
    // Corrupt the last quarter of the pixel data by truncating the file if IFD is at start,
    // or if IFD is at end, overwrite strip byte counts with a huge value. Simply truncate by 10 bytes
    // after opening: open_on succeeds, then chunk read fails.
    let tiled = TiledGeoTiff::open_on(&path, &Wgs84, 1 << 20).unwrap();
    bytes.truncate(16);
    std::fs::write(&path, &bytes).unwrap();
    // Clear any cached decoder by reopening? Wait: open_on put 1 decoder in the pool, and truncating
    // the file on disk makes subsequent read_chunk fail with UnexpectedEof!
    let out = tempfile::tempdir().unwrap();
    let cache = tempfile::tempdir().unwrap();
    let opts = RasterOptions { min_order: 0, max_order: 1, tile_size: 16, resampling: Resampling::Nearest, ..Default::default() };
    let res = build_imagery_with(&WebMercator, true, &tiled, ImageFormat::Png, &opts, &out.path().join("corrupt.pmtiles"), cache.path());
    assert!(res.is_err(), "expected error on truncated GeoTIFF chunk read, got Ok");
}

#[test]
fn tiled_geotiff_f32_uses_consistent_file_scale_across_dark_and_bright_chunks() {
    use cosmotiler::core::body::Wgs84;
    use cosmotiler::raster::geotiff::TiledGeoTiff;
    use tiff::encoder::TiffEncoder;
    use tiff::encoder::colortype::RGB32Float;
    use tiff::tags::Tag;

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("f32_255.tif");
    let (w, h) = (8u32, 8u32);
    {
        let f = std::fs::File::create(&path).unwrap();
        let mut enc = TiffEncoder::new(f).unwrap();
        let mut img = enc.new_image::<RGB32Float>(w, h).unwrap();
        img.encoder().write_tag(Tag::ModelPixelScaleTag, &[360.0 / w as f64, 180.0 / h as f64, 0.0][..]).unwrap();
        img.encoder().write_tag(Tag::ModelTiepointTag, &[0.0f64, 0.0, 0.0, -180.0, 90.0, 0.0][..]).unwrap();
        // Top rows dark (1.0 in 0..255 space), bottom rows bright (200.0 in 0..255 space).
        let mut pixels = Vec::with_capacity((w * h * 3) as usize);
        for r in 0..h {
            let v = if r < 4 { 1.0f32 } else { 200.0f32 };
            for _c in 0..w {
                pixels.extend_from_slice(&[v, v, v]);
            }
        }
        img.write_data(&pixels).unwrap();
    }
    let tiled = TiledGeoTiff::open_on(&path, &Wgs84, 1 << 20).unwrap();
    // Top pixel must be scaled by 1.0 (value ~1), NOT 255.0 (value 255)!
    let dark = tiled.sample(-90.0, 60.0, Resampling::Nearest).unwrap();
    assert_eq!(dark, [1, 1, 1, 255], "dark chunk was mis-scaled: {dark:?}");
    let bright = tiled.sample(-90.0, -60.0, Resampling::Nearest).unwrap();
    assert_eq!(bright, [200, 200, 200, 255]);
}

#[test]
fn cog_local_overview_ifd_selected_for_low_zoom() {
    use cosmotiler::core::body::Wgs84;
    use cosmotiler::raster::geotiff::{OverviewTarget, TiledGeoTiff};
    use tiff::encoder::TiffEncoder;
    use tiff::encoder::colortype::RGB8;
    use tiff::tags::Tag;

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("multi_ifd_cog.tif");
    {
        let f = std::fs::File::create(&path).unwrap();
        let mut enc = TiffEncoder::new(f).unwrap();
        // IFD 0: 64x32 (5.625 deg/px)
        {
            let mut img = enc.new_image::<RGB8>(64, 32).unwrap();
            img.encoder().write_tag(Tag::ModelPixelScaleTag, &[360.0 / 64.0, 180.0 / 32.0, 0.0][..]).unwrap();
            img.encoder().write_tag(Tag::ModelTiepointTag, &[0.0f64, 0.0, 0.0, -180.0, 90.0, 0.0][..]).unwrap();
            img.write_data(&vec![10u8; 64 * 32 * 3]).unwrap();
        }
        // IFD 1: 32x16 overview (11.25 deg/px)
        {
            let mut img = enc.new_image::<RGB8>(32, 16).unwrap();
            img.encoder().write_tag(Tag::NewSubfileType, 1u32).unwrap();
            img.write_data(&vec![20u8; 32 * 16 * 3]).unwrap();
        }
        // IFD 2: 16x8 overview (22.5 deg/px)
        {
            let mut img = enc.new_image::<RGB8>(16, 8).unwrap();
            img.encoder().write_tag(Tag::NewSubfileType, 1u32).unwrap();
            img.write_data(&vec![30u8; 16 * 8 * 3]).unwrap();
        }
    }

    // Requesting coarse zoom (e.g. target 25 deg/px) should pick IFD 2 (16x8).
    let coarse = TiledGeoTiff::open_for_zoom_on(&path, &Wgs84, 1 << 20, Some(OverviewTarget { deg_per_px: 25.0, m_per_px: 1e7 })).unwrap();
    assert_eq!(coarse.ifd_index(), 2);
    assert_eq!((coarse.width, coarse.height), (16, 8));
    assert_eq!(coarse.sample(0.0, 0.0, Resampling::Nearest), Some([30, 30, 30, 255]));

    // Requesting medium zoom (target 12 deg/px) should pick IFD 1 (32x16).
    let med = TiledGeoTiff::open_for_zoom_on(&path, &Wgs84, 1 << 20, Some(OverviewTarget { deg_per_px: 12.0, m_per_px: 1e6 })).unwrap();
    assert_eq!(med.ifd_index(), 1);
    assert_eq!((med.width, med.height), (32, 16));
    assert_eq!(med.sample(0.0, 0.0, Resampling::Nearest), Some([20, 20, 20, 255]));

    // Requesting fine zoom (target 1 deg/px) should stay on IFD 0 (64x32).
    let fine = TiledGeoTiff::open_for_zoom_on(&path, &Wgs84, 1 << 20, Some(OverviewTarget { deg_per_px: 1.0, m_per_px: 1e5 })).unwrap();
    assert_eq!(fine.ifd_index(), 0);
    assert_eq!((fine.width, fine.height), (64, 32));
    assert_eq!(fine.sample(0.0, 0.0, Resampling::Nearest), Some([10, 10, 10, 255]));
}
