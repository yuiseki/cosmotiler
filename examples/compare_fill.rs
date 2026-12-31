//! Where the polygons of two PMTiles archives (MLT or MVT) cover different ground, layer by layer:
//! what cannot be seen from either archive alone, such as a tile filled the wrong way, shows against
//! one made of the same data by other means (Planetiler).
//!
//! ```bash
//! cargo run --release --example compare_fill -- cosmotiler.pmtiles planetiler.pmtiles \
//!   [--layers water,earth] [--min-zoom 0] [--max-zoom 12] [--off 3] [--list 20] [--fail]
//! ```
//!
//! A grid of 32 by 32 points of each tile both archives have is asked for in each layer; a tile is
//! off where more than `--off` percent of them differ. Tiles alike in both archives (the sea) are
//! compared once. `--fail` exits with 1 if any tile is off.

use std::collections::{BTreeMap, HashMap};
use std::path::Path;

use anyhow::{Context, Result, bail};
use memmap2::Mmap;
use mlt_core::geo_types::{Geometry, Polygon};
use mlt_core::geojson::FeatureCollection;
use mlt_core::mvt::mvt_to_feature_collection;
use mlt_core::{Decoder, Parser};
use rayon::prelude::*;

const N: usize = 32;
type Grid = [u32; N];

fn unpacked(b: &[u8], compression: u8) -> Result<Vec<u8>> {
    if compression != 2 {
        return Ok(b.to_vec());
    }
    // The size is in the last four bytes.
    let size = b.last_chunk().map_or(0, |s| u32::from_le_bytes(*s)) as usize;
    let mut out = vec![0; size];
    let n = libdeflater::Decompressor::new().gzip_decompress(b, &mut out).context("gzip")?;
    out.truncate(n);
    Ok(out)
}

struct Archive {
    data: Mmap,
    /// Tile ids with the offset and length of their data.
    tiles: HashMap<u64, (u64, u32)>,
}

impl Archive {
    fn open(path: &Path) -> Result<Self> {
        // SAFETY: the archives are not written to while they are compared.
        let data = unsafe { Mmap::map(&std::fs::File::open(path).with_context(|| path.display().to_string())?)? };
        if data.get(..8).is_none_or(|h| h != b"PMTiles\x03") {
            bail!("{}: not a PMTiles archive of version 3", path.display());
        }
        let mut archive = Self { data, tiles: HashMap::new() };
        let (at, len) = (archive.word(0), archive.word(1));
        archive.read_directory(at, len)?;
        Ok(archive)
    }

    fn word(&self, i: usize) -> usize {
        u64::from_le_bytes(self.data[8 + 8 * i..16 + 8 * i].try_into().unwrap()) as usize
    }

    fn read_directory(&mut self, at: usize, len: usize) -> Result<()> {
        let dir = unpacked(&self.data[at..at + len], self.data[97])?;
        let mut bytes = dir.iter();
        let mut number = || -> Result<u64> {
            let (mut v, mut shift) = (0, 0);
            loop {
                let b = *bytes.next().context("a directory ends early")?;
                v |= u64::from(b & 127) << shift;
                shift += 7;
                if b < 128 {
                    return Ok(v);
                }
            }
        };
        let n = number()? as usize;
        let mut column = || (0..n).map(|_| number()).collect::<Result<Vec<_>>>();
        let (ids, runs, lens, offsets) = (column()?, column()?, column()?, column()?);
        let (leaves, tiles) = (self.word(4), self.word(6));
        let (mut id, mut next) = (0, 0);
        for i in 0..n {
            id += ids[i];
            let offset = if offsets[i] == 0 { next } else { offsets[i] - 1 };
            next = offset + lens[i];
            if runs[i] == 0 {
                self.read_directory(leaves + offset as usize, lens[i] as usize)?;
            }
            self.tiles.extend((id..id + runs[i]).map(|id| (id, (tiles as u64 + offset, lens[i] as u32))));
        }
        Ok(())
    }

    /// Of each layer of a tile, the points its polygons cover.
    fn covered(&self, (at, len): (u64, u32)) -> Result<BTreeMap<String, Grid>> {
        let tile = unpacked(&self.data[at as usize..at as usize + len as usize], self.data[98])?;
        let all = if self.data[99] == 6 {
            let mut dec = Decoder::default();
            let layers = Parser::default().parse_layers(&tile)?.into_iter().map(|l| l.decode_all(&mut dec)).collect::<Result<Vec<_>, _>>()?;
            FeatureCollection::from_layers(layers, &mut dec)?
        } else {
            mvt_to_feature_collection(&tile)?
        };
        let mut out = BTreeMap::new();
        for f in &all.features {
            let layer = f.properties.get("_layer").and_then(|v| v.as_str()).unwrap_or_default();
            let extent = f.properties.get("_extent").and_then(|v| v.as_f64()).unwrap_or(4096.0);
            let grid = match &f.geometry {
                Geometry::Polygon(_) | Geometry::MultiPolygon(_) => out.entry(layer.to_owned()).or_insert([0; N]),
                _ => continue,
            };
            match &f.geometry {
                Geometry::Polygon(p) => cover(grid, p, extent),
                Geometry::MultiPolygon(ps) => ps.iter().for_each(|p| cover(grid, p, extent)),
                _ => {}
            }
        }
        Ok(out)
    }
}

