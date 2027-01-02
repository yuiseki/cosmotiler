//! What the layers share: tag lookups, names, elevations and lengths with units.

use std::collections::HashMap;

use crate::vector::props::{Props, TileProps};
use crate::vector::tiler::{TileFeature, TileGeom};

/// The value of a tag, an empty one counting as none.
pub fn v<'a>(t: &[(&'a str, &'a str)], k: &str) -> Option<&'a str> {
    t.iter().find(|(key, _)| *key == k).map(|(_, x)| *x).filter(|s| !s.is_empty())
}

/// The tag's value if it is one of `vals`.
pub fn is<'a>(t: &[(&'a str, &'a str)], k: &str, vals: &[&str]) -> Option<&'a str> {
    v(t, k).filter(|x| vals.contains(x))
}

/// The languages OpenMapTiles writes `name:xx` for (`openmaptiles.yaml`), as attribute keys.
pub const NAME_KEYS: [&str; 80] = [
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
];

/// Whether a letter is of the Latin script.
fn latin_letter(c: char) -> bool {
    matches!(c as u32,
        0x41..=0x5A | 0x61..=0x7A | 0xAA | 0xBA | 0xC0..=0xD6 | 0xD8..=0xF6 | 0xF8..=0x24F | 0x250..=0x2AF
        | 0x1D00..=0x1D25 | 0x1E00..=0x1EFF | 0x2C60..=0x2C7F | 0xA722..=0xA7FF | 0xAB30..=0xAB5A | 0xFB00..=0xFB06
        | 0xFF21..=0xFF3A | 0xFF41..=0xFF5A)
}

/// Whether every letter of `s` is Latin (other characters may be anything).
pub fn only_latin(s: &str) -> bool {
    !s.is_empty() && s.chars().all(|c| !c.is_alphabetic() || latin_letter(c))
}

/// `name` without its Latin letters, and without what they leave behind: empty brackets, and
/// spaces, dots, slashes and dashes at either end.
pub fn remove_latin(name: &str) -> Option<String> {
    let trim = |s: &str| s.trim_matches(|c: char| c <= ' ').to_string();
    if !name.chars().any(latin_letter) {
        return Some(trim(name));
    }
    let mut s: String = name.chars().filter(|c| !latin_letter(*c)).collect();
    // Empty brackets: "( )", "[-]".
    loop {
        let mut found = None;
        for (open, close) in [('(', ')'), ('[', ']')] {
            let mut i = 0;
            while let Some(a) = s[i..].find(open).map(|a| a + i) {
                // Up to the closing bracket, over characters from ' ' to '.' only.
                let rest = &s[a + 1..];
                let end = rest.char_indices().take_while(|(_, c)| (' '..='.').contains(c) || *c == close).find(|(_, c)| *c == close);
                if let Some((n, _)) = end {
                    found = Some((a, a + 1 + n + 1));
                    break;
                }
                i = a + 1;
            }
            if found.is_some() {
                break;
            }
        }
        match found {
            Some((a, b)) => s.replace_range(a..b, ""),
            None => break,
        }
    }
    let junk = |c: char| matches!(c, ' ' | '\t' | '\n' | '\x0B' | '\x0C' | '\r' | '.' | '/' | '-');
    let s = s.trim_matches(junk);
    let s = s.split([' ', '\t', '\n', '\x0B', '\x0C', '\r']).filter(|w| !w.is_empty()).collect::<Vec<_>>().join(" ");
    let s = trim(&s);
    if s.chars().all(char::is_whitespace) { None } else { Some(s) }
}

/// Whether a key is a name in some language: `name:xx`, `name:xxx`, with a script, region or
/// variant (`name:ja-Latn`, `name:zh_pinyin`).
fn name_tag(k: &str) -> bool {
    let Some(lang) = k.strip_prefix("name:") else { return false };
    let mut parts = lang.split(['-', '_']);
    let first = parts.next().unwrap_or("");
    (2..=3).contains(&first.len()) && first.bytes().all(|b| b.is_ascii_lowercase()) && parts.all(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_alphanumeric()))
}

