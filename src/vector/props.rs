//! Properties of features: a list of attributes, each a key, a value and the zoom from which it is
//! written, kept deduplicated and packed in one buffer.

use std::sync::OnceLock;

/// Every attribute key a schema may write, in the order the columns go into a tile.
pub const KEYS: &[&str] = &[
    "kind",
    "kind_detail",
    "name",
    "name_en",
    "name_de",
    "ref",
    "ref_cols",
    "ref_rows",
    "layer",
    "is_bridge",
    "is_tunnel",
    "admin_level",
    "maritime",
    "disputed",
    "population",
    "way_area",
    "link",
    "rail",
    "tunnel",
    "bridge",
    "oneway",
    "oneway_reverse",
    "tracktype",
    "surface",
    "service",
    "bicycle",
    "horse",
    "iata",
    "housename",
    "housenumber",
    "amenity",
    "leisure",
    "tourism",
    "shop",
    "man_made",
    "historic",
    "emergency",
    "highway",
    "office",
    "cuisine",
    "sport",
    "vending",
    "information",
    "tower:type",
    "religion",
    "denomination",
    "recycling:glass_bottles",
    "recycling:paper",
    "recycling:clothes",
    "recycling:scrap_metal",
    "atm",
    // OpenMapTiles
    "class",
    "subclass",
    "icao",
    "ele",
    "ele_ft",
    "render_height",
    "render_min_height",
    "colour",
    "hide_3d",
    "name:latin",
    "name:nonlatin",
    "name_int",
    "rank",
    "intermittent",
    "brunnel",
    "level",
    "indoor",
    "capital",
    "iso_a2",
    "claimed_by",
    "disputed_name",
    "network",
    "expressway",
    "foot",
    "mtb_scale",
    "official",
    "access",
    "toll",
    "ramp",
    "customary_ft",
    "ref_length",
    "route_1_network",
    "route_1_ref",
    "route_1_name",
    "route_1_colour",
    "route_2_network",
    "route_2_ref",
    "route_2_name",
    "route_2_colour",
    "route_3_network",
    "route_3_ref",
    "route_3_name",
    "route_3_colour",
    "route_4_network",
    "route_4_ref",
    "route_4_name",
    "route_4_colour",
    "route_5_network",
    "route_5_ref",
    "route_5_name",
    "route_5_colour",
    "route_6_network",
    "route_6_ref",
    "route_6_name",
    "route_6_colour",
    "name:af",
    "name:am",
    "name:ar",
    "name:az",
    "name:be",
    "name:bg",
    "name:bn",
    "name:br",
    "name:bs",
    "name:ca",
    "name:co",
    "name:cs",
    "name:cy",
    "name:da",
    "name:de",
    "name:el",
    "name:en",
    "name:eo",
    "name:es",
    "name:et",
    "name:eu",
    "name:fa",
    "name:fi",
    "name:fr",
    "name:fy",
    "name:ga",
    "name:gd",
    "name:he",
    "name:hi",
    "name:hr",
    "name:hu",
    "name:hy",
    "name:id",
    "name:is",
    "name:it",
    "name:ja",
    "name:ja_kana",
    "name:ja_rm",
    "name:ja-Latn",
    "name:ja-Hira",
    "name:ka",
    "name:kk",
    "name:kn",
    "name:ko",
    "name:ko-Latn",
    "name:ku",
    "name:la",
    "name:lb",
    "name:lt",
    "name:lv",
    "name:mk",
    "name:mt",
    "name:ml",
    "name:nl",
    "name:no",
    "name:oc",
    "name:pa",
    "name:pnb",
    "name:pl",
    "name:pt",
    "name:rm",
    "name:ro",
    "name:ru",
    "name:sk",
    "name:sl",
    "name:sq",
    "name:sr",
    "name:sr-Latn",
    "name:sv",
    "name:ta",
    "name:te",
    "name:th",
    "name:tok",
    "name:tr",
    "name:uk",
    "name:ur",
    "name:vi",
    "name:zh",
    "name:zh-Hant",
    "name:zh-Hans",
    "min_zoom",
    "sort_rank",
    "name2",
    "name3",
    "script",
    "script2",
    "script3",
    "network_1",
    "network_2",
    "network_3",
    "network_4",
    "network_5",
    "network_6",
    "shield_text",
    "shield_text_1",
    "shield_text_2",
    "shield_text_3",
    "shield_text_4",
    "shield_text_5",
    "shield_text_6",
    "is_link",
    "route",
    "elevation",
    "population_rank",
    "wikidata",
    "sort_key",
    "addr_housenumber",
    "height",
    "min_height",
    "brk_a3",
    "name:ne",
    "name:mr",
    // Keys starting with "_" are for a schema's own use across the features of a tile and are
    // not written.
    "_partition",
    "_has_name",
    "_sort",
    "_grid",
    "_highway",
    "_few_points",
];

