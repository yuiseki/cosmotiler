//! `cosmotiler imagery` from the command line: what it says it can do, what it refuses, and
//! archives that other tools accept.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use serde_json::Value;
use tiff::encoder::TiffEncoder;
use tiff::encoder::colortype::{RGB8, RGB16};
use tiff::tags::Tag;

fn imagery(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_cosmotiler")).arg("imagery").args(args).output().unwrap()
}

fn error(args: &[&str]) -> String {
    let o = imagery(args);
    assert!(!o.status.success(), "{args:?} should fail");
    String::from_utf8(o.stderr).unwrap()
}

/// A GeoTIFF of one colour with the given GeoKeys: `(key, value)`.
fn tif(path: &Path, size: (u32, u32), pixel: f64, corner: (f64, f64), keys: &[(u16, u16)]) {
    let mut enc = TiffEncoder::new(std::fs::File::create(path).unwrap()).unwrap();
    let mut img = enc.new_image::<RGB8>(size.0, size.1).unwrap();
    img.encoder().write_tag(Tag::ModelPixelScaleTag, &[pixel, pixel, 0.0][..]).unwrap();
    img.encoder().write_tag(Tag::ModelTiepointTag, &[0.0, 0.0, 0.0, corner.0, corner.1, 0.0][..]).unwrap();
    let mut dir = vec![1u16, 1, 0, keys.len() as u16];
    keys.iter().for_each(|&(k, v)| dir.extend([k, 0, 1, v]));
    img.encoder().write_tag(Tag::GeoKeyDirectoryTag, &dir[..]).unwrap();
    img.write_data(&vec![90u8; (size.0 * size.1 * 3) as usize]).unwrap();
}

#[test]
fn capabilities_are_json_and_need_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let o = Command::new(env!("CARGO_BIN_EXE_cosmotiler")).args(["imagery", "--capabilities-json"]).current_dir(dir.path()).env_clear().output().unwrap();
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    let c: Value = serde_json::from_slice(&o.stdout).unwrap();
    assert_eq!(c["schema_version"], 1);
    assert_eq!(c["command"], "imagery");
    assert_eq!(c["resampling"]["max_zoom"], serde_json::json!(["bilinear", "nearest"]));
    assert!(c["formats"]["webp"].is_object());
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0, "wrote something");
}

/// Every option it names is taken by the parser with its default or first value, and the usage has
/// it; every option of the usage is named.
#[test]
fn capabilities_and_parser_agree() {
    let c: Value = serde_json::from_slice(&imagery(&["--capabilities-json"]).stdout).unwrap();
    let usage = error(&[]);
    let mut named = vec![];
    for o in c["options"].as_array().unwrap() {
        let name = o["name"].as_str().unwrap();
        assert!(usage.contains(&format!("[{name}")), "{name} is not in the usage");
        named.push(name.to_string());
        if name == "--capabilities-json" {
            continue;
        }
        let values: Vec<String> = match o["type"].as_str().unwrap() {
            "flag" => vec![],
            "enum" => o["values"].as_array().unwrap().iter().map(|v| v.as_str().unwrap().to_string()).collect(),
            "integer" => ["min", "max", "default"].iter().map(|k| o[k].to_string()).collect(),
            _ if name == "--center" => vec!["1,2,3".into()],
            _ => vec!["1".into()],
        };
        let aliases = o["aliases"].as_array().into_iter().flatten().map(|a| a.as_str().unwrap());
        for flag in std::iter::once(name).chain(aliases) {
            // No inputs: a parsed command line ends in the usage.
            if values.is_empty() {
                assert!(error(&[flag]).contains("usage:"), "{flag}");
            }
            for v in &values {
                let e = error(&[flag, v]);
                assert!(e.contains("usage:"), "{flag} {v}: {e}");
            }
        }
        if o["type"] == "integer" && name != "--tile-size" && !name.ends_with("zoom") {
            let e = error(&[name, &(o["max"].as_u64().unwrap() + 1).to_string()]);
            assert!(e.contains("out of range"), "{name}: {e}");
        }
    }
    for flag in usage.split("[--").skip(1).map(|s| format!("--{}", s.split([' ', ']']).next().unwrap())) {
        assert!(named.contains(&flag), "{flag} is in the usage only");
    }
}

