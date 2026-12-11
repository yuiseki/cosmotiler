//! Read an .osm.pbf into features in longitude/latitude.
//!
//! Two passes: the first finds the multipolygon relations that are areas and the ways they use,
//! the second reads nodes and ways and builds lines, areas and places. Node locations are kept in
//! memory, which is fine for a region; a planet will need a store of its own.

use std::collections::{HashMap, HashSet};
use std::path::Path;

use anyhow::Result;
use osmpbf::{Element, ElementReader, RelMemberType};

use crate::geom::{Pt, Rect, signed_area};
use crate::schema::{self, Class, Tags};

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
pub struct Stats {
    pub nodes: u64,
    pub ways: u64,
    pub relations: u64,
    pub broken_relations: u64,
    pub coastlines: u64,
}

struct Relation {
    class: Class,
    outer: Vec<i64>,
    inner: Vec<i64>,
}

fn tags_of<'a>(it: impl Iterator<Item = (&'a str, &'a str)>) -> Vec<(&'a str, &'a str)> {
    it.collect()
}

pub fn read(path: &Path) -> Result<(Vec<Feature>, Stats)> {
    let mut stats = Stats::default();
    // Pass 1: multipolygon relations that are areas.
    let mut rels: Vec<Relation> = vec![];
    ElementReader::from_path(path)?.for_each(|e| {
        if let Element::Relation(r) = e {
            stats.relations += 1;
            let t = tags_of(r.tags());
            if Tags::get(t.as_slice(), "type") != Some("multipolygon") {
                return;
            }
            let Some(class) = schema::area(t.as_slice()) else { return };
            let (mut outer, mut inner) = (vec![], vec![]);
            for m in r.members() {
                if m.member_type == RelMemberType::Way {
                    if m.role().unwrap_or("") == "inner" { inner.push(m.member_id) } else { outer.push(m.member_id) }
                }
            }
            rels.push(Relation { class, outer, inner });
        }
    })?;
    let member_ways: HashSet<i64> = rels.iter().flat_map(|r| r.outer.iter().chain(&r.inner).copied()).collect();

    // Pass 2: nodes, ways.
    let mut nodes: HashMap<i64, Pt> = HashMap::new();
    let mut way_refs: HashMap<i64, Vec<i64>> = HashMap::new();
    let mut features = vec![];
    let mut node = |id: i64, lon: f64, lat: f64, t: Vec<(&str, &str)>, features: &mut Vec<Feature>| {
        nodes.insert(id, [lon, lat]);
        if !t.is_empty() {
            if let Some(class) = schema::place(t.as_slice()) {
                features.push(Feature { class, geom: Geom::Point([lon, lat]) });
            }
        }
    };
    let mut ways: Vec<(Class, Vec<i64>, bool)> = vec![];
    let mut coastline: Vec<Vec<i64>> = vec![];
    ElementReader::from_path(path)?.for_each(|e| match e {
        Element::Node(n) => {
            stats.nodes += 1;
            node(n.id(), n.lon(), n.lat(), tags_of(n.tags()), &mut features);
        }
        Element::DenseNode(n) => {
            stats.nodes += 1;
            node(n.id(), n.lon(), n.lat(), tags_of(n.tags()), &mut features);
        }
        Element::Way(w) => {
            stats.ways += 1;
            let refs: Vec<i64> = w.refs().collect();
            if member_ways.contains(&w.id()) {
                way_refs.insert(w.id(), refs.clone());
            }
            let t = tags_of(w.tags());
            if Tags::get(t.as_slice(), "natural") == Some("coastline") {
                coastline.push(refs.clone());
            }
            let closed = refs.len() >= 4 && refs.first() == refs.last();
            if closed && Tags::get(t.as_slice(), "area") != Some("no") {
                if let Some(c) = schema::area(t.as_slice()) {
                    ways.push((c, refs, true));
                    return;
                }
            }
            if let Some(c) = schema::line(t.as_slice()) {
                ways.push((c, refs, false));
            }
        }
        Element::Relation(_) => {}
    })?;
    let coords = |refs: &[i64]| -> Option<Vec<Pt>> { refs.iter().map(|r| nodes.get(r).copied()).collect() };
    // Earth: land from the coastlines, closed along the data's bounding box.
    let mut b = Rect { x0: f64::MAX, y0: f64::MAX, x1: f64::MIN, y1: f64::MIN };
    for p in nodes.values() {
        b.x0 = b.x0.min(p[0]);
        b.y0 = b.y0.min(p[1]);
        b.x1 = b.x1.max(p[0]);
        b.y1 = b.y1.max(p[1]);
    }
    if b.x0 <= b.x1 {
        let chains: Vec<Vec<Pt>> = coastline.iter().filter_map(|w| coords(w)).collect();
        stats.coastlines = chains.len() as u64;
        let land = crate::coast::land(chains, &b);
        features.push(Feature { class: schema::earth(), geom: Geom::Area(land) });
    }
    for (class, refs, is_area) in ways {
        let Some(pts) = coords(&refs) else { continue };
        let geom = if is_area { Geom::Area(vec![(ccw(pts, true), vec![])]) } else { Geom::Line(pts) };
        features.push(Feature { class, geom });
    }
    for r in rels {
        let rings = |ids: &[i64]| -> Option<Vec<Vec<Pt>>> {
            let parts: Option<Vec<Vec<Pt>>> = ids.iter().map(|id| way_refs.get(id).and_then(|w| coords(w))).collect();
            assemble(parts?)
        };
        let (Some(outer), Some(inner)) = (rings(&r.outer), rings(&r.inner)) else {
            stats.broken_relations += 1;
            continue;
        };
        let mut polys: Vec<Polygon> = outer.into_iter().map(|o| (ccw(o, true), vec![])).collect();
        for h in inner {
            // The hole goes to the outer ring that holds its first point.
            if let Some(p) = polys.iter_mut().find(|(o, _)| contains(o, h[0])) {
                p.1.push(ccw(h, false));
            }
        }
        features.push(Feature { class: r.class, geom: Geom::Area(polys) });
    }
    Ok((features, stats))
}

/// The ring turned counter-clockwise (or clockwise) in longitude/latitude.
fn ccw(mut ring: Vec<Pt>, counter: bool) -> Vec<Pt> {
    if (signed_area(&ring) > 0.0) != counter {
        ring.reverse();
    }
    ring
}

/// Join way pieces end to end into closed rings. None if a ring cannot be closed.
pub fn assemble(mut parts: Vec<Vec<Pt>>) -> Option<Vec<Vec<Pt>>> {
    let mut rings = vec![];
    while let Some(mut ring) = parts.pop() {
        while ring.first() != ring.last() {
            let end = *ring.last()?;
            let i = parts.iter().position(|p| p.first() == Some(&end) || p.last() == Some(&end))?;
            let mut next = parts.swap_remove(i);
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
    use std::collections::HashMap;
    let key = |p: &Pt| (p[0].to_bits(), p[1].to_bits());
    let mut parts: Vec<Option<Vec<Pt>>> = parts.into_iter().filter(|p| p.len() >= 2).map(Some).collect();
    let mut by_start: HashMap<(u64, u64), Vec<usize>> = HashMap::new();
    for (i, p) in parts.iter().enumerate() {
        by_start.entry(key(&p.as_ref().unwrap()[0])).or_default().push(i);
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
            let start = chain[0];
            let Some(j) = (0..parts.len()).find(|&j| parts[j].as_ref().is_some_and(|p| *p.last().unwrap() == start)) else { break };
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
