//! Read an .osm.pbf into features in longitude/latitude.
//!
//! Two passes, each decoding the file's blocks in parallel: the first finds the multipolygon
//! relations that are areas and the ways they use; the second writes node locations to a store on
//! disk and turns ways into tile pieces as it reads them. Kept in memory: the pieces, the ways of
//! those relations and the coastlines (as coordinates), and the properties.

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::time::{Duration, Instant};

use anyhow::{Result, bail};
use osmpbf::{Blob, BlobReader, BlobType, PrimitiveBlock, RelMemberType};
use rayon::prelude::*;

use crate::geom::{Pt, Rect, signed_area};
use crate::nodes::NodeStore;
use crate::spill::Spill;
use crate::schema::{self, Class, Props, Tags};
use crate::tiler::{Piece, pieces_of, project_one};

/// A polygon: exterior ring and holes, closed, in longitude/latitude.
pub type Polygon = (Vec<Pt>, Vec<Vec<Pt>>);

#[derive(Debug, Clone)]
pub enum Geom {
    Point(Pt),
    Line(Vec<Pt>),
    Area(Vec<Polygon>),
}

#[derive(Debug, Clone)]
pub struct Feature {
    pub class: Class,
    pub geom: Geom,
}

#[derive(Debug, Default)]
pub struct Timings {
    pub pass1_relations: Duration,
    pub pass2_read_decode: Duration,
    pub pass2_nodes_extract: Duration,
    pub pass2_nodes_write: Duration,
    pub pass2_ways_cut: Duration,
    pub pass2_ways_spill: Duration,
    pub late_assemble: Duration,
    pub late_cut: Duration,
    pub late_spill: Duration,
}

#[derive(Debug, Default)]
pub struct Stats {
    pub nodes: u64,
    pub ways: u64,
    pub relations: u64,
    pub broken_relations: u64,
    pub coastlines: u64,
    /// Polygons cut at face edges into several faces.
    pub across_faces: u64,
    pub missing_nodes: u64,
    pub features: u64,
    pub timings: Timings,
}

struct Relation {
    class: Class,
    outer: Vec<i64>,
    inner: Vec<i64>,
}

fn tags_of<'a>(it: impl Iterator<Item = (&'a str, &'a str)>) -> Vec<(&'a str, &'a str)> {
    it.collect()
}

/// Blocks decoded at once: each is up to tens of MB once decoded, so this bounds part of the
/// memory of the read.
const BATCH: usize = 64;

/// Decode the PBF's data blocks in parallel and map each with `f`, results in file order.
fn blocks<T: Send>(path: &Path, f: impl Fn(&PrimitiveBlock) -> T + Sync) -> Result<Vec<T>> {
    let mut out = vec![];
    let mut batch: Vec<Blob> = Vec::with_capacity(BATCH);
    let mut reader = BlobReader::from_path(path)?;
    loop {
        let next = reader.next();
        let done = next.is_none();
        if let Some(b) = next {
            let b = b?;
            if matches!(b.get_type(), BlobType::OsmData) {
                batch.push(b);
            }
        }
        if batch.len() == BATCH || (done && !batch.is_empty()) {
            let r: Result<Vec<T>> = batch.par_iter().map(|b| Ok(f(&b.to_primitiveblock()?))).collect();
            out.extend(r?);
            batch.clear();
        }
        if done {
            return Ok(out);
        }
    }
}

/// What one block gives in the second pass.
#[derive(Default)]
struct BlockOut {
    pieces: Vec<Piece>,
    props: Vec<Props>,
    across_faces: u64,
    coastline: Vec<Vec<Pt>>,
    members: Vec<(i64, Vec<Pt>)>,
    ways: u64,
    missing: u64,
}

/// Features to tile pieces, with properties local to the batch of features.
fn cut_features(features: &[Feature], min: u8, max: u8, o: &mut BlockOut) {
    for f in features {
        let id = o.props.len() as u32;
        o.props.push(f.class.props.clone());
        let (ffs, across) = project_one(f, id);
        o.across_faces += across;
        for ff in &ffs {
            o.pieces.extend(pieces_of(ff, min, max));
        }
    }
}

