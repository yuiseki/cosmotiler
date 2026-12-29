//! What a bundle says of itself, against the EqualTiles SPEC as of its revision: the words live in
//! one table (`core::equaltiles`), and `--equaltiles-spec` picks a row of it.

use std::path::Path;
use std::process::{Command, Output};

use cosmotiler::core::body::{self, Mars, ReferenceBody};
use cosmotiler::core::equaltiles;
use cosmotiler::core::hpx;
use cosmotiler::core::projection::{HealpixAuthalic, TileProjection};
use serde_json::Value;
use tiff::encoder::TiffEncoder;
use tiff::encoder::colortype::{Gray32Float, RGB8};
use tiff::tags::Tag;

/// 8 by 8 pixels of 0.5 degrees from 135E 40N, on the ellipsoid (a, 1/f) if one is named.
fn geotiff(path: &Path, dem: bool, ellipsoid: Option<(f64, f64)>) {
    let mut enc = TiffEncoder::new(std::fs::File::create(path).unwrap()).unwrap();
    macro_rules! write {
        ($color:ty, $data:expr) => {{
            let mut img = enc.new_image::<$color>(8, 8).unwrap();
            let e = img.encoder();
            e.write_tag(Tag::ModelPixelScaleTag, &[0.5f64, 0.5, 0.0][..]).unwrap();
            e.write_tag(Tag::ModelTiepointTag, &[0.0f64, 0.0, 0.0, 135.0, 40.0, 0.0][..]).unwrap();
            if let Some((a, f)) = ellipsoid {
                e.write_tag(Tag::GeoKeyDirectoryTag, &[1u16, 1, 0, 3, 1024, 0, 1, 2, 2057, 34736, 1, 0, 2059, 34736, 1, 1][..]).unwrap();
                e.write_tag(Tag::GeoDoubleParamsTag, &[a, f][..]).unwrap();
            }
            img.write_data(&$data).unwrap();
        }};
    }
    if dem {
        write!(Gray32Float, [100f32; 64]);
    } else {
        write!(RGB8, [120u8; 192]);
    }
}

struct Run {
    dir: tempfile::TempDir,
}

impl Run {
    fn new() -> Self {
        Self { dir: tempfile::tempdir().unwrap() }
    }
    fn raw(&self, cmd: &str, inputs: &[&Path], out: &Path, extra: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_cosmotiler"))
            .arg(cmd)
            .args(inputs)
            .arg(out)
            .arg("--cache")
            .arg(self.dir.path().join("cache"))
            .args(["--projection", "healpix", "--min-zoom", "0", "--max-zoom", "2", "--tile-size", "64"])
            .args(extra)
            .output()
            .unwrap()
    }
    fn index(&self, cmd: &str, ellipsoid: Option<(f64, f64)>, extra: &[&str]) -> Value {
        let (tif, out) = (self.dir.path().join("in.tif"), self.dir.path().join("out"));
        let _ = std::fs::remove_dir_all(&out);
        geotiff(&tif, cmd == "dem", ellipsoid);
        let o = self.raw(cmd, &[&tif], &out, extra);
        assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
        serde_json::from_slice(&std::fs::read(out.join("index.json")).unwrap()).unwrap()
    }
}

#[test]
fn rasters_are_named_as_the_latest_spec_names_them() {
    let r = Run::new();
    for (cmd, kind) in [("imagery", "raster"), ("dem", "raster-dem")] {
        let i = r.index(cmd, None, &[]);
        assert_eq!((&i["kind"], &i["width"]), (&kind.into(), &64.into()), "{cmd}");
        assert_eq!((&i["lat"], &i["ellipsoid"]), (&"authalic".into(), &"WGS84".into()), "{cmd}");
        assert!(i.get("tileSize").is_none(), "{cmd}");
    }
}

#[test]
fn an_older_revision_can_be_asked_for() {
    let r = Run::new();
    let i = r.index("dem", None, &["--equaltiles-spec", "2026-12-20"]);
    assert_eq!((&i["kind"], &i["tileSize"]), (&"dem".into(), &64.into()));
    assert!(i.get("width").is_none());
    // It had no name for the Moon, which was cut by its own latitude.
    let i = r.index("dem", None, &["--equaltiles-spec", "2026-12-20", "--body", "moon"]);
    assert!(i.get("lat").is_none() && i.get("ellipsoid").is_none());
    let o = r.raw("dem", &[&r.dir.path().join("in.tif")], &r.dir.path().join("no"), &["--equaltiles-spec", "2020-01-01"]);
    let e = String::from_utf8_lossy(&o.stderr);
    assert!(!o.status.success() && e.contains("2026-12-20") && e.contains("latest"), "{e}");
}

