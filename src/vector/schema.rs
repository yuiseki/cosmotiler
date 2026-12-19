//! Which OpenStreetMap objects go into which layer, with which properties, from which Norder.
//!
//! Modelled on what the published osm-world-base-mlt bundle holds (layers earth, landuse, water,
//! roads, places; properties kind, kind_detail, name, ref, layer, is_bridge, is_tunnel), surveyed
//! from its tiles. The Norder at which a kind appears is a first guess to be compared.

/// Layers, in the order they are written into a tile.
pub const LAYERS: [&str; 5] = ["earth", "landuse", "water", "roads", "places"];
pub const EARTH: u8 = 0;
pub const LANDUSE: u8 = 1;
pub const WATER: u8 = 2;
pub const ROADS: u8 = 3;
pub const PLACES: u8 = 4;

/// Properties of a feature.
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash)]
pub struct Props {
    pub kind: String,
    pub kind_detail: Option<String>,
    pub name: Option<String>,
    /// Norder from which the name is written.
    pub name_min: u8,
    pub r#ref: Option<String>,
    pub layer: Option<i32>,
    pub is_bridge: bool,
    pub is_tunnel: bool,
}

impl Props {
    /// The properties written at Norder k: name and ref only from `name_min`.
    pub fn at(&self, k: u8) -> Props {
        let mut p = self.clone();
        if k < self.name_min {
            p.name = None;
            p.r#ref = None;
        }
        p.name_min = 0;
        p
    }
}

/// What a feature is: its layer, properties and Norder range (`max` [`u8::MAX`]: to the run's
/// highest).
#[derive(Debug, Clone, PartialEq)]
pub struct Class {
    pub layer: u8,
    pub props: Props,
    pub min: u8,
    pub max: u8,
}

/// Tag lookup over a way's or node's tags.
pub trait Tags {
    fn get(&self, key: &str) -> Option<&str>;
}

impl Tags for [(&str, &str)] {
    fn get(&self, key: &str) -> Option<&str> {
        self.iter().find(|(k, _)| *k == key).map(|(_, v)| *v)
    }
}

fn base(t: &(impl Tags + ?Sized), kind: &str, detail: Option<&str>, name_min: u8) -> Props {
    Props {
        kind: kind.to_string(),
        kind_detail: detail.map(str::to_string),
        name: t.get("name").map(str::to_string),
        name_min,
        ..Default::default()
    }
}

/// A way that is a line (open, or closed but not an area).
pub fn line(t: &(impl Tags + ?Sized)) -> Option<Class> {
    if let Some(h) = t.get("highway") {
        let (kind, min) = match h {
            "motorway" | "trunk" => ("highway", 4),
            "motorway_link" | "trunk_link" => ("highway", 7),
            "primary" => ("major_road", 6),
            "secondary" => ("major_road", 7),
            "tertiary" => ("major_road", 8),
            "primary_link" | "secondary_link" | "tertiary_link" => ("major_road", 8),
            "residential" | "unclassified" | "road" | "living_street" => ("minor_road", 10),
            "service" => ("minor_road", 11),
            "pedestrian" | "footway" | "path" | "cycleway" | "steps" | "track" | "bridleway" => ("path", 11),
            _ => return None,
        };
        return Some(road(t, kind, h, min));
    }
    if let Some(r) = t.get("railway") {
        let min = match r {
            "rail" => 6,
            "light_rail" | "subway" | "narrow_gauge" | "monorail" | "tram" => 9,
            _ => return None,
        };
        return Some(road(t, "rail", r, min));
    }
    if let Some(w) = t.get("waterway") {
        let (kind, min) = match w {
            "river" => ("river", 7),
            "canal" => ("canal", 9),
            "stream" | "drain" | "ditch" => ("stream", 11),
            _ => return None,
        };
        return Some(Class { layer: WATER, props: base(t, kind, Some(w), 9), min, max: u8::MAX });
    }
    None
}

fn road(t: &(impl Tags + ?Sized), kind: &str, detail: &str, min: u8) -> Class {
    let mut p = base(t, kind, Some(detail), 9);
    p.r#ref = t.get("ref").map(str::to_string);
    p.layer = t.get("layer").and_then(|v| v.trim().parse().ok()).filter(|v| *v != 0);
    p.is_bridge = t.get("bridge").is_some_and(|v| v != "no");
    p.is_tunnel = t.get("tunnel").is_some_and(|v| v != "no");
    Class { layer: ROADS, props: p, min, max: u8::MAX }
}