/// Properties of all pieces in one table, without repeats.
#[derive(Default)]
struct Interner {
    table: Vec<Props>,
    ids: HashMap<Props, u32>,
}

impl Interner {
    fn add(&mut self, mut pieces: Vec<Piece>, props: Vec<Props>, out: &mut Spill) -> Result<()> {
        let map: Vec<u32> = props
            .into_iter()
            .map(|p| {
                let n = self.table.len() as u32;
                *self.ids.entry(p.clone()).or_insert_with(|| {
                    self.table.push(p);
                    n
                })
            })
            .collect();
        for (_, f) in pieces.iter_mut() {
            f.props = map[f.props as usize];
        }
        out.add(pieces)
    }
}

/// Read the PBF and cut everything into tile pieces of Norder `min` to `max`, spilled to `out`.
/// Returns the properties the pieces refer to.
///
/// Node locations go to a file in `cache` (see [`NodeStore`]); ways are turned into pieces as
/// they are read, so neither node locations nor way node lists stay in memory.
pub fn read(path: &Path, cache: &Path, min: u8, max: u8, out: &mut Spill) -> Result<(Vec<Props>, Stats)> {
    let mut stats = Stats::default();
    // Pass 1: multipolygon relations that are areas.
    let t_p1 = Instant::now();
    let per_block = blocks(path, |block| {
        let mut rels = vec![];
        let mut n = 0u64;
        for g in block.groups() {
            for r in g.relations() {
                n += 1;
                let t = tags_of(r.tags());
                if Tags::get(t.as_slice(), "type") != Some("multipolygon") {
                    continue;
                }
                let Some(class) = schema::area(t.as_slice()) else { continue };
                let (mut outer, mut inner) = (vec![], vec![]);
                for m in r.members() {
                    if m.member_type == RelMemberType::Way {
                        if m.role().unwrap_or("") == "inner" { inner.push(m.member_id) } else { outer.push(m.member_id) }
                    }
                }
                rels.push(Relation { class, outer, inner });
            }
        }
        (rels, n)
    })?;
    let mut rels: Vec<Relation> = vec![];
    for (r, n) in per_block {
        rels.extend(r);
        stats.relations += n;
    }
    let member_ways: HashSet<i64> = rels.iter().flat_map(|r| r.outer.iter().chain(&r.inner).copied()).collect();
    stats.timings.pass1_relations = t_p1.elapsed();

    // Pass 2: nodes to the store, then ways straight to pieces.
    let mut writer = Some(NodeStore::create(cache)?);
    let mut store: Option<NodeStore> = None;
    let mut interner = Interner::default();
    let mut coastline: Vec<Vec<Pt>> = vec![];
    let mut members: HashMap<i64, Vec<Pt>> = HashMap::new();
    let mut b = Rect { x0: f64::MAX, y0: f64::MAX, x1: f64::MIN, y1: f64::MIN };
    let mut reader = BlobReader::from_path(path)?;
    let mut batch: Vec<Blob> = Vec::with_capacity(BATCH);
    loop {
        let t_rd = Instant::now();
        let next = reader.next();
        let done = next.is_none();
        if let Some(blob) = next {
            let blob = blob?;
            if matches!(blob.get_type(), BlobType::OsmData) {
                batch.push(blob);
            }
        }
        if batch.len() < BATCH && !(done && !batch.is_empty()) {
            stats.timings.pass2_read_decode += t_rd.elapsed();
            if done {
                break;
            }
            continue;
        }
        let decoded: Vec<PrimitiveBlock> = batch.par_iter().map(|b| b.to_primitiveblock()).collect::<std::result::Result<_, _>>()?;
        batch.clear();
        stats.timings.pass2_read_decode += t_rd.elapsed();
        // Nodes: (id, lon, lat) and places, per block in parallel, then appended in order.
        let t_ne = Instant::now();
        let nodes: Vec<(Vec<(i64, i32, i32)>, BlockOut)> = decoded
            .par_iter()
            .map(|block| {
                let mut v = vec![];
                let mut places = vec![];
                for g in block.groups() {
                    for n in g.dense_nodes() {
                        v.push((n.id(), n.decimicro_lon(), n.decimicro_lat()));
                        if n.tags().next().is_some() {
                            if let Some(class) = schema::place(tags_of(n.tags()).as_slice()) {
                                places.push(Feature { class, geom: Geom::Point([n.lon(), n.lat()]) });
                            }
                        }
                    }
                    for n in g.nodes() {
                        v.push((n.id(), n.decimicro_lon(), n.decimicro_lat()));
                        if let Some(class) = schema::place(tags_of(n.tags()).as_slice()) {
                            places.push(Feature { class, geom: Geom::Point([n.lon(), n.lat()]) });
                        }
                    }
                }
                let mut o = BlockOut::default();
                cut_features(&places, min, max, &mut o);
                (v, o)
            })
            .collect();
        stats.timings.pass2_nodes_extract += t_ne.elapsed();
        let t_nw = Instant::now();
        for (v, o) in nodes {
            if v.is_empty() && o.pieces.is_empty() {
                continue;
            }
            let Some(w) = writer.as_mut() else { bail!("nodes after ways: the file is not in the usual order") };
            for &(_, lon, lat) in &v {
                let (x, y) = (lon as f64 * 1e-7, lat as f64 * 1e-7);
                b.x0 = b.x0.min(x);
                b.y0 = b.y0.min(y);
                b.x1 = b.x1.max(x);
                b.y1 = b.y1.max(y);
            }
            stats.nodes += v.len() as u64;
            w.append(&v)?;
            interner.add(o.pieces, o.props, out)?;
        }
        stats.timings.pass2_nodes_write += t_nw.elapsed();
        let has_ways = decoded.iter().any(|blk| blk.groups().any(|g| g.ways().next().is_some()));
        if !has_ways {
            continue;
        }
        if let Some(w) = writer.take() {
            let t_fin = Instant::now();
            store = Some(w.finish()?);
            stats.timings.pass2_nodes_write += t_fin.elapsed();
        }
        let s = store.as_ref().unwrap();
        let coords = |refs: &[i64], missing: &mut u64| -> Option<Vec<Pt>> {
            let r: Option<Vec<Pt>> = refs.iter().map(|&r| s.get(r)).collect();
            if r.is_none() {
                *missing += 1;
            }
            r
        };
        let t_wc = Instant::now();
        let outs: Vec<BlockOut> = decoded
            .par_iter()
            .map(|block| {
                let mut o = BlockOut::default();
                let mut fs = vec![];
                for g in block.groups() {
                    for w in g.ways() {
                        o.ways += 1;
                        let refs: Vec<i64> = w.refs().collect();
                        let member = member_ways.contains(&w.id());
                        let t = tags_of(w.tags());
                        if t.is_empty() && !member {
                            continue;
                        }
                        let coast = Tags::get(t.as_slice(), "natural") == Some("coastline");
                        let closed = refs.len() >= 4 && refs.first() == refs.last();
                        let class = if closed && Tags::get(t.as_slice(), "area") != Some("no") {
                            schema::area(t.as_slice()).map(|c| (c, true))
                        } else {
                            None
                        }
                        .or_else(|| schema::line(t.as_slice()).map(|c| (c, false)));
                        if class.is_none() && !member && !coast {
                            continue;
                        }
                        let Some(pts) = coords(&refs, &mut o.missing) else { continue };
                        if member {
                            o.members.push((w.id(), pts.clone()));
                        }
                        if coast {
                            o.coastline.push(pts.clone());
                        }
                        if let Some((class, is_area)) = class {
                            let geom = if is_area { Geom::Area(vec![(ccw(pts, true), vec![])]) } else { Geom::Line(pts) };
                            fs.push(Feature { class, geom });
                        }
                    }
                }
                cut_features(&fs, min, max, &mut o);
                o
            })
            .collect();
        stats.timings.pass2_ways_cut += t_wc.elapsed();
        let t_ws = Instant::now();
        for o in outs {
            stats.ways += o.ways;
            stats.across_faces += o.across_faces;
            stats.missing_nodes += o.missing;
            coastline.extend(o.coastline);
            members.extend(o.members);
            interner.add(o.pieces, o.props, out)?;
        }
        stats.timings.pass2_ways_spill += t_ws.elapsed();
        if done {
            break;
        }
    }
    if let Some(w) = writer.take() {
        store = Some(w.finish()?);
    }
    drop(store);
    eprintln!(
        "pass 2 done: kept {} relation member ways ({} points), {} coastline ways ({} points) {}",
        members.len(),
        members.values().map(Vec::len).sum::<usize>(),
        coastline.len(),
        coastline.iter().map(Vec::len).sum::<usize>(),
        crate::mem()
    );

    // Relations and earth, from what was kept.
    let t_la = Instant::now();
    let assembled: Vec<Option<Feature>> = rels
        .into_par_iter()
        .map(|r| {
            let rings = |ids: &[i64]| -> Option<Vec<Vec<Pt>>> {
                let parts: Option<Vec<Vec<Pt>>> = ids.iter().map(|id| members.get(id).cloned()).collect();
                assemble(parts?)
            };
            let (Some(outer), Some(inner)) = (rings(&r.outer), rings(&r.inner)) else {
                return None;
            };
            let mut polys: Vec<(Polygon, Rect)> = outer
                .into_iter()
                .map(|o| {
                    let o = ccw(o, true);
                    let bb = ring_bbox(&o);
                    ((o, vec![]), bb)
                })
                .collect();
            for h in inner {
                let p0 = h[0];
                // The hole goes to the outer ring that holds its first point.
                if let Some((p, _)) = polys.iter_mut().find(|((o, _), bb)| p0[0] >= bb.x0 && p0[0] <= bb.x1 && p0[1] >= bb.y0 && p0[1] <= bb.y1 && contains(o, p0)) {
                    p.1.push(ccw(h, false));
                }
            }
            Some(Feature { class: r.class, geom: Geom::Area(polys.into_iter().map(|(p, _)| p).collect()) })
        })
        .collect();
    let mut late = Vec::with_capacity(assembled.len() + 1);
    for f in assembled {
        match f {
            Some(feat) => late.push(feat),
            None => stats.broken_relations += 1,
        }
    }
    drop(members);
    if b.x0 <= b.x1 {
        stats.coastlines = coastline.len() as u64;
        let land = crate::coast::land(coastline, &b);
        late.push(Feature { class: schema::earth(), geom: Geom::Area(land) });
    }
    stats.timings.late_assemble = t_la.elapsed();
    let t_lc = Instant::now();
    let outs: Vec<BlockOut> = late
        .par_chunks(64)
        .map(|fs| {
            let mut o = BlockOut::default();
            cut_features(fs, min, max, &mut o);
            o
        })
        .collect();
    stats.timings.late_cut = t_lc.elapsed();
    let t_ls = Instant::now();
    for o in outs {
        stats.across_faces += o.across_faces;
        interner.add(o.pieces, o.props, out)?;
    }
    stats.timings.late_spill = t_ls.elapsed();
    stats.features = interner.table.len() as u64;
    Ok((interner.table, stats))
}