/// Fast non-cryptographic hasher for static attribute key names.
#[derive(Default)]
struct KeyHasher(u64);

impl std::hash::Hasher for KeyHasher {
    #[inline]
    fn finish(&self) -> u64 {
        self.0
    }
    #[inline]
    fn write(&mut self, bytes: &[u8]) {
        let mut h = 0xcbf29ce484222325u64;
        for &b in bytes {
            h ^= b as u64;
            h = h.wrapping_mul(0x100000001b3);
        }
        self.0 = h;
    }
}

/// The position of a key in [`KEYS`].
#[inline]
pub fn key_id(key: &str) -> u8 {
    match key {
        "kind" => 0,
        "kind_detail" => 1,
        "name" => 2,
        "name_en" => 3,
        "name_de" => 4,
        "ref" => 5,
        "ref_cols" => 6,
        "ref_rows" => 7,
        "layer" => 8,
        "is_bridge" => 9,
        "is_tunnel" => 10,
        "admin_level" => 11,
        "maritime" => 12,
        "disputed" => 13,
        "population" => 14,
        "way_area" => 15,
        "link" => 16,
        "rail" => 17,
        "tunnel" => 18,
        "bridge" => 19,
        "oneway" => 20,
        "oneway_reverse" => 21,
        "tracktype" => 22,
        "surface" => 23,
        "service" => 24,
        _ => {
            type FastMap = std::collections::HashMap<&'static str, u8, std::hash::BuildHasherDefault<KeyHasher>>;
            static IDS: OnceLock<FastMap> = OnceLock::new();
            let ids = IDS.get_or_init(|| KEYS.iter().enumerate().map(|(i, k)| (*k, i as u8)).collect());
            *ids.get(key).unwrap_or_else(|| panic!("attribute key {key:?} is not in props::KEYS"))
        }
    }
}

/// An attribute's value.
#[derive(Debug, Clone, PartialEq)]
pub enum Val {
    Str(Box<str>),
    Int(i64),
    Bool(bool),
    Float(f64),
}

impl Eq for Val {}

impl std::hash::Hash for Val {
    fn hash<H: std::hash::Hasher>(&self, h: &mut H) {
        match self {
            Val::Str(s) => (0u8, s).hash(h),
            Val::Int(i) => (1u8, i).hash(h),
            Val::Bool(b) => (2u8, b).hash(h),
            Val::Float(f) => (3u8, f.to_bits()).hash(h),
        }
    }
}

impl From<&str> for Val {
    fn from(s: &str) -> Val {
        Val::Str(s.into())
    }
}
impl From<String> for Val {
    fn from(s: String) -> Val {
        Val::Str(s.into())
    }
}
impl From<i64> for Val {
    fn from(i: i64) -> Val {
        Val::Int(i)
    }
}
impl From<bool> for Val {
    fn from(b: bool) -> Val {
        Val::Bool(b)
    }
}
impl From<f64> for Val {
    fn from(f: f64) -> Val {
        Val::Float(f)
    }
}

/// One attribute: written from zoom `min` on.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Attr {
    pub key: &'static str,
    pub val: Val,
    pub min: u8,
}

/// Properties of a feature, in the order the schema gives them.
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash)]
pub struct Props {
    pub attrs: Vec<Attr>,
}

impl Props {
    pub fn new() -> Props {
        Props::default()
    }

    /// With an attribute written at every zoom.
    pub fn with(self, key: &'static str, val: impl Into<Val>) -> Props {
        self.with_from(key, val, 0)
    }

    /// With an attribute written from zoom `min`.
    pub fn with_from(mut self, key: &'static str, val: impl Into<Val>, min: u8) -> Props {
        self.set(key, val, min);
        self
    }

    /// Sets an attribute (replacing one of the same key) written from zoom `min`.
    pub fn set(&mut self, key: &'static str, val: impl Into<Val>, min: u8) {
        key_id(key);
        let val = val.into();
        match self.attrs.iter_mut().find(|a| a.key == key) {
            Some(a) => {
                a.val = val;
                a.min = min;
            }
            None => self.attrs.push(Attr { key, val, min }),
        }
    }

    pub fn get(&self, key: &str) -> Option<&Val> {
        self.attrs.iter().find(|a| a.key == key).map(|a| &a.val)
    }

    pub fn str(&self, key: &str) -> Option<&str> {
        match self.get(key) {
            Some(Val::Str(s)) => Some(s),
            _ => None,
        }
    }

    pub fn int(&self, key: &str) -> Option<i64> {
        match self.get(key) {
            Some(Val::Int(i)) => Some(*i),
            _ => None,
        }
    }

