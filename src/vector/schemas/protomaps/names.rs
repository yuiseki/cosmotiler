//! Names as the Protomaps basemap writes them (`names/OsmNames.java`, `Script.java`,
//! `ScriptSegmenter.java`): `name` split by script into `name`, `name2` and `name3` with
//! `script`, `script2` and `script3` when not Latin, the `name:xx` of 41 languages, and `name:zh`
//! as both Chinese forms when they are missing.
//!
//! Characters are looked at as Java does, one UTF-16 unit at a time: characters beyond the Basic
//! Multilingual Plane count as of no script. Not written: the `pgf:` encodings of Devanagari
//! names (a font shaping engine of its own).

use super::scripts::{NAMES, RANGES};
use crate::vector::props::Props;

/// The script of a character, none for Common, Inherited, Unknown and beyond the BMP.
pub fn char_script(c: char) -> Option<u8> {
    let c = c as u32;
    if c > 0xFFFF {
        return None;
    }
    let c = c as u16;
    let i = RANGES.partition_point(|r| r.1 < c);
    RANGES.get(i).filter(|r| r.0 <= c).map(|r| r.2)
}

/// The script of a text as Protomaps names it: "Latin", "Han", ..., "Mixed", "Mixed-Japanese", or
/// "Generic" when no character has one.
pub fn script(text: &str) -> &'static str {
    let mut overall = None;
    for s in text.chars().filter_map(char_script) {
        match overall {
            None => overall = Some(s),
            Some(o) if o != s => {
                let japanese = text.chars().filter_map(char_script).any(|s| matches!(NAMES[s as usize], "Katakana" | "Hiragana"));
                return if japanese { "Mixed-Japanese" } else { "Mixed" };
            }
            _ => {}
        }
    }
    overall.map_or("Generic", |s| NAMES[s as usize])
}

/// Java's `Character.isWhitespace`, as `String.strip` uses it.
fn java_space(c: char) -> bool {
    matches!(c, '\t' | '\n' | '\u{0B}' | '\u{0C}' | '\r' | '\u{1C}'..='\u{1F}') || (c.is_whitespace() && !matches!(c, '\u{A0}' | '\u{2007}' | '\u{202F}' | '\u{85}'))
}

fn strip(s: &str) -> &str {
    s.trim_matches(java_space)
}

fn utf16_len(s: &str) -> usize {
    s.encode_utf16().count()
}

/// A segment without a dangling separator at its end, nor zero-width spaces.
fn clean(input: &str) -> String {
    let mut r = strip(input);
    if let Some(x) = r.strip_suffix(['/', '-', ';', '(', ',']) {
        r = strip(x);
    }
    if r.ends_with(')') && !r.contains('(') {
        r = strip(&r[..r.len() - 1]);
    }
    r.replace('\u{200B}', "")
}

fn should_segment(line: &str) -> bool {
    let mut line = line;
    for suffix in [" I", "-I", " V", "-V"] {
        if line.ends_with(suffix) {
            line = &line[..line.len() - 2];
            break;
        }
    }
    for suffix in [" II", "-II", " IV", "-IV", " VI", "-VI"] {
        if line.ends_with(suffix) {
            line = &line[..line.len() - 3];
            break;
        }
    }
    for suffix in [" III", "-III"] {
        if line.ends_with(suffix) {
            line = &line[..line.len() - 4];
            break;
        }
    }
    let mut scripts: Vec<&str> = line.chars().filter_map(char_script).map(|s| NAMES[s as usize]).collect();
    scripts.sort_unstable();
    scripts.dedup();
    let has = |s: &str| scripts.contains(&s);
    if scripts.len() == 2 && has("Han") && (has("Hiragana") || has("Katakana")) {
        return false;
    }
    if scripts.len() == 3 && has("Han") && has("Hiragana") && has("Katakana") {
        return false;
    }
    scripts.len() > 1
}

