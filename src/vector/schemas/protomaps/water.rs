//! `water` (`layers/Water.java`): the sea from zoom 6 (made from coastlines; below, Natural
//! Earth's oceans and lakes), water polygons from 6, waterways by kind, and labels of named water
//! at a zoom by their area.

use super::names::set_names;
use super::{ANY_SIZE, ONE_PX, class, is, parse_int, v};
use crate::vector::props::Props;
use crate::vector::schema::{Class, Draw, Made, Shape};

/// The sea made from coastlines.
pub fn ocean() -> Class {
    class("water", Props::new().with("kind", "ocean").with("sort_rank", 200i64), 6, 15, &ONE_PX)
}

/// What the ordered rules give.
#[derive(Default)]
struct Rules<'a> {
    kind: Option<&'a str>,
    detail: Option<&'a str>,
    min: Option<i64>,
    keep_polygon: bool,
    name: Option<&'a str>,
    matched: bool,
}

fn rules<'a>(t: &[(&'a str, &'a str)], s: Shape) -> Rules<'a> {
    let mut r = Rules { keep_polygon: true, ..Default::default() };
    let set = |r: &mut Rules<'a>, kind: Option<&'a str>| {
        r.kind = kind;
        r.matched = true;
    };
    if is(t, "natural", &["reef"]) {
        set(&mut r, Some("reef"));
        if is(t, "reef", &["coral", "rock", "sand"]) {
            r.detail = v(t, "reef");
        }
    }
    for (w, min) in [("drain", 15), ("ditch", 15), ("stream", 13), ("river", 9), ("canal", 10)] {
        if is(t, "waterway", &[w]) {
            set(&mut r, Some(w));
            r.min = Some(min);
        }
    }
    if is(t, "waterway", &["canal"]) && is(t, "boat", &["yes"]) {
        r.min = Some(9);
    }
    if is(t, "amenity", &["swimming_pool"]) || is(t, "leisure", &["swimming_pool"]) {
        set(&mut r, Some("swimming_pool"));
    }
    if is(t, "landuse", &["reservoir"]) {
        set(&mut r, Some("lake"));
    }
    if is(t, "landuse", &["basin"]) {
        set(&mut r, Some("basin"));
    }
    if is(t, "natural", &["fjord", "strait", "bay"]) {
        set(&mut r, v(t, "natural"));
        r.keep_polygon = false;
    }
    if is(t, "natural", &["water"]) {
        set(&mut r, Some("water"));
        if is(t, "water", &["basin", "canal", "ditch", "drain", "lake", "river", "stream"]) {
            r.detail = v(t, "water");
        }
        if is(t, "water", &["lagoon", "oxbow", "pond", "reservoir", "wastewater"]) {
            r.detail = Some("lake");
        }
    }
    if is(t, "amenity", &["fountain"]) {
        set(&mut r, Some("fountain"));
    }
    if is(t, "waterway", &["dock"]) {
        set(&mut r, Some("dock"));
    }
    if is(t, "waterway", &["riverbank"]) {
        set(&mut r, Some("riverbank"));
    }
    if is(t, "covered", &["yes"]) {
        set(&mut r, None);
    }
    if is(t, "place", &["sea"]) {
        let en = v(t, "name:en");
        let en_is = |names: &[&str]| en.is_some_and(|n| names.contains(&n));
        if s.polygon {
            set(&mut r, Some("sea"));
            r.keep_polygon = false;
            if en_is(&["North Sea", "Alboran Sea"]) {
                set(&mut r, None);
            }
            if en_is(&["Caspian Sea", "Red Sea", "Persian Gulf", "Sea of Oman", "Gulf of Aden", "Gulf of Thailand", "Sea of Japan"]) {
                r.min = Some(5);
            }
            if en_is(&["Arabian Sea", "Bay of Bengal", "Black Sea"]) {
                r.min = Some(3);
            }
        }
        if en_is(&["North Sea", "Baltic Sea", "Black Sea", "Caspian Sea"]) {
            r.name = en;
            r.matched = true;
        }
        if s.point {
            set(&mut r, Some("sea"));
            r.min = Some(6);
            if en_is(&[
                "North Atlantic Ocean",
                "South Atlantic Ocean",
                "Caribbean Sea",
                "Gulf of Mexico",
                "Mediterranean Sea",
                "North Sea",
                "Philippine Sea",
                "Tasman Sea",
                "Fiji Sea",
                "South China Sea",
                "North Pacific Ocean",
                "South Pacific Ocean",
                "Scotia Sea",
                "Weddell Sea",
                "Indian Ocean",
                "Bering Sea",
                "Gulf of Alaska",
                "Gulf of Guinea",
            ]) {
                r.min = Some(3);
            }
        }
    }
    if is(t, "place", &["ocean"]) {
        set(&mut r, Some("ocean"));
        r.min = Some(0);
    }
    r
}