/// Add the points inside a polygon, by the crossings of each row.
fn cover(grid: &mut Grid, polygon: &Polygon<i32>, extent: f64) {
    let cell = extent / N as f64;
    let mut xs = vec![];
    for (row, bits) in grid.iter_mut().enumerate() {
        let y = (row as f64 + 0.503) * cell;
        xs.clear();
        for ring in std::iter::once(polygon.exterior()).chain(polygon.interiors()) {
            for l in ring.lines() {
                let (a, b) = ((f64::from(l.start.x), f64::from(l.start.y)), (f64::from(l.end.x), f64::from(l.end.y)));
                if (a.1 > y) != (b.1 > y) {
                    xs.push((a.0 + (y - a.1) / (b.1 - a.1) * (b.0 - a.0)) / cell - 0.497);
                }
            }
        }
        xs.sort_by(f64::total_cmp);
        for x in xs.as_chunks::<2>().0 {
            for i in x[0].ceil().max(0.0) as usize..(x[1].ceil().max(0.0) as usize).min(N) {
                *bits |= 1 << i;
            }
        }
    }
}

/// Zoom, column and row of a PMTiles id (Hilbert's order).
fn place(id: u64) -> (u8, u32, u32) {
    let c = pmtiles::TileCoord::from(pmtiles::TileId::new(id).expect("a tile id"));
    (c.z(), c.x(), c.y())
}

fn main() -> Result<()> {
    let mut paths = vec![];
    let (mut layers, mut zooms, mut off, mut list, mut fail) = (vec![], (0u8, 30u8), 3.0f64, 20usize, false);
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        let mut value = || args.next().with_context(|| format!("{a} needs a value"));
        match a.as_str() {
            "--layers" => layers = value()?.split(',').map(str::to_owned).collect(),
            "--min-zoom" => zooms.0 = value()?.parse()?,
            "--max-zoom" => zooms.1 = value()?.parse()?,
            "--off" => off = value()?.parse()?,
            "--list" => list = value()?.parse()?,
            "--fail" => fail = true,
            _ if a.starts_with("--") => bail!("unknown option {a}"),
            _ => paths.push(a),
        }
    }
    let [a, b] = &paths[..] else { bail!("two PMTiles archives are needed") };
    let (a, b) = (Archive::open(Path::new(a))?, Archive::open(Path::new(b))?);

    // The same data in both, once: its first tile, and of how many tiles it is.
    let mut pairs: HashMap<((u64, u32), (u64, u32), u8), (u64, u64)> = HashMap::new();
    let mut only = [BTreeMap::<u8, u64>::new(), BTreeMap::new()];
    for (&id, &ta) in &a.tiles {
        let z = place(id).0;
        if z < zooms.0 || z > zooms.1 {
            continue;
        }
        match b.tiles.get(&id) {
            Some(&tb) => {
                let e = pairs.entry((ta, tb, z)).or_insert((id, 0));
                *e = (e.0.min(id), e.1 + 1);
            }
            None => *only[0].entry(z).or_default() += 1,
        }
    }
    for id in b.tiles.keys().filter(|id| !a.tiles.contains_key(id)) {
        let z = place(*id).0;
        if z >= zooms.0 && z <= zooms.1 {
            *only[1].entry(z).or_default() += 1;
        }
    }
    let found = pairs
        .par_iter()
        .map(|(&(ta, tb, z), &(id, tiles))| -> Result<Vec<(String, u8, u64, u64, f64)>> {
            let (ca, cb) = (a.covered(ta).with_context(|| format!("{:?}", place(id)))?, b.covered(tb).with_context(|| format!("{:?}", place(id)))?);
            let names: std::collections::BTreeSet<&String> = ca.keys().chain(cb.keys()).filter(|l| layers.is_empty() || layers.contains(l)).collect();
            Ok(names
                .into_iter()
                .map(|l| {
                    let none = [0; N];
                    let differ: u32 = ca.get(l).unwrap_or(&none).iter().zip(cb.get(l).unwrap_or(&none)).map(|(p, q)| (p ^ q).count_ones()).sum();
                    (l.clone(), z, id, tiles, 100.0 * f64::from(differ) / (N * N) as f64)
                })
                .collect())
        })
        .collect::<Result<Vec<_>>>()?;

    let mut table: BTreeMap<(String, u8), (u64, u64, f64, f64)> = BTreeMap::new();
    let mut worst = vec![];
    for (layer, z, id, tiles, percent) in found.into_iter().flatten() {
        let t = table.entry((layer.clone(), z)).or_default();
        *t = (t.0 + tiles, t.1 + if percent > off { tiles } else { 0 }, t.2 + percent * tiles as f64, t.3.max(percent));
        if percent > off {
            worst.push((percent, layer, id));
        }
    }
    println!("{:<20} zoom      tiles    off  differ %  worst %", "layer");
    for ((layer, z), (tiles, bad, sum, most)) in &table {
        println!("{layer:<20} {z:>4} {tiles:>10} {bad:>6} {:>9.4} {most:>8.2}", sum / *tiles as f64);
    }
    for (name, only) in ["first", "second"].iter().zip(&only) {
        if !only.is_empty() {
            println!("tiles only the {name} archive has, by zoom: {only:?}");
        }
    }
    worst.sort_by(|p, q| q.0.total_cmp(&p.0).then_with(|| (&p.1, p.2).cmp(&(&q.1, q.2))));
    println!("{} kinds of tiles off by more than {off} %", worst.len());
    for (percent, layer, id) in worst.iter().take(list) {
        let (z, x, y) = place(*id);
        println!("  {percent:6.2} % {layer} {z}/{x}/{y}");
    }
    if fail && !worst.is_empty() {
        std::process::exit(1);
    }
    Ok(())
}
