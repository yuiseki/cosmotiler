//! Broken files: cut short, bytes changed, numbers put to their limits. No reader may panic, hang
//! or ask for memory beyond reason, whatever it is given. The changes are the same on every run;
//! `FEED_ROUNDS` and `FEED_SEED` ask for more or others. `fuzz/` goes on from here.

mod feed;

use std::sync::mpsc;
use std::time::Duration;

/// Give a reader bytes, in a thread of its own, so that one that hangs is seen too; where the
/// bytes are kept when it does not return.
fn give(name: &str, read: feed::Reader, bytes: &[u8]) -> Option<String> {
    let (tx, rx) = mpsc::channel();
    let input = bytes.to_vec();
    std::thread::spawn(move || {
        read(&input);
        let _ = tx.send(());
    });
    let fault = match rx.recv_timeout(Duration::from_secs(60)) {
        Ok(()) => return None,
        Err(mpsc::RecvTimeoutError::Timeout) => "hangs",
        Err(mpsc::RecvTimeoutError::Disconnected) => "panics",
    };
    let (_, path) = tempfile::Builder::new().prefix(&format!("broken-{name}-")).tempfile().unwrap().keep().unwrap();
    std::fs::write(&path, bytes).unwrap();
    Some(format!("{fault} on {}", path.display()))
}

struct Random(u64);

impl Random {
    fn below(&mut self, n: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        ((self.0 >> 11) % n.max(1) as u64) as usize
    }
}

fn broken(sound: &[u8], r: &mut Random) -> Vec<u8> {
    let mut b = sound.to_vec();
    for _ in 0..=r.below(4) {
        let n = b.len();
        if n == 0 {
            break;
        }
        // Heads and tails of files say the most.
        let at = match r.below(3) {
            0 => r.below(n.min(256)),
            1 => n - 1 - r.below(n.min(256)),
            _ => r.below(n),
        };
        match r.below(7) {
            0 => b.truncate(at),
            1 => b[at] ^= 1 << r.below(8),
            2 => b[at] = [0, 1, 127, 128, 255][r.below(5)],
            3 => {
                let value = [0u64, u64::MAX, 1 << 31, i64::MAX as u64, f64::NAN.to_bits(), f64::INFINITY.to_bits(), 1e300f64.to_bits()][r.below(7)].to_le_bytes();
                let width = [2, 4, 8][r.below(3)].min(n - at);
                b[at..at + width].copy_from_slice(&value[8 - width.min(8)..]);
            }
            4 => drop(b.drain(at..(at + 1 + r.below(16)).min(n))),
            5 => {
                let part = b[at..(at + 1 + r.below(64)).min(n)].to_vec();
                let to = r.below(n);
                b.splice(to..to, part);
            }
            _ => b.insert(at, r.below(256) as u8),
        }
    }
    b
}

fn break_all(name: &str) {
    let read = feed::READERS.iter().find(|(n, _)| *n == name).unwrap().1;
    let var = |name: &str, default: u64| std::env::var(name).map_or(default, |v| v.parse().unwrap());
    let mut r = Random(0x9E37_79B9_7F4A_7C15 ^ var("FEED_SEED", 1));
    let mut faults = vec![];
    for sound in feed::sound(name) {
        faults.extend(give(name, read, &sound));
        for part in 0..8 {
            faults.extend(give(name, read, &sound[..sound.len() * part / 8]));
        }
        for _ in 0..var("FEED_ROUNDS", 60) {
            faults.extend(give(name, read, &broken(&sound, &mut r)));
        }
        assert!(faults.len() < 200, "{name} {faults:#?}");
    }
    assert!(faults.is_empty(), "{name} {faults:#?}");
}

#[test]
fn broken_geotiffs() {
    break_all("geotiff");
}

#[test]
fn broken_geojson() {
    break_all("geojson");
}

#[test]
fn broken_extracts() {
    break_all("osm_pbf");
}

#[test]
fn broken_parquet() {
    break_all("parquet");
}

#[test]
fn broken_tables() {
    break_all("tables");
}

// What breaking files found, each as small as it goes. A reader in a thread of its own ([`give`]),
// where it used to hang.

