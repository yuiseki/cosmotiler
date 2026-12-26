//! Properties of features: a list of attributes, each a key, a value and the zoom from which it is
//! written, kept deduplicated and packed in one buffer.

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
    // Overture Maps
    "id",
    "names",
    "@name",
    "version",
    "sources",
    "source_tags",
    "subtype",
    "depth",
    "cartography",
    "is_intermittent",
    "is_salt",
    "is_underground",
    "num_floors",
    "num_floors_underground",
    "min_floor",
    "facade_color",
    "facade_material",
    "roof_material",
    "roof_shape",
    "roof_direction",
    "roof_orientation",
    "roof_color",
    "roof_height",
    "has_parts",
    "building_id",
    "@height_source",
    "@geometry_source",
    "country",
    "region",
    "perspectives",
    "local_type",
    "hierarchies",
    "parent_division_id",
    "norms",
    "capital_division_ids",
    "capital_of_divisions",
    "@prominence",
    "is_land",
    "is_territorial",
    "division_id",
    "division_ids",
    "is_disputed",
    "confidence",
    "websites",
    "emails",
    "socials",
    "phones",
    "brand",
    "addresses",
    "categories",
    "operating_status",
    "basic_category",
    "taxonomy",
    "subclass_rules",
    "connectors",
    "road_surface",
    "road_flags",
    "rail_flags",
    "width_rules",
    "level_rules",
    "access_restrictions",
    "speed_limits",
    "prohibited_transitions",
    "routes",
    "destinations",
    "street",
    "number",
    "unit",
    "postcode",
    "postal_city",
    "address_levels",
];