#[test]
fn unknown_options_are_refused() {
    for cmd in ["imagery", "dem", "vector"] {
        let o = Command::new(env!("CARGO_BIN_EXE_cosmotiler")).args([cmd, "in.tif", "out.pmtiles", "--no-such-option", "1"]).output().unwrap();
        let e = String::from_utf8(o.stderr).unwrap();
        assert!(!o.status.success() && e.contains("unknown option --no-such-option"), "{cmd}: {e}");
    }
}

#[test]
fn zooms_and_tile_sizes_out_of_range_are_refused() {
    for (args, says) in
        [(["--tile-size", "0"], "--tile-size"), (["--tile-size", "255"], "--tile-size"), (["--tile-size", "8192"], "--tile-size"), (["--max-zoom", "30"], "--max-zoom")]
    {
        let e = error(&["in.tif", "out.pmtiles", args[0], args[1]]);
        assert!(e.contains(says) && !e.contains("opening"), "{args:?}: {e}");
    }
}

#[test]
fn projected_crs_it_cannot_place_are_refused() {
    let dir = tempfile::tempdir().unwrap();
    let (a, out) = (dir.path().join("a.tif"), dir.path().join("a.pmtiles"));
    let run = |more: &[&str]| error(&[&[a.to_str().unwrap(), out.to_str().unwrap(), "--cache", dir.path().to_str().unwrap()], more].concat());
    tif(&a, (8, 8), 10.0, (300_000.0, 4_000_000.0), &[(1024, 1), (1025, 1), (3072, 27700)]);
    for more in [&[][..], &["--spill-memory", "1M"][..]] {
        let e = run(more);
        assert!(e.contains("EPSG:27700"), "{e}");
    }
    // Rotated.
    let mut enc = TiffEncoder::new(std::fs::File::create(&a).unwrap()).unwrap();
    let mut img = enc.new_image::<RGB8>(8, 8).unwrap();
    let m = [1.0, 0.3, 0.0, 10.0, 0.3, -1.0, 0.0, 20.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 1.0];
    img.encoder().write_tag(Tag::ModelTransformationTag, &m[..]).unwrap();
    img.write_data(&[9u8; 192]).unwrap();
    assert!(run(&[]).contains("rotated"));
}

/// RasterPixelIsPoint ties the centre of the first pixel, not its corner.
#[test]
fn pixel_is_point_is_half_a_pixel_off_pixel_is_area() {
    let dir = tempfile::tempdir().unwrap();
    let origin = |raster_type: u16| {
        let p = dir.path().join("p.tif");
        tif(&p, (4, 2), 0.5, (139.0, 36.0), &[(1024, 2), (1025, raster_type), (2048, 4326)]);
        let t = cosmotiler::raster::geotiff::read_imagery_geotiff(&p).unwrap().transform;
        (t.origin_lon, t.origin_lat)
    };
    assert_eq!(origin(1), (139.0, 36.0));
    assert_eq!(origin(2), (138.75, 36.25));
}

#[test]
fn nodata_of_16_bit_imagery_is_transparent() {
    let dir = tempfile::tempdir().unwrap();
    let p = dir.path().join("p.tif");
    let mut enc = TiffEncoder::new(std::fs::File::create(&p).unwrap()).unwrap();
    let mut img = enc.new_image::<RGB16>(2, 1).unwrap();
    img.encoder().write_tag(Tag::ModelPixelScaleTag, &[1.0, 1.0, 0.0][..]).unwrap();
    img.encoder().write_tag(Tag::ModelTiepointTag, &[0.0; 6][..]).unwrap();
    img.encoder().write_tag(Tag::GdalNodata, "65535").unwrap();
    img.write_data(&[65535u16, 65535, 65535, 65535, 512, 256]).unwrap();
    let g = cosmotiler::raster::geotiff::read_imagery_geotiff(&p).unwrap();
    assert_eq!(g.data, [255, 255, 255, 0, 255, 2, 1, 255]);
}

