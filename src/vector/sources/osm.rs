//! Read an .osm.pbf into features in longitude/latitude.
//!
//! Two passes, each decoding the file's blocks in parallel: the first finds the multipolygon
//! relations that are areas and the ways they use; the second writes node locations to a store on
//! disk and turns ways into tile pieces as it reads them. Kept in memory: the pieces, the ways of
//! those relations and the coastlines (as coordinates), and the properties.

use std::collections::HashSet;
use std::path::Path;
use std::time::{Duration, Instant};

use anyhow::{Result, bail};
use osmpbf::{Blob, BlobReader, BlobType, ByteOffset, PrimitiveBlock, RelMemberType};
use rayon::prelude::*;

pub use crate::vector::geom::{Feature, Geom, Polygon, assemble, assemble_open, contains};
use crate::vector::geom::{Pt, Rect, signed_area};
use crate::members::{CoastStore, MemberStore};
use crate::nodes::NodeStore;
use crate::spill::Spill;
use crate::schema::{self, Class, Props, PropsInterner, PropsTable, Tags};
use crate::tiler::{Piece, pieces_of, project_one_with};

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
    /// Opening the node, coastline and member stores before pass 2.
    pub pass2_setup: Duration,
    /// Freeing each batch's decoded blocks and node lists at the end of a pass-2 step.
    pub pass2_free: Duration,
    /// After pass 2: closing the node store and writing the member ways' index.
    pub pass2_finish: Duration,
    /// Freeing the relations and member ways after they are cut.
    pub late_free: Duration,
    /// Turning the interned properties into the table the tiles refer to.
    pub props_table: Duration,
}