mod found {
    use super::{feed, give};
    use cosmotiler::core::projection::WebMercator;
    use cosmotiler::raster::geotiff;
    use cosmotiler::spill::Spill;
    use cosmotiler::vector::geom::{Feature, Geom};
    use cosmotiler::vector::schema::{Class, Props};
    use cosmotiler::vector::sources::{geojson, gpkg, lake_centerlines, natural_earth, overture, qrank, water_polygons};

    fn fixture(name: &str) -> Vec<u8> {
        std::fs::read(std::path::Path::new("tests/fixtures").join(name)).unwrap()
    }

    /// The same bytes with some put in place of those at `at`.
    fn with(mut bytes: Vec<u8>, at: usize, new: &[u8]) -> Vec<u8> {
        bytes[at..at + new.len()].copy_from_slice(new);
        bytes
    }

    fn error<T>(r: anyhow::Result<T>) -> String {
        format!("{:#}", r.err().expect("an error"))
    }

    /// A GeoTIFF of 4 x 4 pixels at a place, with steps of a degree.
    fn tif(origin: [f64; 2], step: f64) -> Vec<u8> {
        use tiff::{encoder::TiffEncoder, encoder::colortype::Gray8, tags::Tag};
        let mut out = std::io::Cursor::new(vec![]);
        let mut enc = TiffEncoder::new(&mut out).unwrap();
        let mut image = enc.new_image::<Gray8>(4, 4).unwrap();
        image.encoder().write_tag(Tag::ModelPixelScaleTag, &[step, step, 0.0][..]).unwrap();
        image.encoder().write_tag(Tag::ModelTiepointTag, &[0.0, 0.0, 0.0, origin[0], origin[1], 0.0][..]).unwrap();
        image.write_data(&[7; 16]).unwrap();
        out.into_inner()
    }

