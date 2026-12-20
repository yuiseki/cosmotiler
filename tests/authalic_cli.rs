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
fn imagery_and_dem_cut_by_authalic_latitude_on_grs80() {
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
            .args(["--projection", "healpix", "--latitude", "authalic", "--min-zoom", "0", "--max-zoom", "3"])
            .output()
            .unwrap();
        assert!(o.status.success(), "{cmd}: {}", String::from_utf8_lossy(&o.stderr));
        let index: serde_json::Value = serde_json::from_slice(&std::fs::read(out.join("index.json")).unwrap()).unwrap();
        assert_eq!(index["latitude"], "authalic", "{cmd}");
        assert_eq!(index["ellipsoid"]["name"], "grs80", "{cmd}");
        assert!(index["tiles"].as_u64().unwrap() > 0, "{cmd}");
    }
}