/// Web Mercator area (world 1 by 1) of 70,000 m² at the equator.
const WORLD_AREA_70K_M2: f64 = 70_000.0 / (40_075_016.685_578_49 * 40_075_016.685_578_49);

pub fn make(t: &[(&str, &str)], s: Shape, out: &mut Made) {
    let r = rules(t, s);
    let Some(kind) = r.kind else { return };
    if !r.matched {
        return;
    }
    // A name given by the rules replaces the object's.
    let renamed: Vec<(&str, &str)>;
    let t = match r.name {
        Some(n) => {
            renamed = t.iter().map(|&(k, x)| if k == "name" { (k, n) } else { (k, x) }).chain(t.iter().all(|(k, _)| *k != "name").then_some(("name", n))).collect();
            renamed.as_slice()
        }
        None => t,
    };
    let layer_attr = parse_int(v(t, "layer"));
    if s.polygon && r.keep_polygon {
        let mut p = Props::new().with("kind", kind);
        if let Some(d) = r.detail {
            p.set("kind_detail", d, 0);
        }
        p.set("sort_rank", 200i64, 0);
        for k in ["bridge", "tunnel"] {
            if let Some(x) = v(t, k) {
                p.set(k, x, 14);
            }
        }
        if let Some(l) = layer_attr {
            p.set("layer", l, 14);
        }
        out.push((class("water", p, 6, 15, &ONE_PX), Draw::Polygon));
    }
    if s.line && !s.polygon {
        let min = r.min.unwrap_or(12);
        let mut p = Props::new().with("kind", kind).with("min_zoom", min + 1);
        if let Some(l) = layer_attr {
            p.set("layer", l, 14);
        }
        p.set("sort_rank", 200i64, 0);
        set_names(&mut p, t, 0);
        out.push((class("water", p, min.clamp(0, 15) as u8, 15, &ANY_SIZE), Draw::Line));
    }
    if s.point {
        let min = r.min.unwrap_or(15);
        let mut p = Props::new().with("kind", kind).with("min_zoom", min + 1);
        set_names(&mut p, t, 0);
        out.push((class("water", p, min.clamp(0, 15) as u8, 15, &ONE_PX), Draw::Point));
    }
    if s.polygon && v(t, "name").is_some() {
        let area = s.area_world / WORLD_AREA_70K_M2;
        let by_area = (6i64..15).find(|i| area > 4f64.powi(15 - *i as i32)).unwrap_or(15);
        let min = r.min.unwrap_or(by_area);
        let mut p = Props::new().with("kind", kind);
        if let Some(d) = r.detail {
            p.set("kind_detail", d, 0);
        }
        p.set("min_zoom", min + 1, 0);
        p.set("sort_rank", 200i64, 0);
        set_names(&mut p, t, 0);
        out.push((class("water", p, min.clamp(0, 15) as u8, 15, &ONE_PX), Draw::PointOnSurface));
    }
}