    /// A raster around the world but far from it was brought back turn by turn for ever, and the
    /// numbers of its pixels ran over.
    #[test]
    fn a_raster_beyond_the_world() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.tif");
        std::fs::write(&path, tif([0.0, 1.0], 1.0)).unwrap();
        assert!(geotiff::read_imagery_file(&path).is_ok());
        for (origin, step) in [([1e300, 0.0], 1e290), ([-1e18, 0.0], 90.0), ([0.0, 0.0], 1e-300), ([f64::NAN, 0.0], 1.0), ([0.0, f64::INFINITY], 1.0)] {
            let bytes = tif(origin, step);
            assert_eq!(give("geotiff", feed::geotiff, &bytes), None, "{origin:?} {step}");
            std::fs::write(&path, bytes).unwrap();
            assert!(error(geotiff::read_imagery_file(&path)).contains("impossible place"), "{origin:?} {step}");
            assert!(error(geotiff::read_dem_geotiff(&path)).contains("impossible place"), "{origin:?} {step}");
        }
    }

    /// Longitudes that are no degrees were brought back turn by turn, for ever or into millions of
    /// pieces of line.
    #[test]
    fn a_feature_beyond_the_world() {
        for far in ["1e300", "-1e300", "1e18", "1e9"] {
            for coordinates in [format!("[[0,0],[{far},1]]"), format!("[[{far},0],[5,1],[6,1]]"), format!("[[0,{far}],[5,1]]")] {
                let line = format!(r#"{{"type":"Feature","properties":{{}},"geometry":{{"type":"LineString","coordinates":{coordinates}}}}}"#);
                assert_eq!(give("geojson", feed::geojson, line.as_bytes()), None, "{line}");
            }
        }
        // From readers that do not look at the numbers, too.
        let class = Class { layer: 0, props: Props::new(), min: 0, max: 3, min_px: None };
        for far in [1e300, 1e9, f64::NAN, f64::INFINITY] {
            for geom in [Geom::Point([far, 0.0]), Geom::Line(vec![[0.0, 0.0], [far, 1.0]]), Geom::Area(vec![(vec![[0.0, 0.0], [far, 0.0], [1.0, 1.0], [0.0, 0.0]], vec![])])] {
                let made = cosmotiler::tiler::project_one_with(&WebMercator, &Feature { class: class.clone(), geom }, 0).0;
                assert!(made.is_empty(), "{far}: {made:?}");
            }
        }
        // Lines unrolled beyond 180 stay.
        let line = serde_json::json!({"type": "LineString", "coordinates": [[170.0, 0.0], [190.0, 1.0], [730.0, 2.0]]});
        assert!(matches!(&geojson::parse_geometry(&line)[..], [Geom::Line(l)] if l.len() == 3));
    }

    /// Pages that are not sound make the `parquet` crate panic, in a thread that others wait for.
    #[test]
    fn parquet_pages_that_are_not_sound() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.parquet");
        let broken = |name: &str, at: usize, new: u8| std::fs::write(&path, with(fixture(name), at, &[new])).unwrap();
        for (at, new) in [(2684, 255), (2689, 9)] {
            broken("water-polygons.parquet", at, new);
            assert!(error(water_polygons::read(&path, None)).contains("the file is broken"));
        }
        for (at, new) in [(14, 16), (164, 18), (714, 16)] {
            broken("lake-centerlines.parquet", at, new);
            assert!(error(lake_centerlines::read(&path, None)).contains("the file is broken"));
        }
        for (at, new) in [(16, 16), (240, 1)] {
            broken("overture-town.parquet", at, new);
            assert_eq!(give("parquet", feed::parquet, &std::fs::read(&path).unwrap()), None);
            let mut spill = Spill::create(&dir.path().join("cache")).unwrap();
            let read = overture::read(cosmotiler::schema::default_schema(), &WebMercator, &path, 0, 3, vec![], None, &mut spill);
            assert!(error(read).contains("the file is broken"));
        }
    }

    #[test]
    fn tables_that_end_early() {
        // A header alone, that says there are fields; and a field wider than its record.
        let mut dbf = vec![0; 64];
        dbf[4..12].copy_from_slice(&[1, 0, 0, 0, 97, 0, 5, 0]);
        dbf[32..36].copy_from_slice(b"NAME");
        dbf[48] = 200;
        assert!(natural_earth::read_dbf(&dbf).is_err());
        dbf.resize(200, 0);
        assert!(error(natural_earth::read_dbf(&dbf)).contains("dbf fields of 201 bytes"));
        // As many records as it likes, of no bytes.
        assert!(natural_earth::read_dbf(&[&[0; 4][..], &[255; 4], &[32, 0], &[0; 22]].concat()).is_err());

        // A line that says it has two thousand million parts.
        let mut shp = vec![0; 100 + 8 + 48];
        shp[104..108].copy_from_slice(&24u32.to_be_bytes());
        shp[108] = 3;
        shp[144..148].copy_from_slice(&i32::MAX.to_le_bytes());
        assert!(natural_earth::read_shp(&shp).is_err());
        shp[108] = 1;
        shp[104..108].copy_from_slice(&1u32.to_be_bytes());
        assert!(natural_earth::read_shp(&shp[..110]).is_err());

        // The end of a zip archive, whose directory is beyond it.
        let mut zip = vec![0x50, 0x4b, 5, 6, 0, 0, 0, 0, 1, 0, 1, 0];
        zip.extend([0; 10]);
        assert!(natural_earth::unzip(&zip).is_err());
        zip.splice(0..0, [0x50, 0x4b, 1, 2]);
        assert!(natural_earth::unzip(&zip).is_err());

        // A gzip that says it holds four thousand million bytes.
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("qrank.csv.gz");
        std::fs::write(&path, [&[0x1f, 0x8b][..], &[0; 14], &[255; 4]].concat()).unwrap();
        assert!(error(qrank::QRank::read(&path, 0)).contains("4294967295 bytes of 20"));
    }

    #[test]
    fn geopackages_that_are_not_sound() {
        let sound = || fixture("gpkg/tiny.gpkg");
        assert!(gpkg::Db::new(&sound()).unwrap().feature_tables().is_ok());
        // Pages of no bytes, of a size that is none, and with nothing left of them to use.
        for (at, new) in [(16, &[0, 0][..]), (16, &[2, 1]), (20, &[255])] {
            assert!(error(gpkg::Db::new(&with(sound(), at, new))).contains("pages of"));
        }
        // The first page as a child of its own: its tree goes round in circles.
        let circle = with(sound(), 108, &[0, 0, 0, 1]);
        assert_eq!(give("tables", feed::tables, &circle), None);
        assert!(error(gpkg::Db::new(&circle).unwrap().feature_tables()).contains("in circles"));
        // More cells than a page has room for.
        assert!(error(gpkg::Db::new(&with(sound(), 103, &[255, 255])).unwrap().feature_tables()).contains("cells out of their page"));

        // A blob that ends before its envelope does.
        assert!(gpkg::geometry(b"GP\0\x09\0\0\0\0\0").is_err());
        // Collections in collections, a hundred thousand deep, ran out of stack.
        let deep = [1u8, 7, 0, 0, 0, 1, 0, 0, 0].repeat(100_000);
        assert_eq!(give("tables", feed::tables, &deep), None);
        assert!(error(gpkg::wkb(&deep)).contains("deep"));
        // Sixteen of them, with a point in the last, are read.
        let mut some = [1u8, 7, 0, 0, 0, 1, 0, 0, 0].repeat(16);
        some.extend([1, 1, 0, 0, 0]);
        some.extend([0; 16]);
        assert!(matches!(gpkg::wkb(&some).unwrap()[..], [Geom::Point([0.0, 0.0])]));
    }
}