    pub fn bool(&self, key: &str) -> Option<bool> {
        match self.get(key) {
            Some(Val::Bool(b)) => Some(*b),
            _ => None,
        }
    }

    pub fn float(&self, key: &str) -> Option<f64> {
        match self.get(key) {
            Some(Val::Float(f)) => Some(*f),
            _ => None,
        }
    }

    /// The zoom from which an attribute is written.
    pub fn min_of(&self, key: &str) -> Option<u8> {
        self.attrs.iter().find(|a| a.key == key).map(|a| a.min)
    }

    /// The properties as written at zoom `z`: the attributes written from `z` or before.
    pub fn at(&self, z: u8) -> Props {
        Props { attrs: self.attrs.iter().filter(|a| a.min <= z).map(|a| Attr { min: 0, ..a.clone() }).collect() }
    }

    /// The highest zoom from which some attribute starts: from there on, [`Props::at`] no
    /// longer changes.
    pub fn last_change(&self) -> u8 {
        self.attrs.iter().map(|a| a.min).max().unwrap_or(0)
    }
}

const STR: u8 = 0;
const INT: u8 = 1;
const FALSE: u8 = 2;
const TRUE: u8 = 3;
const FLOAT: u8 = 4;

fn put_varint(out: &mut Vec<u8>, mut v: u64) {
    while v >= 0x80 {
        out.push((v as u8) | 0x80);
        v >>= 7;
    }
    out.push(v as u8);
}

fn get_varint(b: &[u8], pos: &mut usize) -> u64 {
    let (mut v, mut shift) = (0u64, 0);
    loop {
        let x = b[*pos];
        *pos += 1;
        v |= ((x & 0x7f) as u64) << shift;
        if x < 0x80 {
            return v;
        }
        shift += 7;
    }
}

/// Props as bytes: the attribute count, then for each the key, the zoom, the type and the value.
pub fn encode(p: &Props, out: &mut Vec<u8>) {
    put_varint(out, p.attrs.len() as u64);
    for a in &p.attrs {
        out.push(key_id(a.key));
        out.push(a.min);
        match &a.val {
            Val::Str(s) => {
                out.push(STR);
                put_varint(out, s.len() as u64);
                out.extend_from_slice(s.as_bytes());
            }
            Val::Int(i) => {
                out.push(INT);
                put_varint(out, ((i << 1) ^ (i >> 63)) as u64);
            }
            Val::Bool(b) => out.push(if *b { TRUE } else { FALSE }),
            Val::Float(f) => {
                out.push(FLOAT);
                out.extend_from_slice(&f.to_le_bytes());
            }
        }
    }
}

/// Props from the bytes [`encode`] wrote.
pub fn decode(b: &[u8]) -> Props {
    let mut pos = 0;
    let n = get_varint(b, &mut pos) as usize;
    let mut attrs = Vec::with_capacity(n);
    for _ in 0..n {
        let key = KEYS[b[pos] as usize];
        let min = b[pos + 1];
        let ty = b[pos + 2];
        pos += 3;
        let val = match ty {
            STR => {
                let len = get_varint(b, &mut pos) as usize;
                let s = std::str::from_utf8(&b[pos..pos + len]).expect("props hold UTF-8");
                pos += len;
                Val::Str(s.into())
            }
            INT => {
                let z = get_varint(b, &mut pos);
                Val::Int(((z >> 1) as i64) ^ -((z & 1) as i64))
            }
            FALSE => Val::Bool(false),
            TRUE => Val::Bool(true),
            FLOAT => {
                let f = f64::from_le_bytes(b[pos..pos + 8].try_into().unwrap());
                pos += 8;
                Val::Float(f)
            }
            t => panic!("unknown attribute type {t}"),
        };
        attrs.push(Attr { key, val, min });
    }
    Props { attrs }
}

/// Deduplicated [`Props`], packed as bytes one after another in a single buffer.
#[derive(Default)]
pub struct PropsTable {
    bytes: Vec<u8>,
    /// Start of each entry in `bytes`; the entry ends where the next starts.
    starts: Vec<u64>,
}

impl PropsTable {
    pub fn len(&self) -> usize {
        self.starts.len()
    }

    pub fn is_empty(&self) -> bool {
        self.starts.is_empty()
    }

    fn entry(&self, id: u32) -> &[u8] {
        let s = self.starts[id as usize] as usize;
        let e = self.starts.get(id as usize + 1).map_or(self.bytes.len(), |&e| e as usize);
        &self.bytes[s..e]
    }

    pub fn get(&self, id: u32) -> Props {
        decode(self.entry(id))
    }

    pub fn at(&self, id: u32, z: u8) -> Props {
        self.get(id).at(z)
    }
}

