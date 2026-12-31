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
