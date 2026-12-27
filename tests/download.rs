// `--download` keeps what is there, fetches what is not, resumes, and never leaves half a file
// under its final name.

use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use cosmotiler::download::{self, Sources};
use cosmotiler::schema;

/// What the server does with one request; the last is repeated.
#[derive(Clone, Copy)]
enum Do {
    /// The whole body, or the asked range if `If-Range` names the etag.
    Serve(&'static str),
    /// As `Serve`, but the connection closes after this many bytes.
    Cut(&'static str, usize),
    Status(u16),
    /// As `Cut`, but the connection stays open, and silent.
    Hang(&'static str, usize),
}

fn body() -> Vec<u8> {
    (0..200_000u32).map(|i| (i * 7 % 251) as u8).collect()
}

/// A server on localhost: its address and the head of each request it had.
fn serve(plan: Vec<Do>) -> (String, Arc<Mutex<Vec<String>>>) {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/file.bin", l.local_addr().unwrap());
    let seen = Arc::new(Mutex::new(vec![]));
    let log = seen.clone();
    std::thread::spawn(move || {
        for (n, s) in l.incoming().enumerate() {
            let mut s = s.unwrap();
            let mut head = String::new();
            let mut r = BufReader::new(s.try_clone().unwrap());
            while r.read_line(&mut head).unwrap() > 2 {}
            let head = head.to_ascii_lowercase();
            log.lock().unwrap().push(head.clone());
            let get = |k: &str| head.lines().find_map(|l| l.strip_prefix(k).map(|v| v.trim().to_string()));
            let all = body();
            let (etag, cut) = match plan[n.min(plan.len() - 1)] {
                Do::Status(c) => {
                    let _ = write!(s, "HTTP/1.1 {c} No\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
                    continue;
                }
                Do::Serve(e) => (e, usize::MAX),
                Do::Cut(e, n) | Do::Hang(e, n) => (e, n),
            };
            let from = get("range:")
                .filter(|_| get("if-range:").is_none_or(|e| e == etag))
                .and_then(|v| v.strip_prefix("bytes=")?.split_once('-').map(|(a, b)| (a.parse::<usize>().unwrap(), b.parse::<usize>().unwrap_or(all.len() - 1))));
            let part = from.map_or(&all[..], |(a, b)| &all[a..=b]);
            let status = match from {
                Some((a, b)) => format!("206 Partial Content\r\nContent-Range: bytes {a}-{b}/{}", all.len()),
                None => "200 OK".to_string(),
            };
            let _ = write!(s, "HTTP/1.1 {status}\r\nETag: {etag}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", part.len());
            let _ = s.write_all(&part[..part.len().min(cut)]);
            if let Do::Hang(..) = plan[n.min(plan.len() - 1)] {
                std::mem::forget(s);
            }
        }
    });
    (url, seen)
}

fn names(dir: &std::path::Path) -> Vec<String> {
    let mut v: Vec<String> = std::fs::read_dir(dir).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).collect();
    v.sort();
    v
}

#[test]
fn a_missing_file_is_fetched_and_one_that_is_there_is_not() {
    let dir = tempfile::tempdir().unwrap();
    let to = dir.path().join("deep/file.bin");
    let (url, seen) = serve(vec![Do::Serve("\"a\"")]);
    assert!(download::fetch(&url, &to).unwrap());
    assert_eq!(std::fs::read(&to).unwrap(), body());
    assert_eq!(names(to.parent().unwrap()), ["file.bin"]);

    std::fs::write(&to, "mine").unwrap();
    assert!(!download::fetch(&url, &to).unwrap());
    assert_eq!(std::fs::read(&to).unwrap(), b"mine");
    assert_eq!(seen.lock().unwrap().len(), 1);
    assert!(seen.lock().unwrap()[0].contains("user-agent: cosmotiler/"));
}

#[test]
fn a_connection_that_closes_early_is_resumed_from_there() {
    let dir = tempfile::tempdir().unwrap();
    let to = dir.path().join("file.bin");
    let (url, seen) = serve(vec![Do::Cut("\"a\"", 70_000), Do::Serve("\"a\"")]);
    download::fetch(&url, &to).unwrap();
    assert_eq!(std::fs::read(&to).unwrap(), body());
    let seen = seen.lock().unwrap();
    assert_eq!(seen.len(), 2);
    assert!(seen[1].contains("range: bytes="), "{}", seen[1]);
}

#[test]
fn a_connection_that_goes_silent_is_given_up_and_resumed_from_there() {
    let idle = Duration::from_millis(500);
    let t = Instant::now();
    let dir = tempfile::tempdir().unwrap();
    let to = dir.path().join("file.bin");
    let (url, seen) = serve(vec![Do::Hang("\"a\"", 70_000), Do::Serve("\"a\"")]);
    download::fetch_within(&url, &to, idle).unwrap();
    assert_eq!(std::fs::read(&to).unwrap(), body());
    assert!(seen.lock().unwrap()[1].contains("range: bytes=70000-"), "{}", seen.lock().unwrap()[1]);

    // The parts of a file too, of which the first asks for its length.
    let (url, seen) = serve(vec![Do::Serve("\"a\""), Do::Hang("\"a\"", 1_000), Do::Serve("\"a\"")]);
    let got = download::Remote::open_within(&url, idle).unwrap().range(500, 50_000).unwrap();
    assert_eq!(got, body()[500..50_500]);
    assert!(seen.lock().unwrap()[2].contains("range: bytes=1500-50499"), "{}", seen.lock().unwrap()[2]);
    assert!(t.elapsed() < Duration::from_secs(20));
}

#[test]
fn a_part_of_an_earlier_run_is_resumed_only_if_the_file_is_still_the_same() {
    for (etag, asked) in [("\"a\"", true), ("\"b\"", true)] {
        let dir = tempfile::tempdir().unwrap();
        let to = dir.path().join("file.bin");
        // The part is wrong on purpose, to tell which bytes were kept.
        std::fs::write(dir.path().join("file.bin.part"), vec![0u8; 1000]).unwrap();
        std::fs::write(dir.path().join("file.bin.part.etag"), "\"a\"").unwrap();
        let (url, seen) = serve(vec![Do::Serve(etag)]);
        download::fetch(&url, &to).unwrap();
        let got = std::fs::read(&to).unwrap();
        assert_eq!(got.len(), body().len());
        assert_eq!(got[1000..], body()[1000..]);
        assert_eq!(got[..1000] == body()[..1000], etag == "\"b\"", "{etag}");
        assert_eq!(seen.lock().unwrap()[0].contains("range: bytes=1000-"), asked);
        assert_eq!(names(dir.path()), ["file.bin"]);
    }
}

#[test]
fn a_refusal_names_the_address_and_leaves_no_file() {
    let dir = tempfile::tempdir().unwrap();
    let to = dir.path().join("file.bin");
    let (url, seen) = serve(vec![Do::Status(404)]);
    let err = format!("{:#}", download::fetch(&url, &to).unwrap_err());
    assert!(err.contains(&url) && err.contains("404"), "{err}");
    assert!(!to.exists());
    assert_eq!(seen.lock().unwrap().len(), 1, "a 404 is not tried again");
}

#[test]
fn files_have_planetilers_names_and_addresses() {
    let s = Sources::new("s".into());
    // As planetiler-openmaptiles lists them.
    let omt = schema::by_name("openmaptiles").unwrap();
    let (path, files) = s.natural_earth(omt).unwrap();
    assert_eq!(path, std::path::Path::new("s/natural_earth"));
    let mut urls: Vec<&str> = files.iter().map(|(u, _)| u.strip_prefix("https://naciscdn.org/naturalearth/").unwrap()).collect();
    urls.sort();
    let mut want = vec![
        "10m/cultural/ne_10m_admin_0_boundary_lines_land.zip",
        "10m/cultural/ne_10m_admin_0_countries.zip",
        "10m/cultural/ne_10m_admin_1_states_provinces.zip",
        "10m/cultural/ne_10m_admin_1_states_provinces_lines.zip",
        "10m/cultural/ne_10m_populated_places.zip",
        "10m/physical/ne_10m_antarctic_ice_shelves_polys.zip",
        "10m/physical/ne_10m_geography_marine_polys.zip",
        "10m/physical/ne_10m_glaciated_areas.zip",
        "10m/physical/ne_10m_lakes.zip",
        "10m/physical/ne_10m_ocean.zip",
        "50m/cultural/ne_50m_admin_0_boundary_lines_land.zip",
        "50m/cultural/ne_50m_urban_areas.zip",
        "50m/physical/ne_50m_antarctic_ice_shelves_polys.zip",
        "50m/physical/ne_50m_glaciated_areas.zip",
        "50m/physical/ne_50m_lakes.zip",
        "50m/physical/ne_50m_ocean.zip",
        "50m/physical/ne_50m_rivers_lake_centerlines.zip",
        "110m/cultural/ne_110m_admin_0_boundary_lines_land.zip",
        "110m/physical/ne_110m_glaciated_areas.zip",
        "110m/physical/ne_110m_lakes.zip",
        "110m/physical/ne_110m_ocean.zip",
        "110m/physical/ne_110m_rivers_lake_centerlines.zip",
    ];
    want.sort();
    assert_eq!(urls, want);

    let (path, files) = s.natural_earth(schema::by_name("protomaps").unwrap()).unwrap();
    assert_eq!(path, std::path::Path::new("s/natural_earth_vector.gpkg.zip"));
    assert_eq!(files.len(), 1);
    assert!(s.natural_earth(schema::by_name("shortbread").unwrap()).is_none());
}

fn run(args: &[&str], dir: &std::path::Path) -> (bool, String) {
    let o = Command::new(env!("CARGO_BIN_EXE_cosmotiler"))
        .args(["vector", "tests/fixtures/shortbread-town.osm.pbf"])
        .arg(dir.join("out.pmtiles"))
        .arg("--cache")
        .arg(dir.join("cache"))
        .args(["--max-zoom", "8"])
        .args(args)
        .output()
        .unwrap();
    (o.status.success(), String::from_utf8_lossy(&o.stderr).to_string())
}

#[test]
fn the_command_reads_files_that_are_there_and_none_is_not_fetched() {
    let dir = tempfile::tempdir().unwrap();
    // `none` for all: nothing to fetch, so this needs no network.
    let (ok, err) = run(&["--schema", "protomaps", "--download", "--natural-earth", "none", "--landcover", "none", "--qrank", "none", "--water-polygons", "none"], dir.path());
    assert!(ok, "{err}");
    assert!(!dir.path().join("cache/sources").exists());

    // A file under its name in --sources is what is read: this one cannot be.
    let src = dir.path().join("src");
    std::fs::create_dir(&src).unwrap();
    std::fs::write(src.join("water_polygons.parquet"), "not parquet").unwrap();
    let (ok, err) = run(&["--download", "--sources", src.to_str().unwrap()], dir.path());
    assert!(!ok && err.contains("water_polygons.parquet"), "{err}");
    assert_eq!(std::fs::read(src.join("water_polygons.parquet")).unwrap(), b"not parquet");
}

#[test]
fn sources_without_download_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let (ok, err) = run(&["--sources", "x"], dir.path());
    assert!(!ok && err.contains("--download"), "{err}");
}