/// A closed way or a multipolygon relation that is an area.
pub fn area(t: &(impl Tags + ?Sized)) -> Option<Class> {
    if t.get("natural") == Some("water") || t.get("waterway") == Some("riverbank") || t.get("landuse") == Some("reservoir") || t.get("landuse") == Some("basin") {
        let detail = t.get("water").or(t.get("landuse")).unwrap_or("lake");
        return Some(Class { layer: WATER, props: base(t, "water", Some(detail), 9), min: 4, max: u8::MAX });
    }
    if t.get("natural") == Some("bay") {
        return Some(Class { layer: WATER, props: base(t, "water", Some("bay"), 9), min: 4, max: u8::MAX });
    }
    let landuse = t.get("landuse").or_else(|| match t.get("natural") {
        Some(v @ ("wood" | "scrub" | "grassland" | "wetland" | "heath" | "sand" | "beach" | "glacier" | "bare_rock")) => Some(v),
        _ => None,
    });
    if let Some(l) = landuse {
        return Some(Class { layer: LANDUSE, props: base(t, l, None, 12), min: 6, max: 10 });
    }
    None
}

/// A node that is a place.
pub fn place(t: &(impl Tags + ?Sized)) -> Option<Class> {
    let p = t.get("place")?;
    let min = match p {
        "country" => 4,
        "state" => 5,
        "city" => 5,
        "town" => 7,
        "village" | "suburb" => 9,
        "hamlet" | "neighbourhood" | "quarter" | "locality" | "island" | "islet" => 10,
        _ => return None,
    };
    t.get("name")?;
    Some(Class { layer: PLACES, props: base(t, "locality", Some(p), 0), min, max: u8::MAX })
}

/// Land, made from the coastlines (Norder 4 to 9, as in the published bundle).
pub fn earth() -> Class {
    Class { layer: EARTH, props: Props { kind: "earth".into(), name_min: 99, ..Default::default() }, min: 4, max: 9 }
}

const FLAG_HAS_NAME: u8 = 1 << 0;
const FLAG_HAS_REF: u8 = 1 << 1;
const FLAG_HAS_LAYER: u8 = 1 << 2;
const FLAG_IS_BRIDGE: u8 = 1 << 3;
const FLAG_IS_TUNNEL: u8 = 1 << 4;
const NONE_STR: u32 = u32::MAX;
const EMPTY_SLOT: u32 = u32::MAX;

#[derive(Clone, Copy)]
struct CompactProps {
    str_off: u64,
    name_len: u32,
    ref_len: u32,
    kind: u32,
    kind_detail: u32,
    layer: i32,
    name_min: u8,
    flags: u8,
}

/// Compact read-only table of deduplicated [`Props`]: stores `kind`/`kind_detail` via small string
/// interning and packs all `name`/`ref` UTF-8 bytes into one contiguous buffer, avoiding per-string
/// heap allocations.
#[derive(Default)]
pub struct PropsTable {
    entries: Vec<CompactProps>,
    small_strs: Vec<Box<str>>,
    strings: Vec<u8>,
}

impl PropsTable {
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn name_min(&self, id: u32) -> u8 {
        self.entries[id as usize].name_min
    }

    fn kind_str(&self, e: &CompactProps) -> &str {
        &self.small_strs[e.kind as usize]
    }

    fn detail_str(&self, e: &CompactProps) -> Option<&str> {
        if e.kind_detail == NONE_STR { None } else { Some(&self.small_strs[e.kind_detail as usize]) }
    }

    fn name_str(&self, e: &CompactProps) -> Option<&str> {
        if e.flags & FLAG_HAS_NAME == 0 {
            return None;
        }
        let s = e.str_off as usize;
        let bytes = &self.strings[s..s + e.name_len as usize];
        // Safety: only valid UTF-8 from `&str` is pushed into `self.strings`.
        Some(unsafe { std::str::from_utf8_unchecked(bytes) })
    }

    fn ref_str(&self, e: &CompactProps) -> Option<&str> {
        if e.flags & FLAG_HAS_REF == 0 {
            return None;
        }
        let s = e.str_off as usize + e.name_len as usize;
        let bytes = &self.strings[s..s + e.ref_len as usize];
        // Safety: only valid UTF-8 from `&str` is pushed into `self.strings`.
        Some(unsafe { std::str::from_utf8_unchecked(bytes) })
    }