#[test]
fn every_body_of_the_spec_is_cut_on_its_own_ellipsoid() {
    let r = Run::new();
    for (body, name) in [("moon", "MOON"), ("mars", "MARS"), ("mercury", "MERCURY"), ("venus", "VENUS")] {
        let i = r.index("dem", None, &["--body", body]);
        assert_eq!((&i["lat"], &i["ellipsoid"]), (&"authalic".into(), &name.into()), "{body}");
        // Named by the file, without --body.
        let b = body::by_name(body).unwrap();
        let f = if b.flattening() > 0.0 { 1.0 / b.flattening() } else { 0.0 };
        assert_eq!(r.index("imagery", Some((b.semi_major_axis(), f)), &[])["ellipsoid"], name, "{body}");
    }
}

#[test]
fn a_body_the_spec_does_not_name_is_not_called_equaltiles() {
    let r = Run::new();
    let ceres = Some((470_000.0, 0.0));
    let i = r.index("dem", ceres, &[]);
    assert!(i.get("lat").is_none() && i.get("ellipsoid").is_none());
    let o = r.raw("dem", &[&r.dir.path().join("in.tif")], &r.dir.path().join("no"), &["--latitude", "authalic"]);
    assert!(!o.status.success());
}

#[test]
fn a_map_is_not_cut_on_the_ellipsoid_of_another_body() {
    let r = Run::new();
    let (moon, earth, out) = (r.dir.path().join("moon.tif"), r.dir.path().join("earth.tif"), r.dir.path().join("o"));
    geotiff(&moon, true, Some((1_737_400.0, 0.0)));
    geotiff(&earth, true, None);
    assert!(!r.raw("dem", &[&moon], &out, &["--ellipsoid", "wgs84"]).status.success());
    assert!(!r.raw("dem", &[&earth], &out, &["--ellipsoid", "moon"]).status.success());
    // Nor are maps of two bodies one bundle.
    assert!(!r.raw("dem", &[&moon, &earth], &out, &[]).status.success());
}

#[test]
fn planetocentric_latitudes_are_made_planetodetic_first() {
    let (detic, centric) = (HealpixAuthalic::new(&Mars), HealpixAuthalic::planetocentric(&Mars));
    for lat in [-90.0, -45.0, 0.0, 12.5, 45.0, 90.0] {
        let phi = Mars.planetocentric_to_planetodetic_lat(lat);
        let (a, b) = (centric.to_face(20.0, lat), detic.to_face(20.0, phi));
        assert_eq!((a.face, a.x, a.y), (b.face, b.x, b.y), "{lat}");
        let back = centric.to_lon_lat(a.face, a.x, a.y).1;
        assert!((back - lat).abs() < 1e-6, "{lat} -> {back}");
    }
    // At 45 degrees the two are 0.34 degrees apart, 20 km on the ground.
    let d = Mars.planetocentric_to_planetodetic_lat(45.0) - 45.0;
    assert!(d > 0.33 && d < 0.35, "{d}");
}

#[test]
fn a_mars_map_on_a_sphere_is_planetocentric() {
    // As USGS gives them. The two files hold the same degrees, which are other places on Mars, so
    // the tiles differ; one of them has to be told apart by the ellipsoid alone.
    let r = Run::new();
    let tile = |f: f64| {
        r.index("dem", Some((Mars.semi_major_axis(), f)), &["--max-zoom", "4"]);
        std::fs::read(r.dir.path().join("out/face1.pmtiles")).unwrap()
    };
    let (sphere, ellipsoid) = (tile(0.0), tile(1.0 / Mars.flattening()));
    assert!(sphere != ellipsoid);
}

#[test]
fn tiles_of_a_level_have_equal_areas_on_every_ellipsoid() {
    // Tile edges at the face centre's latitudes: the area south of a latitude is (1 + sin xi) / 2.
    for b in body::all() {
        let p = HealpixAuthalic::new(*b);
        let (lon, lat) = p.to_lon_lat(4, 0.5, 0.5);
        assert!(lon.abs() < 1e-9 && lat.abs() < 1e-9, "{}", b.name());
        let top = p.to_lon_lat(4, 1.0 - 1e-12, 1.0 - 1e-12).1;
        assert!((b.geodetic_to_authalic_lat(top) - (2.0f64 / 3.0).asin().to_degrees()).abs() < 1e-6, "{} {top}", b.name());
    }
    assert_eq!(hpx::to_face(0.0, 0.0).face, 4);
}

#[test]
fn the_latest_revision_names_every_built_in_body() {
    let latest = equaltiles::latest();
    for b in body::all() {
        assert!(latest.ellipsoid(b.name()).is_some(), "{}", b.name());
    }
    // Rows go from old to new, by date.
    assert!(equaltiles::REVISIONS.windows(2).all(|w| w[0].revision < w[1].revision));
    assert_eq!(equaltiles::by_name("latest").unwrap().revision, latest.revision);
}