fn u64_at(b: &[u8], at: usize) -> u64 {
    u64::from_le_bytes(b[at..at + 8].try_into().unwrap())
}

/// `(tile id, run length, offset, length)` of an archive whose directory is all in its root.
fn entries(archive: &Path) -> Vec<(u64, u64, u64, u64)> {
    use std::io::Read;
    let b = std::fs::read(archive).unwrap();
    let (at, len) = (u64_at(&b, 8) as usize, u64_at(&b, 16) as usize);
    let mut d = vec![];
    if b[97] == 2 {
        flate2::read::GzDecoder::new(&b[at..at + len]).read_to_end(&mut d).unwrap();
    } else {
        d.extend(&b[at..at + len]);
    }
    let mut at = 0;
    let mut next = || {
        let (mut v, mut shift) = (0u64, 0);
        loop {
            let byte = d[at];
            at += 1;
            v |= u64::from(byte & 0x7f) << shift;
            shift += 7;
            if byte < 0x80 {
                return v;
            }
        }
    };
    let n = next() as usize;
    let mut column = || (0..n).map(|_| next()).collect::<Vec<_>>();
    let (ids, runs, lens, offs) = (column(), column(), column(), column());
    let mut out: Vec<(u64, u64, u64, u64)> = vec![];
    for i in 0..n {
        let prev = out.last().copied().unwrap_or_default();
        let off = if offs[i] == 0 { prev.2 + prev.3 } else { offs[i] - 1 };
        out.push((prev.0 + ids[i], runs[i], off, lens[i]));
    }
    out
}

/// Tiles that are all the same (#14): the highest zoom has an entry of its own, as
/// `go-pmtiles verify` wants, and the tiles are what they were.
#[test]
fn the_last_zoom_of_uniform_tiles_starts_an_entry() {
    let dir = tempfile::tempdir().unwrap();
    let mut inputs: Vec<PathBuf> = vec![];
    for (c, r) in (0..4).flat_map(|c| (0..2).map(move |r| (c, r))) {
        let p = dir.path().join(format!("{c}{r}.tif"));
        tif(&p, (32, 32), 90.0 / 32.0, (-180.0 + 90.0 * f64::from(c), 90.0 - 90.0 * f64::from(r)), &[(1024, 2), (1025, 1), (2048, 4326)]);
        inputs.push(p);
    }
    let out = dir.path().join("earth.pmtiles");
    for (min, max) in [(0u32, 1u32), (0, 3), (2, 2)] {
        let (lo, hi) = (min.to_string(), max.to_string());
        let mut args: Vec<&str> = inputs.iter().map(|p| p.to_str().unwrap()).collect();
        args.extend([out.to_str().unwrap(), "--min-zoom", &lo, "--max-zoom", &hi, "--center", "0,0,2", "--cache", dir.path().to_str().unwrap()]);
        let o = imagery(&args);
        assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
        let first = |z: u32| (4u64.pow(z) - 1) / 3;
        let e = entries(&out);
        assert!(e.last().unwrap().0 >= first(max), "z{min}-{max}: the last entry starts at {}", e.last().unwrap().0);
        assert_eq!(e.iter().map(|e| e.1).sum::<u64>(), first(max + 1) - first(min));
        assert!(e.windows(2).all(|w| w[0].0 + w[0].1 == w[1].0), "tiles are missing");
        let b = std::fs::read(&out).unwrap();
        let data = u64_at(&b, 56);
        let tile = |e: &(u64, u64, u64, u64)| &b[(data + e.2) as usize..(data + e.2 + e.3) as usize];
        assert!(e.iter().all(|x| tile(x) == tile(&e[0])));
        assert_eq!((u64_at(&b, 72), u64_at(&b, 80)), (first(max + 1) - first(min), e.len() as u64));
    }
}