/// OpenMapTiles' names: `name`, `name_en`, `name_de`, `name:latin`, `name:nonlatin`, `name_int`,
/// and `name:xx` for its languages.
pub fn names(p: &mut Props, t: &[(&str, &str)]) {
    let mut name: Option<&str> = None;
    let mut int_name: Option<&str> = None;
    let mut en: Option<&str> = None;
    let mut de: Option<&str> = None;
    let mut seen_name = false;
    let mut seen_int = false;
    let mut seen_en = false;
    let mut seen_de = false;
    let mut any_name_colon = false;
    let mut found_mask: u128 = 0;
    let mut found_vals: [&str; NAME_KEYS.len()] = [""; NAME_KEYS.len()];
    let mut seen_mask: u128 = 0;

    for &(k, val) in t {
        if k == "name" {
            if !seen_name {
                seen_name = true;
                if !val.is_empty() {
                    name = Some(val);
                }
            }
        } else if k == "int_name" {
            if !seen_int {
                seen_int = true;
                if !val.is_empty() {
                    int_name = Some(val);
                }
            }
        } else if k.starts_with("name:") {
            any_name_colon = true;
            if k == "name:en" && !seen_en {
                seen_en = true;
                if !val.is_empty() {
                    en = Some(val);
                }
            } else if k == "name:de" && !seen_de {
                seen_de = true;
                if !val.is_empty() {
                    de = Some(val);
                }
            }
            if let Some(idx) = NAME_KEYS.iter().position(|&nk| nk == k) {
                let bit = 1u128 << idx;
                if (seen_mask & bit) == 0 {
                    seen_mask |= bit;
                    if !val.is_empty() {
                        found_mask |= bit;
                        found_vals[idx] = val;
                    }
                }
            }
        }
    }

    let is_latin = name.is_some_and(only_latin);
    let latin = if is_latin {
        name
    } else {
        [en, int_name, de].into_iter().flatten().find(|x| only_latin(x)).or_else(|| {
            if !any_name_colon {
                return None;
            }
            t.iter()
                .filter(|(k, _)| *k != "name:en" && *k != "name:de" && name_tag(k))
                .map(|(_, x)| *x)
                .filter(|x| !x.is_empty())
                .find(|x| only_latin(x))
        })
    };
    let mut nonlatin = if is_latin { None } else { name.and_then(remove_latin) };
    if latin.is_some_and(|l| nonlatin.as_deref().unwrap_or("") == l) {
        nonlatin = None;
    }
    let mut put = |k: &'static str, x: Option<&str>| {
        if let Some(x) = x.filter(|x| !x.is_empty()) {
            p.set(k, x, 0);
        }
    };
    put("name", name);
    put("name_en", en.or(name));
    put("name_de", de.or(name).or(en));
    put("name:latin", latin);
    put("name:nonlatin", nonlatin.as_deref());
    put("name_int", int_name.or(en).or(latin).or(name));
    let mut m = found_mask;
    while m != 0 {
        let idx = m.trailing_zeros() as usize;
        m &= m - 1;
        p.set(NAME_KEYS[idx], found_vals[idx], 0);
    }
}

/// A length with its unit (`12`, `12 m`, `3.5km`, `40'`, `15'3"`) in metres, as Planetiler reads
/// it: the first number followed by a unit it knows, or by nothing.
pub fn meters(s: &str) -> Option<f64> {
    #[derive(PartialEq)]
    enum U {
        M,
        Km,
        Mi,
        Nmi,
        Ft,
        In,
    }
    // From byte `i`: the number, its unit, and where the match ends.
    let at = |i: usize| -> Option<(&str, U, usize)> {
        let b = s.as_bytes();
        let mut j = i;
        if b.get(j) == Some(&b'-') {
            j += 1;
        }
        let d0 = j;
        while j < b.len() && (b[j].is_ascii_digit() || b[j] == b'.') {
            j += 1;
        }
        if j == d0 {
            return None;
        }
        let num = &s[i..j];
        let mut k = j;
        while k < b.len() && (b[k] as char).is_whitespace() {
            k += 1;
        }
        let rest = s[k..].to_ascii_lowercase();
        let (u, n) = if rest.starts_with("mi") {
            (U::Mi, 2)
        } else if rest.starts_with('m') {
            (U::M, 1)
        } else if rest.is_empty() {
            (U::M, 0)
        } else if rest.starts_with("km") {
            (U::Km, 2)
        } else if rest.starts_with("kilom") {
            (U::Km, 5)
        } else if rest.starts_with("ft") {
            (U::Ft, 2)
        } else if rest.starts_with('\'') {
            (U::Ft, 1)
        } else if rest.starts_with("in") {
            (U::In, 2)
        } else if rest.starts_with('"') {
            (U::In, 1)
        } else if rest.starts_with("nmi") {
            (U::Nmi, 3)
        } else if rest.starts_with("international nautical mile") {
            (U::Nmi, 27)
        } else if rest.starts_with("nautical") {
            (U::Nmi, 8)
        } else {
            return None;
        };
        Some((num, u, k + n))
    };
    let find = |from: usize| (from..=s.len()).filter(|i| s.is_char_boundary(*i)).find_map(at);
    let (num, u, end) = find(0)?;
    let x: f64 = num.parse().ok()?;
    Some(match u {
        U::M => x,
        U::Km => x * 1000.0,
        U::Mi => x * 1609.344,
        U::Nmi => x * 1852.0,
        U::In => x * 0.0254,
        U::Ft => {
            let mut m = x * 12.0 * 0.0254;
            if let Some((n2, U::In, _)) = find(end) {
                m += n2.parse::<f64>().ok()? * 0.0254;
            }
            m
        }
    })
}

