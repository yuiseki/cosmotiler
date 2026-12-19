//! `housenumber`: house numbers at zoom 14, one of each per street in a tile.

use std::collections::HashMap;

use super::util::v;
use super::{Geom, layer};
use crate::vector::props::{Props, TileProps};
use crate::vector::schema::{Class, Draw, Made};
use crate::vector::tiler::TileFeature;

/// `1;3;5` as `1–5`, `2a;2c` as `2a–2c`.
pub fn display(n: &str) -> String {
    if !n.contains(';') {
        return n.to_string();
    }
    let parts: Vec<&str> = n.split(';').map(|s| s.trim_matches(|c: char| c <= ' ')).filter(|s| !s.is_empty()).collect();
    if parts.is_empty() {
        return n.to_string();
    }
    if n.chars().any(|c| !(c.is_ascii_digit() || c == ';')) {
        return format!("{}–{}", parts[0], parts[parts.len() - 1]);
    }
    let nums: Option<Vec<u64>> = parts.iter().map(|s| s.parse().ok()).collect();
    match nums {
        Some(ns) => format!("{}–{}", ns.iter().min().unwrap(), ns.iter().max().unwrap()),
        None => n.to_string(),
    }
}

pub(super) fn make(t: &[(&str, &str)], g: Geom, out: &mut Made) {
    if g == Geom::Line {
        return;
    }
    let Some(raw) = v(t, "addr:housenumber") else { return };
    let n = display(raw);
    let partition = format!("{}{}{}", v(t, "addr:street").unwrap_or(""), v(t, "addr:block_number").unwrap_or(""), n);
    let p = Props::new().with("housenumber", n).with("_partition", partition).with("_has_name", v(t, "name").is_some());
    let draw = if g == Geom::Point { Draw::Point } else { Draw::CentroidIfConvex };
    out.push((Class { layer: layer("housenumber"), props: p, min: 14, max: u8::MAX, min_px: None }, draw));
}

/// One house number of each street (and block) in the tile: the first without a name, else the first.
pub(super) fn tile(features: Vec<TileFeature>, props: &TileProps<'_>) -> Vec<TileFeature> {
    let l = layer("housenumber");
    if !features.iter().any(|f| f.layer == l) {
        return features;
    }
    let mut out = Vec::with_capacity(features.len());
    let mut seen: HashMap<&str, usize> = HashMap::new();
    for f in features {
        if f.layer != l {
            out.push(f);
            continue;
        }
        let p = props.get(f.props);
        let key = p.str("_partition").unwrap_or("");
        match seen.get(key) {
            None => {
                seen.insert(key, out.len());
                out.push(f);
            }
            Some(&i) => {
                if p.bool("_has_name") == Some(false) && props.get(out[i].props).bool("_has_name") == Some(true) {
                    out[i] = f;
                }
            }
        }
    }
    out
}