/// Files that are sound to look at and hold what cannot be used, each by name: an error says so, or
/// what can be used is.
mod strange {
    use cosmotiler::core::projection::WebMercator;
    use cosmotiler::raster::geotiff::{TiledGeoTiff, read_dem_geotiff, read_imagery_file};
    use cosmotiler::raster::grid::{DemSource, ImagerySource, Resampling};
    use cosmotiler::spill::Spill;
    use cosmotiler::vector::sources::{geojson, lake_centerlines, osm, overture, water_polygons};
    use cosmotiler::{core::body::default_body, geojson_passthrough, schema};

    fn error<T>(r: anyhow::Result<T>) -> String {
        format!("{:#}", r.err().expect("an error"))
    }

    /// A value of a tag: whole numbers of 16 or 32 bits, or doubles.
    enum Tag<'a> {
        Short(&'a [u16]),
        Long(&'a [u32]),
        Double(&'a [f64]),
    }

    /// A little-endian TIFF of one image, one strip and these tags beside those of its place.
    fn tif(tags: &[(u16, Tag)], pixels: &[u8]) -> Vec<u8> {
        let place = [(33550, Tag::Double(&[1.0, 1.0, 0.0])), (33922, Tag::Double(&[0.0, 0.0, 0.0, 10.0, 50.0, 0.0]))];
        let strip = [(273, Tag::Long(&[8])), (279, Tag::Long(&[pixels.len() as u32]))];
        let mut all: Vec<&(u16, Tag)> = tags.iter().chain(&strip).chain(place.iter().filter(|(t, _)| !tags.iter().any(|(u, _)| u == t))).collect();
        all.sort_by_key(|(t, _)| *t);
        let mut out = b"II*\0".to_vec();
        out.extend((8 + pixels.len() as u32).to_le_bytes());
        out.extend(pixels);
        let mut beyond = out.len() + 2 + 12 * all.len() + 4;
        let mut after = vec![];
        out.extend((all.len() as u16).to_le_bytes());
        for (tag, value) in all {
            let (kind, n, bytes): (u16, usize, Vec<u8>) = match value {
                Tag::Short(v) => (3, v.len(), v.iter().flat_map(|v| v.to_le_bytes()).collect()),
                Tag::Long(v) => (4, v.len(), v.iter().flat_map(|v| v.to_le_bytes()).collect()),
                Tag::Double(v) => (12, v.len(), v.iter().flat_map(|v| v.to_le_bytes()).collect()),
            };
            out.extend(tag.to_le_bytes());
            out.extend(kind.to_le_bytes());
            out.extend((n as u32).to_le_bytes());
            if bytes.len() <= 4 {
                let mut b = bytes;
                b.resize(4, 0);
                out.extend(b);
            } else {
                out.extend((beyond as u32).to_le_bytes());
                beyond += bytes.len();
                after.extend(bytes);
            }
        }
        out.extend([0; 4]);
        out.extend(after);
        out
    }

    /// `samples` of `bits` a pixel, floats or whole numbers.
    fn image<'a>(size: [&'a [u32]; 2], samples: &'a [u16], bits: &'a [u16], format: &'a [u16], compression: &'a [u16]) -> Vec<(u16, Tag<'a>)> {
        let photometric: &[u16] = if samples[0] >= 3 { &[2] } else { &[1] };
        vec![
            (256, Tag::Long(size[0])),
            (257, Tag::Long(size[1])),
            (258, Tag::Short(bits)),
            (259, Tag::Short(compression)),
            (262, Tag::Short(photometric)),
            (277, Tag::Short(samples)),
            (278, Tag::Long(size[1])),
            (339, Tag::Short(format)),
        ]
    }