/// The ring turned counter-clockwise (or clockwise) in longitude/latitude.
fn ccw(mut ring: Vec<Pt>, counter: bool) -> Vec<Pt> {
    if (signed_area(&ring) > 0.0) != counter {
        ring.reverse();
    }
    ring
}

fn ring_bbox(ring: &[Pt]) -> Rect {
    let mut r = Rect { x0: f64::MAX, y0: f64::MAX, x1: f64::MIN, y1: f64::MIN };
    for p in ring {
        r.x0 = r.x0.min(p[0]);
        r.y0 = r.y0.min(p[1]);
        r.x1 = r.x1.max(p[0]);
        r.y1 = r.y1.max(p[1]);
    }
    r
}

/// Join way pieces end to end into closed rings. None if a ring cannot be closed.
pub fn assemble(parts: Vec<Vec<Pt>>) -> Option<Vec<Vec<Pt>>> {
    let key = |p: &Pt| (p[0].to_bits(), p[1].to_bits());
    let mut parts: Vec<Option<Vec<Pt>>> = parts.into_iter().map(Some).collect();
    let mut by_end: HashMap<(u64, u64), Vec<usize>> = HashMap::with_capacity(parts.len() * 2);
    for (i, p) in parts.iter().enumerate() {
        let p = p.as_ref().unwrap();
        if let (Some(a), Some(b)) = (p.first(), p.last()) {
            by_end.entry(key(a)).or_default().push(i);
            let kb = key(b);
            if kb != key(a) {
                by_end.entry(kb).or_default().push(i);
            }
        }
    }
    let mut rings = vec![];
    for i in (0..parts.len()).rev() {
        let Some(mut ring) = parts[i].take() else { continue };
        while ring.first() != ring.last() {
            let end = *ring.last()?;
            let j = by_end
                .get(&key(&end))
                .and_then(|v| v.iter().copied().find(|&j| parts[j].is_some()))?;
            let mut next = parts[j].take().unwrap();
            if next.first() != Some(&end) {
                next.reverse();
            }
            ring.extend_from_slice(&next[1..]);
        }
        if ring.len() >= 4 {
            rings.push(ring);
        }
    }
    Some(rings)
}

