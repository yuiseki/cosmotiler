//! `--download`: the files a schema reads beside OpenStreetMap, from where Planetiler takes them
//! and under the names it gives them, so that its `sources` folder can be used as it is.
//!
//! A file that is there is used, whatever its age. A download goes to `<name>.part` and gets its
//! name only when whole; one that stopped goes on from there if the server's file is the same.

use std::fs::File;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use ureq::http::header;

use crate::vector::schema::Schema;

/// Tries in a row that bring nothing before giving up.
const TRIES: u32 = 4;
/// A connection is given up after this long and the rest asked for again, so that none hangs.
const BODY_TIME: Duration = Duration::from_secs(600);

const NATURAL_EARTH: &str = "https://naciscdn.org/naturalearth";
const WATER_POLYGONS: &str = "https://planetiler.onthegomap.com/water_polygons.parquet";
const LAKE_CENTERLINES: &str = "https://planetiler.onthegomap.com/lake_centerline.parquet";
const LANDCOVER: &str = "https://r2-public.protomaps.com/datasets/daylight-landcover.gpkg";
const QRANK: &str = "https://qrank.toolforge.org/download/qrank.csv.gz";

/// The folder the sources are in.
pub struct Sources {
    dir: PathBuf,
}

impl Sources {
    pub fn new(dir: PathBuf) -> Self {
        Sources { dir }
    }

    /// The folder of what the schema reads of a release of Overture Maps within a box.
    pub fn fetch_overture(&self, schema: &dyn Schema, release: &str, within: crate::vector::geom::Rect) -> Result<PathBuf> {
        crate::vector::sources::overture_release::fetch(&self.dir, release, schema.overture_types(), within)
    }

    /// What the schema reads Natural Earth from, and the (address, file) pairs it takes; none if
    /// it reads no Natural Earth.
    pub fn natural_earth(&self, schema: &dyn Schema) -> Option<(PathBuf, Vec<(String, PathBuf)>)> {
        let tables = schema.natural_earth_tables();
        if tables.is_empty() {
            return None;
        }
        if schema.natural_earth_as_gpkg() {
            let path = self.dir.join("natural_earth_vector.gpkg.zip");
            return Some((path.clone(), vec![(format!("{NATURAL_EARTH}/packages/natural_earth_vector.gpkg.zip"), path)]));
        }
        let dir = self.dir.join("natural_earth");
        let files = tables.iter().map(|t| (table_url(t), dir.join(format!("{t}.zip")))).collect();
        Some((dir, files))
    }

    pub fn fetch_natural_earth(&self, schema: &dyn Schema) -> Result<Option<PathBuf>> {
        let Some((path, files)) = self.natural_earth(schema) else { return Ok(None) };
        for (url, to) in &files {
            fetch(url, to)?;
        }
        Ok(Some(path))
    }

    pub fn fetch_water_polygons(&self) -> Result<PathBuf> {
        self.one(WATER_POLYGONS)
    }

    pub fn fetch_lake_centerlines(&self) -> Result<PathBuf> {
        self.one(LAKE_CENTERLINES)
    }

    pub fn fetch_landcover(&self) -> Result<PathBuf> {
        self.one(LANDCOVER)
    }

    pub fn fetch_qrank(&self) -> Result<PathBuf> {
        self.one(QRANK)
    }

    fn one(&self, url: &str) -> Result<PathBuf> {
        let to = self.dir.join(url.rsplit('/').next().unwrap_or(url));
        fetch(url, &to)?;
        Ok(to)
    }
}

/// `ne_10m_lakes` is at `10m/physical/ne_10m_lakes.zip`.
fn table_url(table: &str) -> String {
    let scale = table.split('_').nth(1).unwrap_or("10m");
    let cultural = ["_admin_", "_populated_places", "_urban_areas"].iter().any(|c| table.contains(c));
    format!("{NATURAL_EARTH}/{scale}/{}/{table}.zip", if cultural { "cultural" } else { "physical" })
}

fn agent() -> ureq::Agent {
    ureq::Agent::config_builder()
        .user_agent(concat!("cosmotiler/", env!("CARGO_PKG_VERSION")))
        .http_status_as_error(false)
        .timeout_connect(Some(Duration::from_secs(30)))
        .timeout_recv_response(Some(Duration::from_secs(60)))
        .timeout_recv_body(Some(BODY_TIME))
        .build()
        .into()
}

/// A file read in parts, by HTTP range requests.
pub struct Remote {
    agent: ureq::Agent,
    url: String,
    pub len: u64,
}