    fn written(bytes: &[u8]) -> tempfile::TempPath {
        let path = tempfile::Builder::new().suffix(".tif").tempfile().unwrap().into_temp_path();
        std::fs::write(&path, bytes).unwrap();
        path
    }

    #[test]
    fn a_geotiff_of_no_pixels() {
        for size in [[&[0][..], &[2]], [&[2], &[0]], [&[0], &[0]]] {
            let path = written(&tif(&image(size, &[1], &[8], &[1], &[1]), &[0; 4]));
            assert!(read_imagery_file(&path).is_err() && read_dem_geotiff(&path).is_err());
            assert!(TiledGeoTiff::open_on(&path, default_body(), 0).is_err());
        }
        // The largest there can be, in a file of a few hundred bytes.
        let path = written(&tif(&image([&[u32::MAX], &[u32::MAX]], &[1], &[8], &[1], &[1]), &[0; 4]));
        assert!(read_imagery_file(&path).is_err() && read_dem_geotiff(&path).is_err());
        // And as large as may be, but the file says so in vain.
        let path = written(&tif(&image([&[100_000], &[100_000]], &[1], &[8], &[1], &[1]), &[0; 4]));
        assert!(read_imagery_file(&path).is_err() && read_dem_geotiff(&path).is_err());
    }

    #[test]
    fn a_geotiff_of_strange_bands() {
        assert!(read_imagery_file(&written(&tif(&image([&[2], &[2]], &[3], &[8, 8, 8], &[1, 1, 1], &[1]), &[9; 12]))).is_ok());
        for samples in [0, 65_535] {
            let path = written(&tif(&image([&[2], &[2]], &[samples], &[8], &[1], &[1]), &[9; 12]));
            assert!(read_imagery_file(&path).is_err() && read_dem_geotiff(&path).is_err(), "{samples} bands");
        }
        for bits in [0, 7, 65_535] {
            let path = written(&tif(&image([&[2], &[2]], &[1], &[bits], &[1], &[1]), &[9; 12]));
            assert!(read_imagery_file(&path).is_err() && read_dem_geotiff(&path).is_err(), "{bits} bits");
        }
        // Elevation is one band.
        assert!(error(read_dem_geotiff(&written(&tif(&image([&[2], &[2]], &[3], &[8, 8, 8], &[1, 1, 1], &[1]), &[9; 12])))).contains("single-band"));
    }

    /// Pixels that are no numbers are missing ones; those beside them are not lost with them.
    #[test]
    fn a_geotiff_of_no_numbers() {
        let pixels: Vec<u8> = [f32::NAN, f32::INFINITY, f32::NEG_INFINITY, 100.0].iter().flat_map(|v| v.to_le_bytes()).collect();
        let path = written(&tif(&image([&[2], &[2]], &[1], &[32], &[3], &[1]), &pixels));
        // Pixels are a degree wide from 10 E, 50 N on.
        let at = [(10.5, 49.5), (11.5, 49.5), (10.5, 48.5), (11.5, 48.5)];
        let dem = read_dem_geotiff(&path).unwrap();
        assert_eq!(at.map(|(lon, lat)| dem.sample(lon, lat, Resampling::Nearest)), [None, None, None, Some(100.0)]);
        let whole = read_imagery_file(&path).unwrap();
        let tiled = TiledGeoTiff::open_on(&path, default_body(), 0).unwrap();
        for s in [&whole as &dyn ImagerySource, &tiled] {
            let opacity = at.map(|(lon, lat)| s.sample(lon, lat, Resampling::Nearest).map_or(0, |p| p[3]));
            assert_eq!(opacity, [0, 0, 0, 255]);
            let between = s.sample(11.0, 49.0, Resampling::Bilinear).unwrap();
            assert_eq!(between[..3], [100; 3], "{between:?}");
        }
        assert_eq!(dem.sample(11.2, 48.8, Resampling::Bilinear), Some(100.0));
    }

