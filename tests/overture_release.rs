// `overture:<release>`: what of a release meets a box, found in its index, and copied out of its
// files by row group.

use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::path::Path;
use std::process::Command;
use std::sync::{Arc, Mutex};

use cosmotiler::vector::geom::Rect;
use cosmotiler::vector::sources::overture_release::{copy_part, items, named};
use parquet::file::reader::{FileReader, SerializedFileReader};

const MONACO: Rect = Rect { x0: 7.40, y0: 43.72, x1: 7.45, y1: 43.76 };
/// A few files of the index of 2026-12-16.0.
const INDEX: &str = "tests/fixtures/overture-stac.parquet";
/// Two row groups: 2,048 points at 7 degrees east, 2,048 at 9.
const TWO: &str = "tests/fixtures/overture-two-groups.parquet";

#[test]
fn the_files_that_meet_the_box_are_those_of_the_index() {
    let all = items(Path::new(INDEX), None, MONACO).unwrap();
    assert_eq!(all.len(), 27);
    assert!(all.is_sorted_by(|a, b| a.path < b.path));
    let water = items(Path::new(INDEX), Some(&["water"]), MONACO).unwrap();
    assert_eq!(water.len(), 1);
    assert!(water[0].path.starts_with("theme=base/type=water") && water[0].url.ends_with(water[0].path.to_str().unwrap()), "{water:?}");
    assert!(water[0].url.starts_with("https://"));
    // Another place: the other file of water.
    let far = items(Path::new(INDEX), Some(&["water"]), Rect { x0: -170.0, y0: -20.0, x1: -169.0, y1: -19.0 }).unwrap();
    assert!(far.len() == 1 && far != water);
}

/// A server of one file that answers range requests; the ranges it was asked for.
fn serve(body: Vec<u8>, whole_only: bool) -> (String, Arc<Mutex<Vec<(usize, usize)>>>) {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/a.parquet", l.local_addr().unwrap());
    let seen = Arc::new(Mutex::new(vec![]));
    let log = seen.clone();
    std::thread::spawn(move || {
        for s in l.incoming() {
            let mut s = s.unwrap();
            let mut head = String::new();
            let mut r = BufReader::new(s.try_clone().unwrap());
            while r.read_line(&mut head).unwrap() > 2 {}
            let head = head.to_ascii_lowercase();
            let range = head.lines().find_map(|l| l.strip_prefix("range: bytes=")?.trim().split_once('-').map(|(a, b)| (a.parse::<usize>().unwrap(), b.parse::<usize>().unwrap())));
            let (status, part) = match range {
                Some((a, b)) if !whole_only => {
                    log.lock().unwrap().push((a, b));
                    (format!("206 Partial Content\r\nContent-Range: bytes {a}-{b}/{}", body.len()), &body[a..=b])
                }
                _ => ("200 OK".to_string(), &body[..]),
            };
            let _ = write!(s, "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", part.len());
            let _ = s.write_all(part);
        }
    });
    (url, seen)
}

fn rows(path: &Path) -> Vec<String> {
    SerializedFileReader::new(std::fs::File::open(path).unwrap()).unwrap().get_row_iter(None).unwrap().map(|r| r.unwrap().to_string()).collect()
}

#[test]
fn only_the_row_groups_that_meet_the_box_are_copied() {
    let dir = tempfile::tempdir().unwrap();
    let to = dir.path().join("theme=places/type=place/a.parquet");
    let (url, seen) = serve(std::fs::read(TWO).unwrap(), false);
    let whole = rows(Path::new(TWO));
    assert_eq!(whole.len(), 4096);

    assert_eq!(copy_part(&url, &to, Rect { x0: 6.0, y0: 43.0, x1: 8.0, y1: 44.0 }).unwrap(), (1, 2));
    assert_eq!(rows(&to), whole[..2048]);
    let meta = SerializedFileReader::new(std::fs::File::open(&to).unwrap()).unwrap();
    assert!(meta.metadata().file_metadata().key_value_metadata().unwrap().iter().any(|kv| kv.key == "geo"));

    assert_eq!(copy_part(&url, &to, Rect { x0: 6.0, y0: 43.0, x1: 10.0, y1: 44.0 }).unwrap(), (2, 2));
    assert_eq!(rows(&to), whole);

    // Beyond: no file, and nothing but the footer asked for.
    seen.lock().unwrap().clear();
    let none = dir.path().join("none.parquet");
    assert_eq!(copy_part(&url, &none, Rect { x0: 20.0, y0: 43.0, x1: 21.0, y1: 44.0 }).unwrap(), (0, 2));
    assert!(!none.exists() && seen.lock().unwrap().len() <= 2);
}

#[test]
fn a_server_of_whole_files_only_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let (url, _) = serve(std::fs::read(TWO).unwrap(), true);
    let e = copy_part(&url, &dir.path().join("a.parquet"), MONACO).unwrap_err();
    assert!(format!("{e:#}").contains("parts of a file"), "{e:#}");
}

#[test]
fn a_release_needs_a_box_and_leave_to_download() {
    assert_eq!((named("overture:latest"), named("overture/"), named("a.osm.pbf")), (Some("latest"), None, None));
    let dir = tempfile::tempdir().unwrap();
    let run = |extra: &[&str]| {
        let o = Command::new(env!("CARGO_BIN_EXE_cosmotiler"))
            .args(["vector", "overture:2026-12-16.0"])
            .arg(dir.path().join("a.pmtiles"))
            .arg("--cache")
            .arg(dir.path())
            .args(extra)
            .output()
            .unwrap();
        assert!(!o.status.success());
        String::from_utf8_lossy(&o.stderr).into_owned()
    };
    assert!(run(&["--download"]).contains("--bounds"));
    assert!(run(&["--bounds", "7.40,43.72,7.45,43.76"]).contains("--download"));
}