/// A name split where its script changes (`ScriptSegmenter.segmentByScript`): one segment when
/// it is of one script (Japanese mixing kanji and kana counting as one), or when splitting gives
/// a script twice or a segment of one character.
pub fn segments(input: &str) -> Vec<String> {
    if input.is_empty() {
        return vec![];
    }
    if !should_segment(input) {
        return vec![input.to_string()];
    }
    let mut out = vec![];
    let mut current = String::new();
    let mut current_script = input.chars().next().and_then(char_script);
    for c in input.chars() {
        let s = char_script(c);
        if current_script.is_none() {
            current_script = s;
            current.push(c);
        } else if s == current_script || s.is_none() {
            current.push(c);
        } else {
            if !current.is_empty() {
                let seg = clean(&current);
                if !seg.is_empty() {
                    out.push(seg);
                }
            }
            current.clear();
            current.push(c);
            current_script = s;
        }
    }
    if !current.is_empty() {
        let seg = clean(&current);
        if !seg.is_empty() {
            out.push(seg);
        }
    }
    let mut seen = vec![];
    let repeated = out.iter().any(|s| {
        let sc = script(s);
        let r = seen.contains(&sc);
        seen.push(sc);
        r
    });
    if repeated || out.iter().any(|s| utf16_len(s) == 1) {
        return vec![input.to_string()];
    }
    out
}

/// The languages Protomaps writes `name:xx` for.
pub const LANGUAGE_KEYS: [&str; 41] = [
    "name:ar",
    "name:cs",
    "name:bg",
    "name:da",
    "name:de",
    "name:el",
    "name:en",
    "name:es",
    "name:et",
    "name:fa",
    "name:fi",
    "name:fr",
    "name:ga",
    "name:he",
    "name:hi",
    "name:hr",
    "name:hu",
    "name:id",
    "name:it",
    "name:ja",
    "name:ko",
    "name:lt",
    "name:lv",
    "name:ne",
    "name:nl",
    "name:no",
    "name:mr",
    "name:mt",
    "name:pl",
    "name:pt",
    "name:ro",
    "name:ru",
    "name:sk",
    "name:sl",
    "name:sv",
    "name:tr",
    "name:uk",
    "name:ur",
    "name:vi",
    "name:zh-Hans",
    "name:zh-Hant",
];

const NAME_KEYS: [(&str, &str); 3] = [("name", "script"), ("name2", "script2"), ("name3", "script3")];

/// Writes an object's names from zoom `min` (`OsmNames.setOsmNames`).
pub fn set_names(p: &mut Props, t: &[(&str, &str)], min: u8) {
    for (k, v) in t {
        if *k == "name" {
            for (seg, (nk, sk)) in segments(v).iter().zip(NAME_KEYS) {
                p.set(nk, seg.as_str(), min);
                let s = script(seg);
                if s != "Latin" && s != "Generic" {
                    p.set(sk, s, min);
                }
            }
        }
        if let Some(key) = LANGUAGE_KEYS.iter().find(|l| *l == k) {
            p.set(key, *v, min);
        }
    }
    if let Some(zh) = t.iter().find(|(k, _)| *k == "name:zh").map(|(_, v)| *v) {
        for key in ["name:zh-Hant", "name:zh-Hans"] {
            if !t.iter().any(|(k, _)| *k == key) {
                p.set(key, zh, min);
            }
        }
    }
}

/// Whether Java's `NumberFormat.getInstance()` (English) reads the whole of `s` as a number.
fn all_number(s: &str) -> bool {
    let b = s.strip_prefix('-').unwrap_or(s);
    let (int, frac) = match b.split_once('.') {
        Some((i, f)) => (i, Some(f)),
        None => (b, None),
    };
    !int.is_empty()
        && int.chars().next().is_some_and(|c| c.is_ascii_digit())
        && int.chars().all(|c| c.is_ascii_digit() || c == ',')
        && frac.is_none_or(|f| f.chars().all(|c| c.is_ascii_digit()))
}

/// Writes `ref` when shorter than 5 characters and not a number (`OsmNames.setOsmRefs`; its
/// `ref:*` keys are not written: attribute keys here are a fixed table).
pub fn set_refs(p: &mut Props, t: &[(&str, &str)], min: u8) {
    if let Some(r) = t.iter().find(|(k, _)| *k == "ref").map(|(_, v)| *v)
        && utf16_len(r) < 5
        && !all_number(r)
    {
        p.set("ref", r, min);
    }
}
