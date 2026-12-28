//! `buildings` (`layers/Buildings.java`): buildings from zoom 11 and their parts from 14, with
//! heights rounded below zoom 15, and house numbers at 15.

use super::{ONE_PX, class, layer, parse_double, parse_int, v};
use crate::vector::props::{Props, TileProps};
use crate::vector::schema::{Draw, Made, Shape};
use crate::vector::tiler::{TileFeature, TileGeom};

/// "89,10" to "89.10": a comma before one or two digits (and a unit) at the end.
fn sanitize(s: &str) -> String {
    let b = s.as_bytes();
    for (i, &c) in b.iter().enumerate() {
        if c != b',' {
            continue;
        }
        let rest = &s[i + 1..];
        let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
        if !(1..=2).contains(&digits) {
            continue;
        }
        let tail = rest[digits..].trim_start_matches(char::is_whitespace);
        if tail.chars().all(|c| c.is_ascii_alphabetic()) {
            return format!("{}.{}", &s[..i], rest);
        }
    }
    s.to_string()
}

/// 3 m a level (at least one) and 2 more.
pub fn height_of_levels(levels: f64) -> f64 {
    levels.max(1.0) * 3.0 + 2.0
}

/// (height, min_height): `height`, else that of the levels.
pub fn heights(height: Option<&str>, levels: Option<&str>, min_height: Option<&str>) -> (Option<f64>, Option<f64>) {
    let h = height.and_then(|h| parse_double(Some(&sanitize(h)))).or_else(|| parse_double(levels).map(height_of_levels));
    (h, min_height.and_then(|m| parse_double(Some(&sanitize(m)))))
}

fn yes(t: &[(&str, &str)], k: &str) -> bool {
    v(t, k).is_some_and(|x| x != "no")
}

pub fn make(t: &[(&str, &str)], s: Shape, out: &mut Made) {
    if s.polygon && (yes(t, "building") || yes(t, "building:part")) {
        let (h, mh) = heights(v(t, "height"), v(t, "building:levels"), v(t, "min_height"));
        let part = v(t, "building:part").is_some();
        let mut p = Props::new().with("kind", if part { "building_part" } else { "building" });
        if let Some(l) = parse_int(v(t, "layer")) {
            p.set("layer", l, 13);
        }
        if let Some(h) = h {
            p.set("height", h, 0);
        }
        p.set("sort_rank", 400i64, 0);
        if part {
            p.set("kind_detail", v(t, "building:part").unwrap_or(""), 0);
            if let Some(mh) = mh {
                p.set("min_height", mh, 0);
            }
        }
        out.push((class("buildings", p, if part { 14 } else { 11 }, 15, &ONE_PX), Draw::Polygon));
    }
    if let Some(n) = v(t, "addr:housenumber") {
        let draw = if s.point {
            Draw::Point
        } else if s.polygon {
            Draw::Centroid
        } else {
            return;
        };
        let mut p = Props::new().with("addr_housenumber", n).with("kind", "address");
        // The street groups house numbers in a tile and is then dropped.
        p.set("_partition", v(t, "addr:street").unwrap_or(""), 0);
        out.push((class("buildings", p, 15, 15, &ONE_PX), draw));
    }
}

fn quantize(val: f64, step: f64) -> f64 {
    if val < step { step } else { (val / step).round() * step }
}

/// One house number per number and street in a tile; heights rounded to 20 m up to zoom 12, 10
/// at 13 and 5 at 14.
pub fn tile(zoom: u8, features: Vec<TileFeature>, props: &mut TileProps<'_>) -> Vec<TileFeature> {
    let l = layer("buildings");
    let mut seen = std::collections::HashSet::new();
    // The properties of each height rounded, once: buildings of the same are merged after.
    let mut rounded: std::collections::HashMap<Props, u32> = std::collections::HashMap::new();
    let mut of: std::collections::HashMap<u32, u32> = std::collections::HashMap::new();
    let mut out = Vec::with_capacity(features.len());
    for mut f in features {
        if f.layer != l {
            out.push(f);
            continue;
        }
        if matches!(f.geom, TileGeom::Point(_)) {
            if props.get(f.props).get("addr_housenumber").is_some() && !seen.insert(f.props) {
                continue;
            }
        } else if zoom < 15 {
            if let Some(&id) = of.get(&f.props) {
                f.props = id;
                out.push(f);
                continue;
            }
            let own = f.props;
            let p = props.get(f.props);
            let h = p.float("height").filter(|&x| x > 0.0);
            let mh = p.float("min_height").filter(|&x| x > 0.0);
            if h.is_some() || mh.is_some() {
                let step = match zoom {
                    ..=12 => 20.0,
                    13 => 10.0,
                    _ => 5.0,
                };
                let mut q = p.clone();
                if let Some(h) = h {
                    let min = p.min_of("height").unwrap_or(0);
                    q.set("height", quantize(h, step), min);
                }
                if let Some(mh) = mh {
                    let min = p.min_of("min_height").unwrap_or(0);
                    q.set("min_height", quantize(mh, step), min);
                }
                f.props = match rounded.get(&q) {
                    Some(&id) => id,
                    None => {
                        let id = props.add(q.clone());
                        rounded.insert(q, id);
                        id
                    }
                };
            }
            of.insert(own, f.props);
        }
        out.push(f);
    }
    out
}