    pub fn get(&self, id: u32) -> Props {
        let e = &self.entries[id as usize];
        Props {
            kind: self.kind_str(e).to_string(),
            kind_detail: self.detail_str(e).map(str::to_string),
            name: self.name_str(e).map(str::to_string),
            name_min: e.name_min,
            r#ref: self.ref_str(e).map(str::to_string),
            layer: if e.flags & FLAG_HAS_LAYER != 0 { Some(e.layer) } else { None },
            is_bridge: e.flags & FLAG_IS_BRIDGE != 0,
            is_tunnel: e.flags & FLAG_IS_TUNNEL != 0,
        }
    }

    /// The properties written at Norder `k`: skips allocating `name`/`ref` when `k < name_min`.
    pub fn at(&self, id: u32, k: u8) -> Props {
        let e = &self.entries[id as usize];
        let named = k >= e.name_min;
        Props {
            kind: self.kind_str(e).to_string(),
            kind_detail: self.detail_str(e).map(str::to_string),
            name: if named { self.name_str(e).map(str::to_string) } else { None },
            name_min: 0,
            r#ref: if named { self.ref_str(e).map(str::to_string) } else { None },
            layer: if e.flags & FLAG_HAS_LAYER != 0 { Some(e.layer) } else { None },
            is_bridge: e.flags & FLAG_IS_BRIDGE != 0,
            is_tunnel: e.flags & FLAG_IS_TUNNEL != 0,
        }
    }

    fn eq_props(&self, idx: u32, p: &Props) -> bool {
        let e = &self.entries[idx as usize];
        e.name_min == p.name_min
            && ((e.flags & FLAG_IS_BRIDGE != 0) == p.is_bridge)
            && ((e.flags & FLAG_IS_TUNNEL != 0) == p.is_tunnel)
            && ((if e.flags & FLAG_HAS_LAYER != 0 { Some(e.layer) } else { None }) == p.layer)
            && self.kind_str(e) == p.kind.as_str()
            && self.detail_str(e) == p.kind_detail.as_deref()
            && self.name_str(e) == p.name.as_deref()
            && self.ref_str(e) == p.r#ref.as_deref()
    }

    fn hash_entry(&self, idx: u32) -> u64 {
        let e = &self.entries[idx as usize];
        hash_parts(
            self.kind_str(e),
            self.detail_str(e),
            self.name_str(e),
            self.ref_str(e),
            if e.flags & FLAG_HAS_LAYER != 0 { Some(e.layer) } else { None },
            e.name_min,
            e.flags & FLAG_IS_BRIDGE != 0,
            e.flags & FLAG_IS_TUNNEL != 0,
        )
    }
}

/// Read-only lookup trait so `tiler::group` works with both `&[Props]` and `&PropsTable`.
pub trait PropsLookup: Sync {
    fn name_min(&self, id: u32) -> u8;
    fn at(&self, id: u32, k: u8) -> Props;
}

impl PropsLookup for [Props] {
    fn name_min(&self, id: u32) -> u8 {
        self[id as usize].name_min
    }
    fn at(&self, id: u32, k: u8) -> Props {
        self[id as usize].at(k)
    }
}

impl PropsLookup for Vec<Props> {
    fn name_min(&self, id: u32) -> u8 {
        self[id as usize].name_min
    }
    fn at(&self, id: u32, k: u8) -> Props {
        self[id as usize].at(k)
    }
}

impl PropsLookup for PropsTable {
    fn name_min(&self, id: u32) -> u8 {
        PropsTable::name_min(self, id)
    }
    fn at(&self, id: u32, k: u8) -> Props {
        PropsTable::at(self, id, k)
    }
}

/// Deduplicating interner backed by [`PropsTable`] and an index-only open-addressing hash table
/// (`4 bytes/slot`), eliminating duplicate `Props` copies in memory.
#[derive(Default)]
pub struct PropsInterner {
    table: PropsTable,
    small_ids: std::collections::HashMap<Box<str>, u32>,
    slots: Vec<u32>,
}

impl PropsInterner {
    pub fn len(&self) -> usize {
        self.table.len()
    }

    pub fn is_empty(&self) -> bool {
        self.table.is_empty()
    }

    pub fn into_table(self) -> PropsTable {
        self.table
    }

    fn intern_small(&mut self, s: &str) -> u32 {
        if let Some(&id) = self.small_ids.get(s) {
            return id;
        }
        let id = self.table.small_strs.len() as u32;
        let boxed: Box<str> = s.into();
        self.table.small_strs.push(boxed.clone());
        self.small_ids.insert(boxed, id);
        id
    }

