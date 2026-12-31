//! Every reader of files from outside, given any bytes at all: it may refuse them or make what it
//! can of them, but not panic, hang or take memory without bound. The fuzz targets (`fuzz/`) and
//! `tests/broken_inputs.rs` call the same functions, so what one finds the other can keep.

// Each user of this module takes a part of it.
#![allow(dead_code)]

use std::path::{Path, PathBuf};

use cosmotiler::core::body::default_body;
use cosmotiler::core::projection::{Healpix, TileProjection, WebMercator};
use cosmotiler::geojson_passthrough;
use cosmotiler::raster::geotiff::{self, OverviewTarget, TiledGeoTiff};
use cosmotiler::raster::grid::{DemSource, ImagerySource, Resampling};
use cosmotiler::schema;
use cosmotiler::spill::Spill;
use cosmotiler::tiler::MltProfile;
use cosmotiler::vector::sources::{geojson, gpkg, lake_centerlines, natural_earth, osm, overture, qrank, water_polygons};

/// What a file's bytes are given to.
pub type Reader = fn(&[u8]);

pub const READERS: [(&str, Reader); 5] = [("geotiff", geotiff), ("geojson", geojson), ("osm_pbf", osm_pbf), ("parquet", parquet), ("tables", tables)];

fn file(dir: &Path, name: &str, bytes: &[u8]) -> PathBuf {
    let path = dir.join(name);
    std::fs::write(&path, bytes).unwrap();
    path
}

/// The pieces of a spill, read as a build reads them.
fn read_back(spill: Spill) {
    for bucket in spill.finish().unwrap().iter() {
        bucket.read().unwrap();
    }
}

/// Imagery and elevation, whole and by tiles, drawn in both projections.
pub fn geotiff(bytes: &[u8]) {
    let dir = tempfile::tempdir().unwrap();
    let path = file(dir.path(), "a.tif", bytes);
    let _ = geotiff::geotiff_ellipsoid(&path);
    let _ = geotiff::geotiff_dimensions(&path);
    let places = [(0.0, 0.0), (139.7, 35.6), (-180.0, 90.0), (180.0, -90.0), (1.5, -0.5)];
    let tiles = [(0, 0, 0, 0), (0, 3, 1, 0), (4, 1, 1, 1), (0, 8, 200, 150)];
    let projections: [&dyn TileProjection; 2] = [&WebMercator, &Healpix];
    let imagery = |s: &dyn ImagerySource| {
        for mode in [Resampling::Nearest, Resampling::Bilinear] {
            for (lon, lat) in places {
                let _ = s.sample(lon, lat, mode);
                let _ = s.sample_mercator(lon / 360.0 + 0.5, lat / 180.0 + 0.5, mode);
            }
            for (_, z, x, y) in tiles {
                let _ = s.render_tile_mercator(z, x, y, 16, mode);
            }
        }
        let _ = s.bounds();
    };
    if let Ok(grid) = geotiff::read_imagery_file(&path) {
        imagery(&grid);
    }
    for zoom in [None, Some(0), Some(12)] {
        if let Ok(s) = TiledGeoTiff::open_for_zoom_on(&path, default_body(), 1 << 20, zoom.map(|z| OverviewTarget::for_zoom(z, 256))) {
            imagery(&s);
        }
    }
    if let Ok(dem) = geotiff::read_dem_geotiff(&path) {
        for mode in [Resampling::Nearest, Resampling::Bilinear] {
            for (lon, lat) in places {
                let _ = dem.sample(lon, lat, mode);
            }
        }
        for proj in projections {
            let _ = cosmotiler::raster::tiler::tiles_for_bounds_in(proj, 3, dem.bounds());
        }
    }
}

/// Features into the schemas' layers and into layers of their own, in both projections.
pub fn geojson(bytes: &[u8]) {
    let dir = tempfile::tempdir().unwrap();
    let options = geojson::Options::default();
    let projections: [&dyn TileProjection; 2] = [&WebMercator, &Healpix];
    for name in ["a.geojson", "a.geojsonl"] {
        let path = file(dir.path(), name, bytes);
        for proj in projections {
            let mut spill = Spill::create(&dir.path().join("cache")).unwrap();
            if geojson::read_with(proj, &path, 0, 3, &options, &mut spill).is_ok() {
                read_back(spill);
            }
        }
    }
    let path = dir.path().join("a.geojsonl");
    for (i, proj) in projections.into_iter().enumerate() {
        let options = geojson_passthrough::Options {
            orders: 0..=3,
            order_step: 1,
            default_layer: "features",
            attribution: String::new(),
            profile: MltProfile::default(),
            equaltiles: cosmotiler::core::equaltiles::latest(),
        };
        let cache = dir.path().join("cache");
        let _ = geojson_passthrough::run(&path, &dir.path().join(format!("out{i}")), &cache, proj, Spill::create(&cache).unwrap(), options);
    }
}