/// `ele` and `ele_ft` from an elevation tag.
pub fn elevation(p: &mut Props, ele: Option<&str>) {
    if let Some(m) = ele.and_then(meters) {
        p.set("ele", (m + 0.5).floor() as i64, 0);
        p.set("ele_ft", (m * 3.2808399 + 0.5).floor() as i64, 0);
    }
}

/// Planetiler's label grid over the points of `layer` in a tile: sorted by `_sort`, highest first
/// (ties in the order they come), in cells of `px` pixels of a 256-pixel tile; at most `limit`
/// kept in each cell, and with `rank`, each kept point given its place in its cell as `rank`
/// (unless it has one).
pub fn label_grid(features: Vec<TileFeature>, props: &mut TileProps<'_>, layer: u8, px: f64, limit: Option<usize>, rank: bool) -> Vec<TileFeature> {
    label_grid_of(features, props, layer, px, limit, rank.then_some(0), false)
}

/// [`label_grid`], with ranks from `rank_base + 1`, and with `marked` only over the points that
/// have a `_grid` attribute (the others are left as they are and do not count).
pub fn label_grid_of(features: Vec<TileFeature>, props: &mut TileProps<'_>, layer: u8, px: f64, limit: Option<usize>, rank_base: Option<i64>, marked: bool) -> Vec<TileFeature> {
    let takes = |f: &TileFeature, p: &TileProps<'_>| f.layer == layer && matches!(f.geom, TileGeom::Point(_)) && (!marked || p.get(f.props).get("_grid").is_some());
    if !features.iter().any(|f| takes(f, props)) {
        return features;
    }
    let cell = (px * 16.0).max(1.0);
    let (mut points, mut out): (Vec<TileFeature>, Vec<TileFeature>) = features.into_iter().partition(|f| takes(f, props));
    let sort = |f: &TileFeature, p: &TileProps<'_>| p.get(f.props).int("_sort").unwrap_or(0);
    points.sort_by_key(|f| std::cmp::Reverse(sort(f, props)));
    let mut counts: HashMap<(i64, i64), usize> = HashMap::new();
    let mut ranked: HashMap<(u32, usize), u32> = HashMap::new();
    for mut f in points {
        let TileGeom::Point([x, y]) = f.geom else { unreachable!() };
        let c = counts.entry(((x as f64 / cell).floor() as i64, (y as f64 / cell).floor() as i64)).or_insert(0);
        *c += 1;
        // In a grid of marked points, those ranked already (by Natural Earth) are not limited.
        if limit.is_some_and(|l| *c > l) && !(marked && props.get(f.props).get("rank").is_some()) {
            continue;
        }
        if let Some(base) = rank_base.filter(|_| props.get(f.props).get("rank").is_none()) {
            let n = base as usize + *c;
            f.props = match ranked.get(&(f.props, n)) {
                Some(id) => *id,
                None => {
                    let id = props.add(props.get(f.props).clone().with("rank", n as i64));
                    ranked.insert((f.props, n), id);
                    id
                }
            };
        }
        out.push(f);
    }
    out
}

/// Whether a tag is true as imposm3 (and Planetiler's `Parse.bool`) reads booleans: anything but
/// missing, empty, `0`, `false` or `no` (so `tunnel=culvert` is a tunnel).
pub fn truthy(t: &[(&str, &str)], k: &str) -> bool {
    !matches!(v(t, k), None | Some("" | "0" | "false" | "no"))
}

/// `bridge`, `tunnel`, `ford` or none.
pub fn brunnel(bridge: bool, tunnel: bool, ford: bool) -> Option<&'static str> {
    if bridge {
        Some("bridge")
    } else if tunnel {
        Some("tunnel")
    } else if ford {
        Some("ford")
    } else {
        None
    }
}