#[derive(Debug, Default)]
pub struct Stats {
    pub nodes: u64,
    pub ways: u64,
    pub relations: u64,
    pub broken_relations: u64,
    pub coastlines: u64,
    /// Ends of coastlines left inside the box of land (after joining small gaps): taken out to its
    /// edge, which can be wrong. Extract with bounds (`osmium extract --set-bounds`) to cut away
    /// coastlines from beyond the extract's area.
    pub coast_ends_inside: u64,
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

/// Locate the first `OsmData` block that contains relations via binary search over `OsmData` blob
/// offsets (scanning headers without reading or decompressing blob payloads).
///
/// Standard OSM PBF files store elements in `nodes -> ways -> relations` order, so skipping all
/// node and way blocks avoids decompressing >95% of a planet PBF during Pass 1.
/// Returns `Ok(None)` when the file has no relation blocks at all.
pub fn find_first_relation_offset(path: &Path) -> Result<Option<ByteOffset>> {
    let mut reader = BlobReader::seekable_from_path(path)?;
    let mut offsets: Vec<ByteOffset> = vec![];
    while let Some(res) = reader.next_header_skip_blob() {
        let (header, off) = res?;
        if matches!(header.blob_type(), BlobType::OsmData) {
            if let Some(off) = off {
                offsets.push(off);
            }
        }
    }
    if offsets.is_empty() {
        return Ok(None);
    }
    let has_rels = |r: &mut BlobReader<std::io::BufReader<std::fs::File>>, off: ByteOffset| -> Result<bool> {
        let blob = r.blob_from_offset(off)?;
        let blk = blob.to_primitiveblock()?;
        Ok(blk.groups().any(|g| g.relations().next().is_some()))
    };
    // If the first block already has relations, scan from the beginning.
    if has_rels(&mut reader, offsets[0])? {
        return Ok(Some(offsets[0]));
    }
    // Standard PBF order puts relations at the tail. If the last block has no relations, fall back
    // to scanning from 0 only for tiny files; for large standard files there are no relations.
    if !has_rels(&mut reader, *offsets.last().unwrap())? {
        if offsets.len() <= 64 {
            return Ok(Some(offsets[0]));
        }
        return Ok(None);
    }
    let (mut lo, mut hi) = (0usize, offsets.len() - 1);
    while lo < hi {
        let mid = lo + (hi - lo) / 2;
        if has_rels(&mut reader, offsets[mid])? {
            hi = mid;
        } else {
            lo = mid + 1;
        }
    }
    Ok(Some(offsets[lo]))
}

/// Decode `OsmData` blocks from `start` onwards in parallel and map each with `f`, in file order.
fn blocks_from<T: Send>(path: &Path, start: ByteOffset, f: impl Fn(&PrimitiveBlock) -> T + Sync) -> Result<Vec<T>> {
    let mut out = vec![];
    let mut batch: Vec<Blob> = Vec::with_capacity(BATCH);
    let mut reader = BlobReader::seekable_from_path(path)?;
    reader.seek(start)?;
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
    coastline: Vec<Vec<[i32; 2]>>,
    members: Vec<(i64, Vec<[i32; 2]>)>,
    ways: u64,
    missing: u64,
}

/// Features to tile pieces, with properties local to the batch of features.
fn cut_features(proj: &dyn crate::core::projection::TileProjection, features: &[Feature], min: u8, max: u8, o: &mut BlockOut) {
    for f in features {
        let id = o.props.len() as u32;
        o.props.push(f.class.props.clone());
        let (ffs, across) = project_one_with(proj, f, id);
        o.across_faces += across;
        for ff in &ffs {
            o.pieces.extend(pieces_of(ff, min, max));
        }
    }
}

/// Intern batch-local properties into a compact [`PropsInterner`] and spill pieces.
fn intern_and_spill(interner: &mut PropsInterner, mut pieces: Vec<Piece>, props: Vec<Props>, out: &mut Spill) -> Result<()> {
    let map: Vec<u32> = props.iter().map(|p| interner.intern(p)).collect();
    for (_, f) in pieces.iter_mut() {
        f.props = map[f.props as usize];
    }
    out.add(pieces)
}

/// Read the PBF and cut everything into tile pieces of Norder `min` to `max`, spilled to `out`.
/// Returns the properties the pieces refer to.
///
/// Node locations go to a file in `cache` (see [`NodeStore`]); ways are turned into pieces as
/// they are read, so neither node locations nor way node lists stay in memory.
pub fn read(path: &Path, cache: &Path, min: u8, max: u8, out: &mut Spill) -> Result<(PropsTable, Stats)> {
    read_with(&crate::core::projection::Healpix, path, cache, min, max, out)
}

/// [`read`] in the given tile projection.
pub fn read_with(proj: &dyn crate::core::projection::TileProjection, path: &Path, cache: &Path, min: u8, max: u8, out: &mut Spill) -> Result<(PropsTable, Stats)> {
    let mut stats = Stats::default();
    // Pass 1: multipolygon relations that are areas (seek straight to relation blocks).
    let t_p1 = Instant::now();
    let per_block = match find_first_relation_offset(path)? {
        Some(start) => blocks_from(path, start, |block| {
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
        })?,
        None => vec![],
    };
    let mut rels: Vec<Relation> = vec![];
    for (r, n) in per_block {
        rels.extend(r);
        stats.relations += n;
    }
    let member_ways: HashSet<i64> = rels.iter().flat_map(|r| r.outer.iter().chain(&r.inner).copied()).collect();
    stats.timings.pass1_relations = t_p1.elapsed();
    eprintln!(
        "pass 1 done: {} relations ({} multipolygons, {} member ways) in {:.2?} {}",
        stats.relations,
        rels.len(),
        member_ways.len(),
        stats.timings.pass1_relations,
        crate::mem()
    );

    // Pass 2: nodes to the store, then ways straight to pieces.
    let t_setup = Instant::now();
    let mut writer = Some(NodeStore::create(cache)?);
    let mut store: Option<NodeStore> = None;
    let mut interner = PropsInterner::default();
    let mut coast_writer = CoastStore::create(cache)?;
    let mut member_writer = MemberStore::create(cache)?;
    let mut b = Rect { x0: f64::MAX, y0: f64::MAX, x1: f64::MIN, y1: f64::MIN };
    let mut reader = BlobReader::from_path(path)?;
    stats.timings.pass2_setup = t_setup.elapsed();
    let mut batch: Vec<Blob> = Vec::with_capacity(BATCH);
    let mut last_log = Instant::now();
    const LOG_EVERY: Duration = Duration::from_secs(30);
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
                cut_features(proj, &places, min, max, &mut o);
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
            intern_and_spill(&mut interner, o.pieces, o.props, out)?;
        }
        stats.timings.pass2_nodes_write += t_nw.elapsed();
        let has_ways = decoded.iter().any(|blk| blk.groups().any(|g| g.ways().next().is_some()));
        if !has_ways {
            let t_free = Instant::now();
            drop(decoded);
            stats.timings.pass2_free += t_free.elapsed();
            continue;
        }
        if let Some(w) = writer.take() {
            let t_fin = Instant::now();
            store = Some(w.finish()?);
            stats.timings.pass2_nodes_write += t_fin.elapsed();
            eprintln!(
                "pass 2 nodes done: {} nodes (read {:.2?}, extract {:.2?}, write {:.2?}) {}",
                stats.nodes,
                stats.timings.pass2_read_decode,
                stats.timings.pass2_nodes_extract,
                stats.timings.pass2_nodes_write,
                crate::mem()
            );
            last_log = Instant::now();
        }
        let s = store.as_ref().unwrap();
        let raw_coords = |refs: &[i64], missing: &mut u64| -> Option<Vec<[i32; 2]>> {
            let r: Option<Vec<[i32; 2]>> = refs.iter().map(|&r| s.get_raw(r)).collect();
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
                        let Some(raw) = raw_coords(&refs, &mut o.missing) else { continue };
                        if let Some((class, is_area)) = class {
                            let pts: Vec<Pt> = raw.iter().map(|&[lon, lat]| [lon as f64 * 1e-7, lat as f64 * 1e-7]).collect();
                            let geom = if is_area { Geom::Area(vec![(ccw(pts, true), vec![])]) } else { Geom::Line(pts) };
                            fs.push(Feature { class, geom });
                        }
                        if member && coast {
                            o.members.push((w.id(), raw.clone()));
                            o.coastline.push(raw);
                        } else if member {
                            o.members.push((w.id(), raw));
                        } else if coast {
                            o.coastline.push(raw);
                        }
                    }
                }
                cut_features(proj, &fs, min, max, &mut o);
                o
            })
            .collect();
        stats.timings.pass2_ways_cut += t_wc.elapsed();
        let t_ws = Instant::now();
        for o in outs {
            stats.ways += o.ways;
            stats.across_faces += o.across_faces;
            stats.missing_nodes += o.missing;
            for c in o.coastline {
                coast_writer.append(&c)?;
            }
            for (id, pts) in o.members {
                member_writer.append(id, &pts)?;
            }
            intern_and_spill(&mut interner, o.pieces, o.props, out)?;
        }
        stats.timings.pass2_ways_spill += t_ws.elapsed();
        let t_free = Instant::now();
        drop(decoded);
        stats.timings.pass2_free += t_free.elapsed();
        if last_log.elapsed() >= LOG_EVERY {
            eprintln!(
                "pass 2 progress: {} ways, {} pieces ({} MB spilled), {} member ways ({} pts), {} coastlines ({} pts), {} props {}",
                stats.ways,
                out.pieces,
                out.bytes >> 20,
                member_writer.len(),
                member_writer.points(),
                coast_writer.len(),
                coast_writer.points(),
                interner.len(),
                crate::mem()
            );
            last_log = Instant::now();
        }
        if done {
            break;
        }
    }
    let t_pf = Instant::now();
    if let Some(w) = writer.take() {
        store = Some(w.finish()?);
    }
    drop(store);
    let members = member_writer.finish()?;
    stats.timings.pass2_finish = t_pf.elapsed();
    eprintln!(
        "pass 2 done: kept {} relation member ways ({} points), {} coastline ways ({} points) {}",
        members.len(),
        members.points(),
        coast_writer.len(),
        coast_writer.points(),
        crate::mem()
    );

    // Relations, in bounded chunks so assembled geometries do not accumulate in RAM on planet builds.
    const REL_CHUNK: usize = 4096;
    for chunk in rels.chunks(REL_CHUNK) {
        let t_la = Instant::now();
        let assembled: Vec<Option<Feature>> = chunk
            .par_iter()
            .map(|r| {
                let rings = |ids: &[i64]| -> Option<Vec<Vec<Pt>>> {
                    let parts: Option<Vec<Vec<Pt>>> = ids.iter().map(|&id| members.get(id)).collect();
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
                Some(Feature { class: r.class.clone(), geom: Geom::Area(polys.into_iter().map(|(p, _)| p).collect()) })
            })
            .collect();
        let mut batch_feats = Vec::with_capacity(assembled.len());
        for f in assembled {
            match f {
                Some(feat) => batch_feats.push(feat),
                None => stats.broken_relations += 1,
            }
        }
        stats.timings.late_assemble += t_la.elapsed();

        let t_lc = Instant::now();
        let outs: Vec<BlockOut> = batch_feats
            .par_chunks(64)
            .map(|fs| {
                let mut o = BlockOut::default();
                cut_features(proj, fs, min, max, &mut o);
                o
            })
            .collect();
        stats.timings.late_cut += t_lc.elapsed();

        let t_ls = Instant::now();
        for o in outs {
            stats.across_faces += o.across_faces;
            intern_and_spill(&mut interner, o.pieces, o.props, out)?;
        }
        stats.timings.late_spill += t_ls.elapsed();
    }
    let t_lf = Instant::now();
    drop(rels);
    drop(members);
    stats.timings.late_free = t_lf.elapsed();

    // Land is made in the extract's bounds when the header has them: coastlines beyond are cut
    // away. Else in the box of the data.
    let t_la = Instant::now();
    if let Some(h) = header_bounds(path)? {
        b = h;
    }
    let earth_feat = if b.x0 <= b.x1 {
        let coastline = coast_writer.read_all()?;
        stats.coastlines = coastline.len() as u64;
        let (land, inside) = crate::coast::land_counted(coastline, &b, crate::coast::GAP);
        stats.coast_ends_inside = inside as u64;
        Some(Feature { class: schema::earth(), geom: Geom::Area(land) })
    } else {
        None
    };
    stats.timings.late_assemble += t_la.elapsed();
    if let Some(earth) = earth_feat {
        let t_lc = Instant::now();
        let mut o = BlockOut::default();
        cut_features(proj, &[earth], min, max, &mut o);
        stats.timings.late_cut += t_lc.elapsed();
        let t_ls = Instant::now();
        stats.across_faces += o.across_faces;
        intern_and_spill(&mut interner, o.pieces, o.props, out)?;
        stats.timings.late_spill += t_ls.elapsed();
    }
    let t_pt = Instant::now();
    let table = interner.into_table();
    stats.timings.props_table = t_pt.elapsed();
    stats.features = table.len() as u64;
    Ok((table, stats))
}

/// The ring turned counter-clockwise (or clockwise) in longitude/latitude.
fn ccw(mut ring: Vec<Pt>, counter: bool) -> Vec<Pt> {
    if (signed_area(&ring) > 0.0) != counter {
        ring.reverse();
    }
    ring
}

/// The bounds in the file's header (an extract's area, as `osmium extract --set-bounds` and
/// Geofabrik write it), if it has them.
pub fn header_bounds(path: &Path) -> Result<Option<Rect>> {
    for blob in BlobReader::from_path(path)? {
        let blob = blob?;
        if matches!(blob.get_type(), BlobType::OsmHeader) {
            return Ok(blob.to_headerblock()?.bbox().map(|b| Rect { x0: b.left, y0: b.bottom, x1: b.right, y1: b.top }));
        }
    }
    Ok(None)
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