/// The position of a key in [`KEYS`].
#[inline]
pub fn key_id(key: &str) -> u16 {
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
        "bicycle" => 25,
        "horse" => 26,
        "iata" => 27,
        "housename" => 28,
        "housenumber" => 29,
        "amenity" => 30,
        "leisure" => 31,
        "tourism" => 32,
        "shop" => 33,
        "man_made" => 34,
        "historic" => 35,
        "emergency" => 36,
        "highway" => 37,
        "office" => 38,
        "cuisine" => 39,
        "sport" => 40,
        "vending" => 41,
        "information" => 42,
        "tower:type" => 43,
        "religion" => 44,
        "denomination" => 45,
        "recycling:glass_bottles" => 46,
        "recycling:paper" => 47,
        "recycling:clothes" => 48,
        "recycling:scrap_metal" => 49,
        "atm" => 50,
        "class" => 51,
        "subclass" => 52,
        "icao" => 53,
        "ele" => 54,
        "ele_ft" => 55,
        "render_height" => 56,
        "render_min_height" => 57,
        "colour" => 58,
        "hide_3d" => 59,
        "name:latin" => 60,
        "name:nonlatin" => 61,
        "name_int" => 62,
        "rank" => 63,
        "intermittent" => 64,
        "brunnel" => 65,
        "level" => 66,
        "indoor" => 67,
        "capital" => 68,
        "iso_a2" => 69,
        "claimed_by" => 70,
        "disputed_name" => 71,
        "network" => 72,
        "expressway" => 73,
        "foot" => 74,
        "mtb_scale" => 75,
        "official" => 76,
        "access" => 77,
        "toll" => 78,
        "ramp" => 79,
        "customary_ft" => 80,
        "ref_length" => 81,
        "route_1_network" => 82,
        "route_1_ref" => 83,
        "route_1_name" => 84,
        "route_1_colour" => 85,
        "route_2_network" => 86,
        "route_2_ref" => 87,
        "route_2_name" => 88,
        "route_2_colour" => 89,
        "route_3_network" => 90,
        "route_3_ref" => 91,
        "route_3_name" => 92,
        "route_3_colour" => 93,
        "route_4_network" => 94,
        "route_4_ref" => 95,
        "route_4_name" => 96,
        "route_4_colour" => 97,
        "route_5_network" => 98,
        "route_5_ref" => 99,
        "route_5_name" => 100,
        "route_5_colour" => 101,
        "route_6_network" => 102,
        "route_6_ref" => 103,
        "route_6_name" => 104,
        "route_6_colour" => 105,
        "name:af" => 106,
        "name:am" => 107,
        "name:ar" => 108,
        "name:az" => 109,
        "name:be" => 110,
        "name:bg" => 111,
        "name:bn" => 112,
        "name:br" => 113,
        "name:bs" => 114,
        "name:ca" => 115,
        "name:co" => 116,
        "name:cs" => 117,
        "name:cy" => 118,
        "name:da" => 119,
        "name:de" => 120,
        "name:el" => 121,
        "name:en" => 122,
        "name:eo" => 123,
        "name:es" => 124,
        "name:et" => 125,
        "name:eu" => 126,
        "name:fa" => 127,
        "name:fi" => 128,
        "name:fr" => 129,
        "name:fy" => 130,
        "name:ga" => 131,
        "name:gd" => 132,
        "name:he" => 133,
        "name:hi" => 134,
        "name:hr" => 135,
        "name:hu" => 136,
        "name:hy" => 137,
        "name:id" => 138,
        "name:is" => 139,
        "name:it" => 140,
        "name:ja" => 141,
        "name:ja_kana" => 142,
        "name:ja_rm" => 143,
        "name:ja-Latn" => 144,
        "name:ja-Hira" => 145,
        "name:ka" => 146,
        "name:kk" => 147,
        "name:kn" => 148,
        "name:ko" => 149,
        "name:ko-Latn" => 150,
        "name:ku" => 151,
        "name:la" => 152,
        "name:lb" => 153,
        "name:lt" => 154,
        "name:lv" => 155,
        "name:mk" => 156,
        "name:mt" => 157,
        "name:ml" => 158,
        "name:nl" => 159,
        "name:no" => 160,
        "name:oc" => 161,
        "name:pa" => 162,
        "name:pnb" => 163,
        "name:pl" => 164,
        "name:pt" => 165,
        "name:rm" => 166,
        "name:ro" => 167,
        "name:ru" => 168,
        "name:sk" => 169,
        "name:sl" => 170,
        "name:sq" => 171,
        "name:sr" => 172,
        "name:sr-Latn" => 173,
        "name:sv" => 174,
        "name:ta" => 175,
        "name:te" => 176,
        "name:th" => 177,
        "name:tok" => 178,
        "name:tr" => 179,
        "name:uk" => 180,
        "name:ur" => 181,
        "name:vi" => 182,
        "name:zh" => 183,
        "name:zh-Hant" => 184,
        "name:zh-Hans" => 185,
        "min_zoom" => 186,
        "sort_rank" => 187,
        "name2" => 188,
        "name3" => 189,
        "script" => 190,
        "script2" => 191,
        "script3" => 192,
        "network_1" => 193,
        "network_2" => 194,
        "network_3" => 195,
        "network_4" => 196,
        "network_5" => 197,
        "network_6" => 198,
        "shield_text" => 199,
        "shield_text_1" => 200,
        "shield_text_2" => 201,
        "shield_text_3" => 202,
        "shield_text_4" => 203,
        "shield_text_5" => 204,
        "shield_text_6" => 205,
        "is_link" => 206,
        "route" => 207,
        "elevation" => 208,
        "population_rank" => 209,
        "wikidata" => 210,
        "sort_key" => 211,
        "addr_housenumber" => 212,
        "height" => 213,
        "min_height" => 214,
        "brk_a3" => 215,
        "name:ne" => 216,
        "name:mr" => 217,
        "_partition" => 218,
        "_has_name" => 219,
        "_sort" => 220,
        "_grid" => 221,
        "_highway" => 222,
        "_few_points" => 223,
        "id" => 224,
        "names" => 225,
        "@name" => 226,
        "version" => 227,
        "sources" => 228,
        "source_tags" => 229,
        "subtype" => 230,
        "depth" => 231,
        "cartography" => 232,
        "is_intermittent" => 233,
        "is_salt" => 234,
        "is_underground" => 235,
        "num_floors" => 236,
        "num_floors_underground" => 237,
        "min_floor" => 238,
        "facade_color" => 239,
        "facade_material" => 240,
        "roof_material" => 241,
        "roof_shape" => 242,
        "roof_direction" => 243,
        "roof_orientation" => 244,
        "roof_color" => 245,
        "roof_height" => 246,
        "has_parts" => 247,
        "building_id" => 248,
        "@height_source" => 249,
        "@geometry_source" => 250,
        "country" => 251,
        "region" => 252,
        "perspectives" => 253,
        "local_type" => 254,
        "hierarchies" => 255,
        "parent_division_id" => 256,
        "norms" => 257,
        "capital_division_ids" => 258,
        "capital_of_divisions" => 259,
        "@prominence" => 260,
        "is_land" => 261,
        "is_territorial" => 262,
        "division_id" => 263,
        "division_ids" => 264,
        "is_disputed" => 265,
        "confidence" => 266,
        "websites" => 267,
        "emails" => 268,
        "socials" => 269,
        "phones" => 270,
        "brand" => 271,
        "addresses" => 272,
        "categories" => 273,
        "operating_status" => 274,
        "basic_category" => 275,
        "taxonomy" => 276,
        "subclass_rules" => 277,
        "connectors" => 278,
        "road_surface" => 279,
        "road_flags" => 280,
        "rail_flags" => 281,
        "width_rules" => 282,
        "level_rules" => 283,
        "access_restrictions" => 284,
        "speed_limits" => 285,
        "prohibited_transitions" => 286,
        "routes" => 287,
        "destinations" => 288,
        "street" => 289,
        "number" => 290,
        "unit" => 291,
        "postcode" => 292,
        "postal_city" => 293,
        "address_levels" => 294,
        _ => panic!("attribute key {key:?} is not in props::KEYS"),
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
/// The first key written in two bytes: this one, and what is left.
const WIDE: u16 = 255;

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
        // The keys from the 256th on, which only Overture Maps has, take a second byte.
        let key = key_id(a.key);
        if key < WIDE {
            out.push(key as u8);
        } else {
            out.extend_from_slice(&[WIDE as u8, (key - WIDE) as u8]);
        }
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
        let mut key = b[pos] as usize;
        if key == WIDE as usize {
            pos += 1;
            key += b[pos] as usize;
        }
        let key = KEYS[key];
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

/// Deduplicated [`Props`], packed as bytes one after another in a single buffer, or in a file of
/// which the last page only is in `bytes` ([`PropsInterner::on_disk`]).
#[derive(Default)]
pub struct PropsTable {
    bytes: Vec<u8>,
    /// Start of each entry in `bytes`; the entry ends where the next starts. On disk, no entry
    /// goes over the end of a page.
    starts: Vec<u64>,
    disk: Option<Disk>,
}

/// The pages of a [`PropsTable`] that are full. What of them is in memory, the kernel can take back.
struct Disk {
    file: std::fs::File,
    page: usize,
    full: Vec<memmap2::Mmap>,
}

impl Disk {
    /// Writes a page, which takes its place in the file whatever its length.
    fn add(&mut self, bytes: &[u8]) -> std::io::Result<()> {
        use std::os::unix::fs::FileExt;
        let at = (self.full.len() * self.page) as u64;
        self.file.write_all_at(bytes, at)?;
        // Safety: a file of our own without a name, whose written pages are not changed again.
        self.full.push(unsafe { memmap2::MmapOptions::new().offset(at).len(bytes.len()).map(&self.file)? });
        Ok(())
    }
}

impl PropsTable {
    pub fn len(&self) -> usize {
        self.starts.len()
    }

    pub fn is_empty(&self) -> bool {
        self.starts.is_empty()
    }

    /// The bytes of an entry, on disk with what follows it in its page: entries say themselves
    /// where they end.
    fn entry(&self, id: u32) -> &[u8] {
        let s = self.starts[id as usize] as usize;
        if let Some(d) = &self.disk {
            let page: &[u8] = d.full.get(s / d.page).map_or(&self.bytes, |m| m);
            return &page[s % d.page..];
        }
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
    /// The low half of each entry's hash, when the table is on disk: so as to read there only what
    /// is likely the same.
    hashes: Vec<u32>,
}

/// How much of a table on disk is in memory before it is written, and at least the length of an
/// entry.
const PAGE: usize = 64 << 20;

impl PropsInterner {
    /// One whose table goes to a file in `dir`: for features by the million that each have
    /// properties of their own, as those of Overture Maps have.
    pub fn on_disk(dir: &std::path::Path) -> std::io::Result<PropsInterner> {
        Self::on_disk_by(dir, PAGE)
    }

    fn on_disk_by(dir: &std::path::Path, page: usize) -> std::io::Result<PropsInterner> {
        std::fs::create_dir_all(dir)?;
        let path = dir.join("props");
        let file = std::fs::File::options().create_new(true).read(true).write(true).open(&path)?;
        // Without a name it goes with the process, however that ends.
        std::fs::remove_file(&path)?;
        let table = PropsTable { disk: Some(Disk { file, page, full: vec![] }), ..Default::default() };
        Ok(PropsInterner { table, ..Default::default() })
    }

    fn intern_on_disk(&mut self, scratch: &[u8]) -> u32 {
        let h = hash(scratch);
        let mask = self.slots.len() - 1;
        let mut pos = h as usize & mask;
        loop {
            let cur = self.slots[pos];
            if cur == EMPTY_SLOT {
                break;
            }
            // An encoding is never the beginning of another.
            if self.hashes[cur as usize] == h as u32 && self.table.entry(cur).starts_with(scratch) {
                return cur;
            }
            pos = (pos + 1) & mask;
        }
        let id = self.table.len() as u32;
        let PropsTable { bytes, starts, disk: Some(disk) } = &mut self.table else { unreachable!("a table on disk") };
        assert!(scratch.len() <= disk.page, "properties of {} bytes", scratch.len());
        if bytes.len() + scratch.len() > disk.page {
            disk.add(bytes).expect("writing properties to the cache directory");
            bytes.clear();
        }
        starts.push((disk.full.len() * disk.page + bytes.len()) as u64);
        bytes.extend_from_slice(scratch);
        self.hashes.push(h as u32);
        self.slots[pos] = id;
        id
    }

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
            let h = match self.hashes.get(id as usize) {
                Some(&h) => h as usize,
                None => hash(self.table.entry(id)) as usize,
            };
            let mut pos = h & mask;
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
        if self.table.disk.is_some() {
            let id = self.intern_on_disk(&scratch);
            self.scratch = scratch;
            return id;
        }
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_table_on_disk_is_the_one_in_memory() {
        let dir = tempfile::tempdir().unwrap();
        // Pages of 200 bytes, for a few entries each.
        let mut disk = PropsInterner::on_disk_by(dir.path(), 200).unwrap();
        let mut memory = PropsInterner::default();
        // Each twice, far apart, and one the beginning of the other.
        let all: Vec<Props> = (0..6000i64).map(|i| i % 3000).map(|i| Props::new().with("name", "x".repeat(i as usize % 90)).with_from("rank", i / 90, 3)).collect();
        for p in &all {
            assert_eq!(disk.intern(p), memory.intern(p));
        }
        let (disk, memory) = (disk.into_table(), memory.into_table());
        assert_eq!((disk.len(), memory.len()), (3000, 3000));
        assert!(disk.disk.as_ref().unwrap().full.len() > 500 && disk.bytes.len() <= 200);
        for (id, p) in all[..3000].iter().enumerate() {
            assert_eq!(&disk.get(id as u32), p);
        }
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
    }

    #[test]
    fn key_id_matches_keys_index() {
        for (i, &k) in KEYS.iter().enumerate() {
            assert_eq!(key_id(k) as usize, i, "key_id({k:?}) mismatch");
        }
    }

    #[test]
    fn every_key_is_read_back_as_it_was_written() {
        let mut p = Props::new();
        for (i, k) in KEYS.iter().enumerate() {
            p.set(k, i as i64, (i % 15) as u8);
        }
        let mut b = vec![];
        encode(&p, &mut b);
        assert_eq!(decode(&b), p);
        assert!(KEYS.len() < 255 + 256);
    }
}