    fn grow(&mut self) {
        let new_cap = (self.slots.len() * 2).max(1024);
        let mask = new_cap - 1;
        let mut slots = vec![EMPTY_SLOT; new_cap];
        for idx in 0..self.table.entries.len() as u32 {
            let mut pos = (self.table.hash_entry(idx) as usize) & mask;
            while slots[pos] != EMPTY_SLOT {
                pos = (pos + 1) & mask;
            }
            slots[pos] = idx;
        }
        self.slots = slots;
    }

    pub fn intern(&mut self, p: &Props) -> u32 {
        if self.slots.is_empty() || (self.table.entries.len() + 1) * 10 >= self.slots.len() * 7 {
            self.grow();
        }
        let h = hash_parts(
            p.kind.as_str(),
            p.kind_detail.as_deref(),
            p.name.as_deref(),
            p.r#ref.as_deref(),
            p.layer,
            p.name_min,
            p.is_bridge,
            p.is_tunnel,
        );
        let mask = self.slots.len() - 1;
        let mut pos = (h as usize) & mask;
        loop {
            let cur = self.slots[pos];
            if cur == EMPTY_SLOT {
                break;
            }
            if self.table.eq_props(cur, p) {
                return cur;
            }
            pos = (pos + 1) & mask;
        }
        let kind = self.intern_small(&p.kind);
        let kind_detail = match &p.kind_detail {
            Some(d) => self.intern_small(d),
            None => NONE_STR,
        };
        let str_off = self.table.strings.len() as u64;
        let mut flags = 0u8;
        let name_len = match &p.name {
            Some(n) => {
                flags |= FLAG_HAS_NAME;
                self.table.strings.extend_from_slice(n.as_bytes());
                n.len() as u32
            }
            None => 0,
        };
        let ref_len = match &p.r#ref {
            Some(r) => {
                flags |= FLAG_HAS_REF;
                self.table.strings.extend_from_slice(r.as_bytes());
                r.len() as u32
            }
            None => 0,
        };
        let layer = match p.layer {
            Some(l) => {
                flags |= FLAG_HAS_LAYER;
                l
            }
            None => 0,
        };
        if p.is_bridge {
            flags |= FLAG_IS_BRIDGE;
        }
        if p.is_tunnel {
            flags |= FLAG_IS_TUNNEL;
        }
        let idx = self.table.entries.len() as u32;
        self.table.entries.push(CompactProps {
            str_off,
            name_len,
            ref_len,
            kind,
            kind_detail,
            layer,
            name_min: p.name_min,
            flags,
        });
        self.slots[pos] = idx;
        idx
    }
}

#[inline]
fn hash_bytes(mut h: u64, bytes: &[u8]) -> u64 {
    for &b in bytes {
        h ^= b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    h ^ 0xff
}

#[inline]
fn hash_opt_str(mut h: u64, s: Option<&str>) -> u64 {
    match s {
        Some(v) => {
            h ^= 1;
            h = h.wrapping_mul(0x100000001b3);
            hash_bytes(h, v.as_bytes())
        }
        None => {
            h ^= 0;
            h.wrapping_mul(0x100000001b3)
        }
    }
}

#[inline]
#[allow(clippy::too_many_arguments)]
fn hash_parts(
    kind: &str,
    kind_detail: Option<&str>,
    name: Option<&str>,
    r#ref: Option<&str>,
    layer: Option<i32>,
    name_min: u8,
    is_bridge: bool,
    is_tunnel: bool,
) -> u64 {
    let mut h = 0xcbf29ce484222325u64;
    h = hash_bytes(h, kind.as_bytes());
    h = hash_opt_str(h, kind_detail);
    h = hash_opt_str(h, name);
    h = hash_opt_str(h, r#ref);
    let meta = (name_min as u64)
        | ((is_bridge as u64) << 8)
        | ((is_tunnel as u64) << 9)
        | ((layer.is_some() as u64) << 10)
        | ((layer.unwrap_or(0) as u32 as u64) << 16);
    h ^= meta;
    h = h.wrapping_mul(0x100000001b3);
    // Finalizer mix so low bits have good entropy for power-of-two table masking.
    h ^= h >> 33;
    h = h.wrapping_mul(0xff51afd7ed558ccd);
    h ^= h >> 33;
    h
}