    /// A file read as it goes shows beyond the antimeridian too, as one read whole does.
    #[test]
    fn a_geotiff_across_the_antimeridian() {
        let shades: Vec<u8> = (0..100).map(|i| i % 10 * 10 + 10).collect();
        let metres = 20_037_508.342_789_244 / 180.0;
        for (west, unit, keys) in [
            (170.0, 1.0, [1, 1, 0, 1, 1024, 0, 1, 2].as_slice()),
            (-190.0, 1.0, &[1, 1, 0, 1, 1024, 0, 1, 2]),
            (170.0, metres, &[1, 1, 0, 2, 1024, 0, 1, 1, 3072, 0, 1, 3857]),
            (-190.0, metres, &[1, 1, 0, 2, 1024, 0, 1, 1, 3072, 0, 1, 3857]),
        ] {
            let (scale, tie) = ([2.0 * unit, 2.0 * unit, 0.0], [0.0, 0.0, 0.0, west * unit, 10.0 * unit, 0.0]);
            let mut tags = image([&[10], &[10]], &[1], &[8], &[1], &[1]);
            tags.extend([(33550, Tag::Double(&scale)), (33922, Tag::Double(&tie)), (34735, Tag::Short(keys))]);
            let path = written(&tif(&tags, &shades));
            let (whole, tiled) = (read_imagery_file(&path).unwrap(), TiledGeoTiff::open_on(&path, default_body(), 0).unwrap());
            for s in [&whole as &dyn ImagerySource, &tiled] {
                for (lon, shade) in [(171.0, 10), (179.0, 50), (-179.0, 60), (-171.0, 100)] {
                    for mode in [Resampling::Nearest, Resampling::Bilinear] {
                        assert_eq!(s.sample(lon, 1.0, mode).map(|p| p[0]), Some(shade), "{lon} of {west} in {unit}");
                        assert_eq!(s.sample_mercator(lon / 360.0 + 0.5, 0.503, mode).map(|p| p[0]), Some(shade), "{lon} of {west} in {unit}");
                    }
                }
            }
            for (x, there) in [(7, true), (0, true), (6, false), (1, false)] {
                let places = cosmotiler::raster::grid::mercator_lon_lats(3, x, 4, 16);
                let bounds = cosmotiler::raster::grid::mercator_tile_bounds(3, x, 4);
                for mode in [Resampling::Nearest, Resampling::Bilinear] {
                    let [a, b] = [&whole as &dyn ImagerySource, &tiled].map(|s| (s.render_tile_mercator(3, x, 4, 16, mode), s.render_tile_lon_lats(&places, bounds, 16, mode)));
                    assert_eq!(a, b);
                    assert_eq!((a.0.is_some(), a.1.is_some()), (there, there));
                }
            }
        }
    }

    #[test]
    fn a_geotiff_of_unknown_codes() {
        // Compressions that no one has (or that we do not read), and one that the pixels are not in.
        for code in [2, 9, 12_345, 34_712, 5, 8] {
            let path = written(&tif(&image([&[2], &[2]], &[1], &[8], &[1], &[code]), &[255; 4]));
            assert!(read_imagery_file(&path).is_err() && read_dem_geotiff(&path).is_err(), "compression {code}");
            // One that decodes as it goes says so when asked, and a build then fails.
            if let Ok(s) = TiledGeoTiff::open_on(&path, default_body(), 0) {
                assert_eq!(s.sample(10.5, 49.5, Resampling::Nearest), None);
                assert!(s.check_error().is_err(), "compression {code}");
            }
        }
        // Projections: a code of none, one not read, and a directory that says more than it holds.
        let with = |keys: &[u16]| {
            let mut tags = image([&[2], &[2]], &[1], &[8], &[1], &[1]);
            tags.push((34735, Tag::Short(keys)));
            read_imagery_file(&written(&tif(&tags, &[9; 4])))
        };
        assert!(with(&[1, 1, 0, 1, 1024, 0, 1, 2]).is_ok());
        assert!(error(with(&[1, 1, 0, 2, 1024, 0, 1, 1, 3072, 0, 1, 27_700])).contains("EPSG:27700"));
        assert!(error(with(&[1, 1, 0, 2, 1024, 0, 1, 1, 3072, 0, 1, 65_535])).contains("unsupported projected GeoTIFF"));
        assert!(with(&[1, 1, 0, 65_535, 1024, 0, 1, 1, 3075]).is_err());
        // One that has no place at all.
        let mut tags = image([&[2], &[2]], &[1], &[8], &[1], &[1]);
        tags.extend([(33550, Tag::Double(&[0.0, 0.0, 0.0])), (33922, Tag::Double(&[]))]);
        assert!(error(read_imagery_file(&written(&tif(&tags, &[9; 4])))).contains("missing ModelPixelScale"));
    }