/// The zoom an archive opens at is one it has, for the faces of EqualTiles too.
#[test]
fn center_zoom_of_a_face_is_within_its_zooms() {
    let dir = tempfile::tempdir().unwrap();
    let (a, out) = (dir.path().join("a.tif"), dir.path().join("a"));
    tif(&a, (32, 32), 1.0, (10.0, 40.0), &[(1024, 2), (1025, 1), (2048, 4326)]);
    let o = imagery(&[a.to_str().unwrap(), out.to_str().unwrap(), "--projection", "healpix", "--min-zoom", "2", "--max-zoom", "3", "--cache", dir.path().to_str().unwrap()]);
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    let mut faces = 0;
    for f in std::fs::read_dir(&out).unwrap().map(|e| e.unwrap().path()).filter(|p| p.extension().is_some_and(|e| e == "pmtiles")) {
        assert_eq!(std::fs::read(&f).unwrap()[118], 2, "{}", f.display());
        faces += 1;
    }
    assert!(faces > 0);
}

/// A raster in UTM is drawn where it is, read whole or by chunks.
#[test]
fn utm_is_placed() {
    let dir = tempfile::tempdir().unwrap();
    let (a, out) = (dir.path().join("a.tif"), dir.path().join("a.pmtiles"));
    // 100 km square around 139.70 E, 35.68 N, in zone 54.
    tif(&a, (100, 100), 1000.0, (332_000.0, 4_000_000.0), &[(1024, 1), (1025, 1), (3072, 32654), (3076, 9001)]);
    let mut last = vec![];
    for more in [&[][..], &["--spill-memory", "1M"][..]] {
        let o = imagery(&[&[a.to_str().unwrap(), out.to_str().unwrap(), "--min-zoom", "8", "--max-zoom", "8", "--cache", dir.path().to_str().unwrap()], more].concat());
        assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
        let b = std::fs::read(&out).unwrap();
        let degrees = |at: usize| f64::from(i32::from_le_bytes(b[at..at + 4].try_into().unwrap())) / 1e7;
        let (w, s, e, n) = (degrees(102), degrees(106), degrees(110), degrees(114));
        assert!((139.0..139.2).contains(&w) && (140.2..140.4).contains(&e) && (35.1..35.3).contains(&s) && (36.1..36.25).contains(&n), "{w} {s} {e} {n}");
        // Zoom 8 tiles 226-227 across and 100-101 down.
        assert_eq!(entries(&out).iter().map(|e| e.1).sum::<u64>(), 4);
        last.push(b[127..].to_vec());
    }
    assert!(last[0] == last[1]);
}

/// macOS lets a process have 256 files open unless it asks for more.
#[cfg(unix)]
#[test]
fn more_files_than_may_be_open_at_first() {
    let dir = tempfile::tempdir().unwrap();
    let files: Vec<PathBuf> = (0..100).map(|i| dir.path().join(format!("{i:03}.tif"))).collect();
    for (i, f) in files.iter().enumerate() {
        tif(f, (8, 8), 0.1, (i as f64, 10.0), &[(1024, 2), (2048, 4326)]);
    }
    let o = Command::new("sh")
        .args(["-c", r#"ulimit -S -n 64 && exec "$0" "$@""#, env!("CARGO_BIN_EXE_cosmotiler"), "imagery"])
        .args(&files)
        .arg(dir.path().join("out.pmtiles"))
        .args(["--max-zoom", "1", "--format", "png", "--spill-memory", "1M", "--cache"])
        .arg(dir.path().join("cache"))
        .output()
        .unwrap();
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
}