impl Remote {
    pub fn open(url: &str) -> Result<Remote> {
        let mut r = Remote { agent: agent(), url: url.to_string(), len: u64::MAX };
        // The answer to any range says how long the whole is.
        r.len = r.asked(0, 1)?.1;
        Ok(r)
    }

    /// `len` bytes from `from` on.
    pub fn range(&self, from: u64, len: u64) -> Result<Vec<u8>> {
        if len == 0 {
            return Ok(vec![]);
        }
        let (bytes, whole) = self.asked(from, len)?;
        if whole != self.len {
            bail!("{} changed while it was read", self.url);
        }
        Ok(bytes)
    }

    /// The text at `url`.
    pub fn text(url: &str) -> Result<String> {
        let agent = agent();
        let bytes = again(|| {
            let mut res = agent.get(url).call().map_err(|e| Stop::Again(e.into()))?;
            status(res.status().as_u16(), 200)?;
            read_all(res.body_mut().as_reader(), None)
        })
        .with_context(|| format!("reading {url}"))?;
        String::from_utf8(bytes).with_context(|| format!("{url} is not text"))
    }

    fn asked(&self, from: u64, len: u64) -> Result<(Vec<u8>, u64)> {
        let to = from + len - 1;
        again(|| {
            let mut res = self.agent.get(&self.url).header(header::RANGE, format!("bytes={from}-{to}")).call().map_err(|e| Stop::Again(e.into()))?;
            if res.status().as_u16() == 200 {
                return Err(Stop::Final(anyhow::anyhow!("the server does not send parts of a file")));
            }
            status(res.status().as_u16(), 206)?;
            // "bytes 1000-1999/2000"
            let sent = res.headers().get(header::CONTENT_RANGE).and_then(|v| v.to_str().ok()).unwrap_or_default().to_string();
            let whole = sent.strip_prefix(&format!("bytes {from}-{to}/")).and_then(|n| n.parse().ok());
            let whole = whole.ok_or_else(|| Stop::Final(anyhow::anyhow!("asked for bytes {from}-{to}, was sent {sent:?}")))?;
            Ok((read_all(res.body_mut().as_reader(), Some(len))?, whole))
        })
        .with_context(|| format!("reading {}", self.url))
    }
}

/// `f` again, a few times, while what stops it may pass.
fn again<T>(mut f: impl FnMut() -> Result<T, Stop>) -> Result<T> {
    let mut failed = 0;
    loop {
        match f() {
            Ok(v) => return Ok(v),
            Err(Stop::Final(e)) => return Err(e),
            Err(Stop::Again(e)) => {
                failed += 1;
                if failed >= TRIES {
                    return Err(e);
                }
                eprintln!("  {e:#}; trying again");
                std::thread::sleep(Duration::from_secs(1 << failed));
            }
        }
    }
}

fn status(got: u16, want: u16) -> Result<(), Stop> {
    match got {
        s if s == want => Ok(()),
        s @ (408 | 429 | 500..=599) => Err(Stop::Again(anyhow::anyhow!("the server answered {s}"))),
        s => Err(Stop::Final(anyhow::anyhow!("the server answered {s}"))),
    }
}

/// All of a body, which is `len` bytes when that is known.
fn read_all(body: impl Read, len: Option<u64>) -> Result<Vec<u8>, Stop> {
    let mut out = Vec::with_capacity(len.unwrap_or(0) as usize);
    body.take(len.map_or(u64::MAX, |l| l + 1)).read_to_end(&mut out).map_err(|e| Stop::Again(e.into()))?;
    match len {
        Some(l) if l != out.len() as u64 => Err(Stop::Again(anyhow::anyhow!("{} bytes of {l} came", out.len()))),
        _ => Ok(out),
    }
}

/// Downloads `url` to `to` unless it is there; whether it did.
pub fn fetch(url: &str, to: &Path) -> Result<bool> {
    if to.exists() {
        return Ok(false);
    }
    if let Some(d) = to.parent() {
        std::fs::create_dir_all(d).with_context(|| format!("making {}", d.display()))?;
    }
    let part = with_suffix(to, ".part");
    let etag_path = with_suffix(to, ".part.etag");
    let mut file = File::options().create(true).truncate(false).read(true).write(true).open(&part).with_context(|| format!("opening {}", part.display()))?;
    // Two runs at once: the second waits, and then finds the file.
    file.lock().with_context(|| format!("locking {}", part.display()))?;
    if to.exists() {
        // Either ours, opened anew after the other run renamed its own, or that one's.
        if !same_file(&file, to)? {
            let _ = std::fs::remove_file(&part);
        }
        return Ok(false);
    }

    let agent = agent();
    let t = Instant::now();
    eprintln!("downloading {url}");
    let mut failed = 0;
    loop {
        let before = file.metadata()?.len();
        match attempt(&agent, url, &mut file, &etag_path) {
            Ok(()) => break,
            Err(Stop::Final(e)) => {
                if file.metadata()?.len() == 0 {
                    let _ = std::fs::remove_file(&part);
                }
                return Err(e.context(format!("downloading {url}")));
            }
            Err(Stop::Again(e)) => {
                failed = if file.metadata()?.len() > before { 0 } else { failed + 1 };
                if failed >= TRIES {
                    return Err(e.context(format!("downloading {url}")));
                }
                eprintln!("  {e:#}; trying again");
                std::thread::sleep(Duration::from_secs(if failed == 0 { 0 } else { 1 << failed }));
            }
        }
    }
    file.sync_all()?;
    std::fs::rename(&part, to).with_context(|| format!("naming {}", to.display()))?;
    let _ = std::fs::remove_file(&etag_path);
    eprintln!("  {:.1} MB in {:.1?}: {}", file.metadata()?.len() as f64 / 1e6, t.elapsed(), to.display());
    Ok(true)
}