/// An OpenStreetMap extract into the default schema.
pub fn osm_pbf(bytes: &[u8]) {
    let dir = tempfile::tempdir().unwrap();
    let path = file(dir.path(), "a.osm.pbf", bytes);
    let _ = osm::header_bounds(&path);
    let _ = osm::find_first_relation_offset(&path);
    let cache = dir.path().join("cache");
    let read = || {
        let mut spill = Spill::create(&cache).unwrap();
        if osm::read_with(&WebMercator, &path, &cache, 0, 3, &mut spill).is_ok() {
            read_back(spill);
        }
    };
    quiet();
    if let Err(panic) = std::panic::catch_unwind(read) {
        let said = panic.downcast_ref::<String>().map(String::as_str).or_else(|| panic.downcast_ref::<&str>().copied());
        if !(cfg!(debug_assertions) && said.is_some_and(|s| s.contains("with overflow"))) {
            std::panic::resume_unwind(panic);
        }
    }
}

/// Say nothing of the panics of two crates: under a fuzzer the first word of one ends the run. The
/// readers make errors of those of `parquet`; `osmpbf` adds up differences with a plain `+`, which
/// is checked in debug builds only.
fn quiet() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        let before = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            if !info.location().is_some_and(|l| ["parquet-", "osmpbf-"].iter().any(|c| l.file().contains(c))) {
                before(info);
            }
        }));
    });
}

/// Water polygons, lines within lakes, and Overture Maps.
pub fn parquet(bytes: &[u8]) {
    quiet();
    let dir = tempfile::tempdir().unwrap();
    let path = file(dir.path(), "a.parquet", bytes);
    let _ = water_polygons::read(&path, None);
    let _ = water_polygons::read(&path, Some(cosmotiler::geom::Rect { x0: 7.0, y0: 43.0, x1: 8.0, y1: 44.0 }));
    let _ = lake_centerlines::read(&path, None);
    let cache = dir.path().join("cache");
    let mut spill = Spill::create(&cache).unwrap();
    if overture::read(schema::default_schema(), &WebMercator, &path, 0, 3, vec![], None, &mut spill).is_ok() {
        read_back(spill);
    }
}

/// The tables of GeoPackages and shapefiles, their geometry, zip archives and QRank.
pub fn tables(bytes: &[u8]) {
    if let Ok(db) = gpkg::Db::new(bytes) {
        for (table, _) in db.feature_tables().unwrap_or_default() {
            let _ = gpkg::records(&db, &table);
        }
    }
    let _ = gpkg::geometry(bytes);
    let _ = gpkg::wkb(bytes);
    let _ = natural_earth::unzip(bytes);
    let _ = natural_earth::read_zip(bytes);
    let _ = natural_earth::read_dbf(bytes);
    let _ = natural_earth::read_shp(bytes);
    let dir = tempfile::tempdir().unwrap();
    let _ = qrank::QRank::read(&file(dir.path(), "a.csv.gz", bytes), 0);
    if let Ok(text) = std::str::from_utf8(bytes) {
        let _ = qrank::QRank::from_csv(text, 0);
    }
}

fn varint(b: &mut &[u8]) -> Option<u64> {
    let mut v = 0;
    for shift in (0..64).step_by(7) {
        let (&c, rest) = b.split_first()?;
        *b = rest;
        v |= u64::from(c & 127) << shift;
        if c < 128 {
            return Some(v);
        }
    }
    None
}

fn put_varint(out: &mut Vec<u8>, mut v: u64) {
    while v >= 128 {
        out.push(v as u8 | 128);
        v >>= 7;
    }
    out.push(v as u8);
}

/// The bytes of field `n` of a message of numbers and bytes, and its numbers.
fn fields(mut b: &[u8]) -> Option<Vec<(u64, u64, &[u8])>> {
    let mut out = vec![];
    while !b.is_empty() {
        let tag = varint(&mut b)?;
        let v = varint(&mut b)?;
        let bytes = if tag & 7 == 2 {
            let (bytes, rest) = b.split_at_checked(v as usize)?;
            b = rest;
            bytes
        } else {
            &[]
        };
        out.push((tag >> 3, v, bytes));
    }
    Some(out)
}