/// Read-only lookup so `tiler::group` works with both `&[Props]` and `&PropsTable`.
pub trait PropsLookup: Sync {
    fn get_props(&self, id: u32) -> Props;
}

impl PropsLookup for [Props] {
    fn get_props(&self, id: u32) -> Props {
        self[id as usize].clone()
    }
}

impl PropsLookup for Vec<Props> {
    fn get_props(&self, id: u32) -> Props {
        self[id as usize].clone()
    }
}

impl PropsLookup for PropsTable {
    fn get_props(&self, id: u32) -> Props {
        self.get(id)
    }
}

const EMPTY_SLOT: u32 = u32::MAX;

fn hash(bytes: &[u8]) -> u64 {
    let mut h = 0xcbf29ce484222325u64;
    let mut chunks = bytes.chunks_exact(8);
    for c in chunks.by_ref() {
        let v = u64::from_ne_bytes(c.try_into().unwrap());
        h = (h ^ v).wrapping_mul(0x517cc1b727220a95);
    }
    for &b in chunks.remainder() {
        h = (h ^ b as u64).wrapping_mul(0x517cc1b727220a95);
    }
    h ^= h >> 33;
    h = h.wrapping_mul(0xff51afd7ed558ccd);
    h ^ (h >> 33)
}

/// Numbers distinct [`Props`] in the order they are first seen, keeping each once in a
/// [`PropsTable`] (an open-addressing index of 4 bytes a slot finds them again).
#[derive(Default)]
pub struct PropsInterner {
    table: PropsTable,
    slots: Vec<u32>,
    scratch: Vec<u8>,
}

impl PropsInterner {
    pub fn len(&self) -> usize {
        self.table.len()
    }

    pub fn is_empty(&self) -> bool {
        self.table.is_empty()
    }

    pub fn into_table(mut self) -> PropsTable {
        drop(self.slots);
        drop(self.scratch);
        self.table.bytes.shrink_to_fit();
        self.table.starts.shrink_to_fit();
        self.table
    }

    fn grow(&mut self) {
        let cap = (self.slots.len() * 2).max(1024);
        let mask = cap - 1;
        let mut slots = vec![EMPTY_SLOT; cap];
        for id in 0..self.table.len() as u32 {
            let mut pos = hash(self.table.entry(id)) as usize & mask;
            while slots[pos] != EMPTY_SLOT {
                pos = (pos + 1) & mask;
            }
            slots[pos] = id;
        }
        self.slots = slots;
    }

    pub fn intern(&mut self, p: &Props) -> u32 {
        if (self.table.len() + 1) * 10 >= self.slots.len() * 7 {
            self.grow();
        }
        let mut scratch = std::mem::take(&mut self.scratch);
        scratch.clear();
        encode(p, &mut scratch);
        let mask = self.slots.len() - 1;
        let mut pos = hash(&scratch) as usize & mask;
        let id = loop {
            let cur = self.slots[pos];
            if cur == EMPTY_SLOT {
                let id = self.table.len() as u32;
                self.table.starts.push(self.table.bytes.len() as u64);
                self.table.bytes.extend_from_slice(&scratch);
                self.slots[pos] = id;
                break id;
            }
            if self.table.entry(cur) == scratch.as_slice() {
                break cur;
            }
            pos = (pos + 1) & mask;
        };
        self.scratch = scratch;
        id
    }
}

/// The properties of the features of one tile: those of its bucket, and those the schema adds
/// while working across the tile's features (ids after the bucket's).
pub struct TileProps<'a> {
    base: &'a [Props],
    extra: Vec<Props>,
}

impl<'a> TileProps<'a> {
    pub fn new(base: &'a [Props]) -> TileProps<'a> {
        TileProps { base, extra: vec![] }
    }

    /// The properties of id `id`.
    pub fn get(&self, id: u32) -> &Props {
        let i = id as usize;
        if i < self.base.len() { &self.base[i] } else { &self.extra[i - self.base.len()] }
    }

    /// Adds properties, giving their id.
    pub fn add(&mut self, p: Props) -> u32 {
        self.extra.push(p);
        (self.base.len() + self.extra.len() - 1) as u32
    }
}

/// Properties by id, borrowed: what the encoder reads them through.
pub trait PropsRef {
    fn props_ref(&self, id: u32) -> &Props;
}

impl PropsRef for [Props] {
    fn props_ref(&self, id: u32) -> &Props {
        &self[id as usize]
    }
}

impl PropsRef for Vec<Props> {
    fn props_ref(&self, id: u32) -> &Props {
        &self[id as usize]
    }
}

impl PropsRef for TileProps<'_> {
    fn props_ref(&self, id: u32) -> &Props {
        self.get(id)
    }
}