enum Stop {
    /// The connection or the server failed: may go well another time.
    Again(anyhow::Error),
    Final(anyhow::Error),
}

/// One request for what the file does not hold yet.
fn attempt(agent: &ureq::Agent, url: &str, file: &mut File, etag_path: &Path) -> Result<(), Stop> {
    let fin = |e: std::io::Error| Stop::Final(e.into());
    let mut have = file.metadata().map_err(fin)?.len();
    // Only a file with a strong etag can be told to be the same one.
    let etag = std::fs::read_to_string(etag_path).ok().filter(|e| e.starts_with('"') && have > 0);
    let mut req = agent.get(url);
    if let Some(e) = &etag {
        req = req.header(header::RANGE, format!("bytes={have}-")).header(header::IF_RANGE, e);
    }
    let mut res = req.call().map_err(|e| Stop::Again(e.into()))?;
    let head = |k: header::HeaderName| res.headers().get(k).and_then(|v| v.to_str().ok()).map(str::to_string);
    let total: Option<u64> = match res.status().as_u16() {
        206 => {
            // "bytes 1000-1999/2000"
            let range = head(header::CONTENT_RANGE).unwrap_or_default();
            if !range.starts_with(&format!("bytes {have}-")) {
                file.set_len(0).map_err(fin)?;
                return Err(Stop::Again(anyhow::anyhow!("asked for bytes from {have}, was sent {range:?}")));
            }
            range.rsplit('/').next().and_then(|n| n.parse().ok())
        }
        200 => {
            file.set_len(0).map_err(fin)?;
            have = 0;
            match head(header::ETAG) {
                Some(e) => std::fs::write(etag_path, e).map_err(fin)?,
                None => _ = std::fs::remove_file(etag_path),
            }
            head(header::CONTENT_LENGTH).and_then(|n| n.parse().ok())
        }
        416 => {
            file.set_len(0).map_err(fin)?;
            return Err(Stop::Again(anyhow::anyhow!("the part does not fit the server's file")));
        }
        s @ (408 | 429 | 500..=599) => return Err(Stop::Again(anyhow::anyhow!("the server answered {s}"))),
        s => return Err(Stop::Final(anyhow::anyhow!("the server answered {s}"))),
    };
    file.seek(SeekFrom::Start(have)).map_err(fin)?;
    let mut body = res.body_mut().as_reader();
    let mut buf = vec![0u8; 1 << 20];
    let mut told = Instant::now();
    loop {
        let n = body.read(&mut buf).map_err(|e| Stop::Again(e.into()))?;
        if n == 0 {
            break;
        }
        file.write_all(&buf[..n]).map_err(fin)?;
        have += n as u64;
        if told.elapsed() > Duration::from_secs(10) {
            told = Instant::now();
            match total {
                Some(t) => eprintln!("  {:.0} of {:.0} MB", have as f64 / 1e6, t as f64 / 1e6),
                None => eprintln!("  {:.0} MB", have as f64 / 1e6),
            }
        }
    }
    match total {
        Some(t) if t != have => Err(Stop::Again(anyhow::anyhow!("the connection closed at {have} of {t} bytes"))),
        _ => Ok(()),
    }
}

fn with_suffix(p: &Path, s: &str) -> PathBuf {
    let mut n = p.as_os_str().to_owned();
    n.push(s);
    n.into()
}

fn same_file(f: &File, p: &Path) -> Result<bool> {
    use std::os::unix::fs::MetadataExt;
    let (a, b) = (f.metadata()?, std::fs::metadata(p)?);
    Ok((a.dev(), a.ino()) == (b.dev(), b.ino()))
}