/// The same extract with its blocks not compressed, so that a byte changed in the file is one
/// changed in a block.
pub fn uncompressed(mut pbf: &[u8]) -> Option<Vec<u8>> {
    let mut out = vec![];
    while !pbf.is_empty() {
        let (len, rest) = pbf.split_first_chunk::<4>()?;
        let (header, rest) = rest.split_at_checked(u32::from_be_bytes(*len) as usize)?;
        let header = fields(header)?;
        let (blob, rest) = rest.split_at_checked(header.iter().find(|f| f.0 == 3)?.1 as usize)?;
        pbf = rest;
        let mut raw = vec![];
        for (n, _, bytes) in fields(blob)? {
            match n {
                1 => raw = bytes.to_vec(),
                3 => drop(std::io::Read::read_to_end(&mut flate2::read::ZlibDecoder::new(bytes), &mut raw).ok()?),
                _ => {}
            }
        }
        let mut blob = vec![10];
        put_varint(&mut blob, raw.len() as u64);
        blob.extend(raw);
        let kind = header.iter().find(|f| f.0 == 1)?.2;
        let mut head = vec![10];
        put_varint(&mut head, kind.len() as u64);
        head.extend(kind);
        head.push(24);
        put_varint(&mut head, blob.len() as u64);
        out.extend((head.len() as u32).to_be_bytes());
        out.extend(head);
        out.extend(blob);
    }
    Some(out)
}

/// Sound files for a reader, small ones, to be broken.
pub fn sound(reader: &str) -> Vec<Vec<u8>> {
    let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join(if env!("CARGO_PKG_NAME") == "cosmotiler" { "tests/fixtures" } else { "../tests/fixtures" });
    let all = |dir: &str, end: &str, most: u64| -> Vec<Vec<u8>> {
        let mut found: Vec<PathBuf> = std::fs::read_dir(fixtures.join(dir))
            .unwrap()
            .map(|e| e.unwrap().path())
            .filter(|p| p.to_str().unwrap().ends_with(end) && p.metadata().unwrap().len() <= most)
            .collect();
        found.sort();
        found.iter().map(|p| std::fs::read(p).unwrap()).collect()
    };
    match reader {
        "geotiff" => all("geotiff", ".tif", 100_000),
        "osm_pbf" => all(".", ".osm.pbf", 100_000).iter().map(|b| uncompressed(b).unwrap()).collect(),
        "parquet" => all(".", ".parquet", 200_000),
        "tables" => {
            let mut out = all("gpkg", "", 200_000);
            // A point, a line and a polygon with a hole, as WKB.
            let wkb = |kind: u32, counts: &[u32], n: usize| {
                let mut b = vec![1];
                b.extend(kind.to_le_bytes());
                counts.iter().for_each(|c| b.extend(c.to_le_bytes()));
                (0..n * 2).for_each(|i| b.extend((i as f64 * 1.5).to_le_bytes()));
                b
            };
            out.extend([wkb(1, &[], 1), wkb(2, &[3], 3), wkb(3, &[1, 4], 4)]);
            out.push(b"Entity,QRank\nQ1490,1000\nQ17,900\n".to_vec());
            out
        }
        "geojson" => [
            r#"{"type":"Feature","properties":{"layer":"roads","name":"a","rank":1.5,"ok":true,"min_order":1,"max_order":3},"geometry":{"type":"LineString","coordinates":[[179.0,10.0],[-179.0,12.0],[139.7,35.6]]}}"#,
            r#"{"type":"FeatureCollection","features":[{"type":"Feature","properties":null,"geometry":{"type":"Polygon","coordinates":[[[0,0],[20,0],[20,20],[0,20],[0,0]],[[5,5],[5,9],[9,9],[9,5],[5,5]]]}}]}"#,
            "{\"type\":\"Feature\",\"properties\":{\"n\":-3},\"geometry\":{\"type\":\"MultiPoint\",\"coordinates\":[[1,2],[-180,90]]}}\n\u{1e}{\"type\":\"Feature\",\"properties\":{},\"geometry\":{\"type\":\"GeometryCollection\",\"geometries\":[{\"type\":\"Point\",\"coordinates\":[1e1,-2.5E0]}]}}\n",
            r#"{"type":"Feature","properties":{"kind":"wood"},"geometry":{"type":"MultiPolygon","coordinates":[[[[170,0],[-170,0],[-170,80],[170,80],[170,0]]],[[[0,0],[2,2],[2,0],[0,2],[0,0]]]]}}"#,
        ]
        .map(|s| s.as_bytes().to_vec())
        .to_vec(),
        _ => unreachable!(),
    }
}