/// Join line pieces end to end where they meet: the closed rings, and the chains left open.
pub fn assemble_open(parts: Vec<Vec<Pt>>) -> (Vec<Vec<Pt>>, Vec<Vec<Pt>>) {
    let key = |p: &Pt| (p[0].to_bits(), p[1].to_bits());
    let mut parts: Vec<Option<Vec<Pt>>> = parts.into_iter().filter(|p| p.len() >= 2).map(Some).collect();
    let mut by_start: HashMap<(u64, u64), Vec<usize>> = HashMap::with_capacity(parts.len());
    let mut by_end: HashMap<(u64, u64), Vec<usize>> = HashMap::with_capacity(parts.len());
    for (i, p) in parts.iter().enumerate() {
        let p = p.as_ref().unwrap();
        by_start.entry(key(&p[0])).or_default().push(i);
        by_end.entry(key(p.last().unwrap())).or_default().push(i);
    }
    let (mut closed, mut open) = (vec![], vec![]);
    for i in 0..parts.len() {
        let Some(mut chain) = parts[i].take() else { continue };
        // Extend forwards.
        loop {
            if chain.first() == chain.last() && chain.len() >= 4 {
                break;
            }
            let end = key(chain.last().unwrap());
            let Some(j) = by_start.get(&end).and_then(|v| v.iter().copied().find(|&j| parts[j].is_some())) else { break };
            let next = parts[j].take().unwrap();
            chain.extend_from_slice(&next[1..]);
        }
        if chain.first() == chain.last() && chain.len() >= 4 {
            closed.push(chain);
            continue;
        }
        // Extend backwards: a piece that ends where this one starts.
        loop {
            let start = key(&chain[0]);
            let Some(j) = by_end.get(&start).and_then(|v| v.iter().copied().find(|&j| parts[j].is_some())) else { break };
            let mut prev = parts[j].take().unwrap();
            prev.extend_from_slice(&chain[1..]);
            chain = prev;
            if chain.first() == chain.last() {
                break;
            }
        }
        if chain.first() == chain.last() && chain.len() >= 4 { closed.push(chain) } else { open.push(chain) }
    }
    (closed, open)
}

/// Even-odd point in ring.
pub fn contains(ring: &[Pt], p: Pt) -> bool {
    let mut inside = false;
    for w in ring.windows(2) {
        let (a, b) = (w[0], w[1]);
        if (a[1] > p[1]) != (b[1] > p[1]) && p[0] < a[0] + (p[1] - a[1]) / (b[1] - a[1]) * (b[0] - a[0]) {
            inside = !inside;
        }
    }
    inside
}