    /// What a line of GeoJSON becomes on its own: tiles, or an error.
    fn pass_through(lines: &str) -> anyhow::Result<u64> {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.geojsonl");
        std::fs::write(&path, lines).unwrap();
        let options = geojson_passthrough::Options {
            orders: 0..=2,
            order_step: 1,
            default_layer: "features",
            attribution: String::new(),
            profile: Default::default(),
            equaltiles: cosmotiler::core::equaltiles::latest(),
        };
        let (cache, out) = (dir.path().join("cache"), dir.path().join("out"));
        geojson_passthrough::run(&path, &out, &cache, &WebMercator, Spill::create(&cache).unwrap(), options)?;
        let index: serde_json::Value = serde_json::from_slice(&std::fs::read(out.join("index.json"))?)?;
        Ok(index["tiles"].as_u64().unwrap())
    }

    fn feature(properties: &str, kind: &str, coordinates: &str) -> String {
        format!(r#"{{"type":"Feature","properties":{properties},"geometry":{{"type":"{kind}","coordinates":{coordinates}}}}}"#)
    }

    #[test]
    fn geojson_that_is_none() {
        let deep = |n: usize| format!("{}1{}", "[".repeat(n), "]".repeat(n));
        for line in [
            "{",
            "nonsense",
            "[]",
            "1",
            "{\"type\":\"Feature\"}",
            r#"{"type":"Feature","geometry":null}"#,
            r#"{"type":"FeatureCollection","features":[]}"#,
            &feature("[]", "Point", "[1,2]"),
            &feature("{}", "Point", "[]"),
            &feature("{}", "Point", "[1]"),
            &feature("{}", "Point", "[\"1\",\"2\"]"),
            &feature("{}", "Point", "[1e999,0]"),
            &feature("{}", "Point", "[1e300,0]"),
            &feature("{}", "Circle", "[1,2]"),
            &feature("{}", "Point", &deep(100_000)),
            &feature(&format!("{{\"a\":{}}}", deep(100_000)), "Point", "[1,2]"),
            // Nested values are not read, however shallow.
            &feature(r#"{"a":{"b":1}}"#, "Point", "[1,2]"),
            &feature(r#"{"layer":""}"#, "Point", "[1,2]"),
            &feature(r#"{"min_order":3,"max_order":1}"#, "Point", "[1,2]"),
            &feature(r#"{"min_order":-1}"#, "Point", "[1,2]"),
            &feature(r#"{"a":18446744073709551615}"#, "Point", "[1,2]"),
        ] {
            let e = error(pass_through(line));
            assert!(e.contains("a.geojsonl:1"), "{e}");
        }
        // The second line of two is the one that is named.
        let e = error(pass_through(&format!("{}\n{{", feature("{}", "Point", "[1,2]"))));
        assert!(e.contains("a.geojsonl:2"), "{e}");
    }

    #[test]
    fn geojson_of_no_area_and_crossing_itself() {
        // No area, or all of it twice: not a polygon.
        for ring in ["[[[0,0],[1,1],[0,0]]]", "[[[0,0],[1,1],[2,2],[0,0]]]", "[[[5,5],[5,5],[5,5],[5,5]]]", "[[]]", "[]", "[[[0,0],[9,0],[0,0],[9,0],[0,0]]]"] {
            assert!(pass_through(&feature("{}", "Polygon", ring)).is_err(), "{ring}");
        }
        // A bow tie with a larger half, a star of five corners, a hole beyond its outline, the world.
        for ring in [
            "[[[0,0],[40,40],[40,0],[0,20],[0,0]]]",
            "[[[0,30],[20,-30],[-30,10],[30,10],[-20,-30],[0,30]]]",
            "[[[0,0],[20,0],[20,20],[0,20],[0,0]],[[50,50],[50,60],[60,60],[50,50]]]",
            "[[[-180,-90],[180,-90],[180,90],[-180,90],[-180,-90]]]",
        ] {
            assert!(pass_through(&feature("{}", "Polygon", ring)).unwrap() > 0, "{ring}");
        }
    }

    #[test]
    fn geojson_of_many_and_large_properties() {
        let long = "長".repeat(1 << 20);
        assert!(pass_through(&feature(&format!(r#"{{"a":"{long}","":"","b":""}}"#), "Point", "[1,2]")).unwrap() > 0);
        let many: Vec<String> = (0..5_000).map(|i| format!(r#""k{i}":{i}"#)).collect();
        assert!(pass_through(&feature(&format!("{{{}}}", many.join(",")), "Point", "[1,2]")).unwrap() > 0);
        assert!(pass_through(&feature("{}", "Point", "[1,2]")).unwrap() > 0);
        assert!(pass_through(&feature("null", "Point", "[1,2]")).unwrap() > 0);
        // A column of words and of numbers is refused, one of whole numbers and fractions is not.
        let two = |a: &str, b: &str| pass_through(&[a, b].map(|v| feature(&format!("{{\"a\":{v}}}"), "Point", "[1,2]")).join("\n"));
        assert!(error(two("1", "\"x\"")).contains("mixed types"));
        assert!(two("1", "1.5").unwrap() > 0);
    }

    fn fixture(name: &str) -> std::path::PathBuf {
        std::path::Path::new("tests/fixtures").join(name)
    }

    /// Parquet that is sound but of something else, and files that are not Parquet.
    #[test]
    fn parquet_of_something_else() {
        let dir = tempfile::tempdir().unwrap();
        let overture = |path: &std::path::Path| {
            let mut spill = Spill::create(&dir.path().join("cache")).unwrap();
            overture::read(schema::default_schema(), &WebMercator, path, 0, 2, vec![], None, &mut spill).map(|_| ())
        };
        let (water, lakes, town) = (fixture("water-polygons.parquet"), fixture("lake-centerlines.parquet"), fixture("overture-town.parquet"));
        assert!(water_polygons::read(&water, None).is_ok() && lake_centerlines::read(&lakes, None).is_ok() && overture(&town).is_ok());
        assert!(error(water_polygons::read(&town, None)).contains("no column"));
        assert!(error(water_polygons::read(&lakes, None)).contains("no column"));
        assert!(error(lake_centerlines::read(&water, None)).contains("no column"));
        for other in [&water, &lakes] {
            assert!(error(overture(other)).contains("not Overture Maps"));
        }
        for bytes in [&b""[..], b"PAR1", b"PAR1PAR1", &std::fs::read(&water).unwrap()[..3000], &std::fs::read(&town).unwrap()[5000..]] {
            let path = dir.path().join("a.parquet");
            std::fs::write(&path, bytes).unwrap();
            assert!(water_polygons::read(&path, None).is_err() && lake_centerlines::read(&path, None).is_err() && overture(&path).is_err());
        }
    }

    /// An extract cut short within a block is an error, not a smaller map; at the end of one there is
    /// no telling.
    #[test]
    fn an_extract_cut_short() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.osm.pbf");
        let read = |bytes: &[u8]| {
            std::fs::write(&path, bytes).unwrap();
            let cache = dir.path().join("cache");
            osm::read_with(&WebMercator, &path, &cache, 0, 2, &mut Spill::create(&cache).unwrap()).map(|_| ())
        };
        let whole = std::fs::read(fixture("shortbread-town.osm.pbf")).unwrap();
        read(&whole).unwrap();
        // Where the blocks end.
        let mut ends = vec![0];
        while ends[ends.len() - 1] < whole.len() {
            let at = ends[ends.len() - 1];
            let head = u32::from_be_bytes(whole[at..at + 4].try_into().unwrap()) as usize;
            let end = (at + 4 + head + 1..=whole.len()).find(|&e| e == whole.len() || whole[e..].starts_with(&[0, 0, 0]) && whole[e + 4..].starts_with(b"\n\x07OSMData"));
            ends.push(end.unwrap());
        }
        assert!(ends.len() > 2);
        for at in (0..whole.len()).step_by(97).filter(|at| !ends.contains(at)) {
            assert!(read(&whole[..at]).is_err(), "cut at {at} of {}", whole.len());
        }
        // As text it is GeoJSON to no one either.
        let mut spill = Spill::create(&dir.path().join("cache")).unwrap();
        assert!(geojson::read(&path, 0, 2, &geojson::Options::default(), &mut spill).is_err());
    }
}
