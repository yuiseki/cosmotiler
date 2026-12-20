//! EqualTiles A from the imagery and dem commands: a small GeoTIFF of Japan, cut by authalic
//! latitude, says so in index.json.

use std::path::Path;
use std::process::Command;

fn geotiff(path: &Path, dem: bool) {
    use tiff::encoder::TiffEncoder;
    use tiff::encoder::colortype::{Gray32Float, RGB8};
    use tiff::tags::Tag;
    let mut f = std::fs::File::create(path).unwrap();
    let mut enc = TiffEncoder::new(&mut f).unwrap();
    // 8 by 8 pixels of 0.5 degrees from 135E 40N.
    let (scale, tie) = ([0.5f64, 0.5, 0.0], [0.0f64, 0.0, 0.0, 135.0, 40.0, 0.0]);
    if dem {
        let mut img = enc.new_image::<Gray32Float>(8, 8).unwrap();
        img.encoder().write_tag(Tag::ModelPixelScaleTag, &scale[..]).unwrap();
        img.encoder().write_tag(Tag::ModelTiepointTag, &tie[..]).unwrap();
        img.write_data(&(0..64).map(|i| i as f32 * 10.0).collect::<Vec<_>>()).unwrap();
    } else {
        let mut img = enc.new_image::<RGB8>(8, 8).unwrap();
        img.encoder().write_tag(Tag::ModelPixelScaleTag, &scale[..]).unwrap();
        img.encoder().write_tag(Tag::ModelTiepointTag, &tie[..]).unwrap();
        img.write_data(&vec![120u8; 8 * 8 * 3]).unwrap();
    }
}

#[test]
fn imagery_and_dem_cut_by_authalic_latitude_on_wgs84_by_default() {
    let dir = tempfile::tempdir().unwrap();
    for cmd in ["imagery", "dem"] {
        let tif = dir.path().join(format!("{cmd}.tif"));
        geotiff(&tif, cmd == "dem");
        let out = dir.path().join(format!("{cmd}-a"));
        let o = Command::new(env!("CARGO_BIN_EXE_cosmotiler"))
            .arg(cmd)
            .arg(&tif)
            .arg(&out)
            .args(["--cache", dir.path().join("cache").to_str().unwrap()])
            .args(["--projection", "healpix", "--min-zoom", "0", "--max-zoom", "3"])
            .output()
            .unwrap();
        assert!(o.status.success(), "{cmd}: {}", String::from_utf8_lossy(&o.stderr));
        let index: serde_json::Value = serde_json::from_slice(&std::fs::read(out.join("index.json")).unwrap()).unwrap();
        assert_eq!(index["lat"], "authalic", "{cmd}");
        assert_eq!(index["ellipsoid"], "WGS84", "{cmd}");
        assert!(index["tiles"].as_u64().unwrap() > 0, "{cmd}");
    }
}

#[test]
fn bodies_other_than_earth_stay_on_geodetic_latitude() {
    // The SPEC's authalic latitude is on WGS84 or GRS80: a Moon map is cut as before, by its own
    // latitude, and asking for authalic latitude there is an error.
    let dir = tempfile::tempdir().unwrap();
    let tif = dir.path().join("moon.tif");
    geotiff(&tif, false);
    let run = |out: &str, extra: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_cosmotiler"))
            .arg("imagery")
            .arg(&tif)
            .arg(dir.path().join(out))
            .args(["--cache", dir.path().join("cache").to_str().unwrap()])
            .args(["--projection", "healpix", "--body", "moon", "--min-zoom", "0", "--max-zoom", "3"])
            .args(extra)
            .output()
            .unwrap()
    };
    let o = run("g", &[]);
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    let index: serde_json::Value = serde_json::from_slice(&std::fs::read(dir.path().join("g/index.json")).unwrap()).unwrap();
    assert!(index.get("lat").is_none());
    assert!(index.get("ellipsoid").is_none());
    assert!(!run("a", &["--latitude", "authalic"]).status.success());
}

#[test]
fn a_geotiff_names_its_body_by_its_semi_major_axis() {
    use cosmotiler::raster::geotiff::geotiff_semi_major_axis;
    let dir = tempfile::tempdir().unwrap();
    let tif = dir.path().join("plain.tif");
    geotiff(&tif, false);
    // No GeoKey for the ellipsoid: the file does not say.
    assert_eq!(geotiff_semi_major_axis(&tif), None);
    // GeogSemiMajorAxisGeoKey (2057) in GeoDoubleParams: the Moon's radius.
    use tiff::encoder::TiffEncoder;
    use tiff::encoder::colortype::RGB8;
    use tiff::tags::Tag;
    let moon = dir.path().join("moon.tif");
    let mut f = std::fs::File::create(&moon).unwrap();
    let mut enc = TiffEncoder::new(&mut f).unwrap();
    let mut img = enc.new_image::<RGB8>(8, 8).unwrap();
    img.encoder().write_tag(Tag::ModelPixelScaleTag, &[0.5f64, 0.5, 0.0][..]).unwrap();
    img.encoder().write_tag(Tag::ModelTiepointTag, &[0.0f64, 0.0, 0.0, 135.0, 40.0, 0.0][..]).unwrap();
    img.encoder().write_tag(Tag::GeoKeyDirectoryTag, &[1u16, 1, 0, 2, 1024, 0, 1, 2, 2057, 34736, 1, 0][..]).unwrap();
    img.encoder().write_tag(Tag::GeoDoubleParamsTag, &[1737400.0f64][..]).unwrap();
    img.write_data(&[90u8; 8 * 8 * 3]).unwrap();
    drop(f);
    assert_eq!(geotiff_semi_major_axis(&moon), Some(1737400.0));
}
