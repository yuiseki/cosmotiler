//! Natural Earth in OpenMapTiles, as Planetiler reads it: the oceans, lakes, glaciers, ice
//! shelves, urban areas, rivers and borders it draws up to zoom 5 (borders to 4), and what it
//! joins with OpenStreetMap: the ranks of countries, states and major cities, the zooms of sea
//! names, and the United States (peaks in feet), Great Britain and Ireland (road networks).
//!
//! Places are compared in Web Mercator with the world 1 by 1, as Planetiler does.

use std::collections::{BTreeMap, HashMap};

use super::layer;
use super::util::v;
use crate::vector::geom::{Geom, Polygon, Pt};
use crate::vector::props::Props;
use crate::vector::schema::{Class, Draw, Made};

pub const TABLES: [&str; 22] = [
    "ne_110m_ocean",
    "ne_50m_ocean",
    "ne_10m_ocean",
    "ne_110m_lakes",
    "ne_50m_lakes",
    "ne_10m_lakes",
    "ne_110m_glaciated_areas",
    "ne_50m_glaciated_areas",
    "ne_10m_glaciated_areas",
    "ne_50m_antarctic_ice_shelves_polys",
    "ne_10m_antarctic_ice_shelves_polys",
    "ne_50m_urban_areas",
    "ne_110m_rivers_lake_centerlines",
    "ne_50m_rivers_lake_centerlines",
    "ne_110m_admin_0_boundary_lines_land",
    "ne_50m_admin_0_boundary_lines_land",
    "ne_10m_admin_0_boundary_lines_land",
    "ne_10m_admin_1_states_provinces_lines",
    "ne_10m_admin_0_countries",
    "ne_10m_admin_1_states_provinces",
    "ne_10m_populated_places",
    "ne_10m_geography_marine_polys",
];

/// Longitude/latitude to Web Mercator, the world 1 by 1.
pub fn world(p: Pt) -> Pt {
    let lat = p[1].clamp(-85.051_128_78, 85.051_128_78).to_radians();
    [(p[0] + 180.0) / 360.0, (1.0 - (lat.tan() + 1.0 / lat.cos()).ln() / std::f64::consts::PI) / 2.0]
}

/// 50 km at the equator, the world being 1.
pub fn join_distance() -> f64 {
    50_000.0 / 40_075_016.685_578_49
}

/// Polygons in world coordinates, with their edges in horizontal bands for point-in-polygon.
#[derive(Debug, Default)]
pub struct Region {
    bbox: [f64; 4],
    edges: Vec<(Pt, Pt)>,
    bands: Vec<Vec<u32>>,
}

const BANDS: usize = 256;

impl Region {
    pub fn new(polys: &[Polygon]) -> Region {
        let mut edges = vec![];
        let mut b = [f64::MAX, f64::MAX, f64::MIN, f64::MIN];
        for (o, holes) in polys {
            for ring in std::iter::once(o).chain(holes) {
                let w: Vec<Pt> = ring.iter().map(|&p| world(p)).collect();
                for p in &w {
                    b = [b[0].min(p[0]), b[1].min(p[1]), b[2].max(p[0]), b[3].max(p[1])];
                }
                edges.extend(w.windows(2).map(|e| (e[0], e[1])));
            }
        }
        let mut r = Region { bbox: b, edges, bands: vec![vec![]; BANDS] };
        let h = (b[3] - b[1]).max(f64::MIN_POSITIVE);
        for (i, (a, c)) in r.edges.iter().enumerate() {
            let band = |y: f64| (((y - b[1]) / h * BANDS as f64) as usize).min(BANDS - 1);
            for k in band(a[1].min(c[1]))..=band(a[1].max(c[1])) {
                r.bands[k].push(i as u32);
            }
        }
        r
    }

    pub fn in_bbox(&self, p: Pt) -> bool {
        p[0] >= self.bbox[0] && p[0] <= self.bbox[2] && p[1] >= self.bbox[1] && p[1] <= self.bbox[3]
    }

    /// Whether a point (world coordinates) is inside.
    pub fn contains(&self, p: Pt) -> bool {
        if !self.in_bbox(p) {
            return false;
        }
        let h = (self.bbox[3] - self.bbox[1]).max(f64::MIN_POSITIVE);
        let k = (((p[1] - self.bbox[1]) / h * BANDS as f64) as usize).min(BANDS - 1);
        let mut c = false;
        for &i in &self.bands[k] {
            let (a, b) = self.edges[i as usize];
            if (a[1] > p[1]) != (b[1] > p[1]) && p[0] < (b[0] - a[0]) * (p[1] - a[1]) / (b[1] - a[1]) + a[0] {
                c = !c;
            }
        }
        c
    }

    /// The distance from a point (world coordinates) to the region, 0 inside.
    pub fn distance(&self, p: Pt) -> f64 {
        if self.contains(p) {
            return 0.0;
        }
        self.edges
            .iter()
            .map(|(a, b)| {
                let (dx, dy) = (b[0] - a[0], b[1] - a[1]);
                let l2 = dx * dx + dy * dy;
                let t = if l2 > 0.0 { (((p[0] - a[0]) * dx + (p[1] - a[1]) * dy) / l2).clamp(0.0, 1.0) } else { 0.0 };
                ((a[0] + t * dx - p[0]).powi(2) + (a[1] + t * dy - p[1]).powi(2)).sqrt()
            })
            .fold(f64::MAX, f64::min)
    }
}

/// A country or state: its name and rank.
#[derive(Debug, Clone, PartialEq)]
pub struct Ranked {
    pub name: Option<String>,
    pub rank: i64,
}

#[derive(Debug)]
pub struct City {
    at: Pt,
    name: Option<String>,
    wikidata: Option<String>,
    scale_rank: i64,
    names: Vec<String>,
}

/// What OpenMapTiles joins with OpenStreetMap, kept while Natural Earth is read.
#[derive(Debug, Default)]
pub struct Index {
    /// Each polygon of a country on its own, as in Planetiler's index.
    countries: Vec<(Region, Ranked)>,
    states: Vec<(Region, Ranked)>,
    cities: Vec<City>,
    city_cells: HashMap<(i64, i64), Vec<u32>>,
    marine: BTreeMap<String, (Region, i64)>,
    pub us: Option<Region>,
    pub gb: Option<Region>,
    pub ie: Option<Region>,
}

fn num(t: &[(&str, &str)], k: &str) -> Option<f64> {
    v(t, k).and_then(|x| x.trim().parse::<f64>().ok())
}

fn rank_of(ranks: &[f64], max: i64) -> i64 {
    if ranks.is_empty() { max } else { (ranks.iter().sum::<f64>() / ranks.len() as f64).ceil() as i64 }
}

/// Lower case with runs of white space as one space, as Planetiler keys sea names.
fn marine_key(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ").to_lowercase()
}

impl Index {
    pub fn keep(&mut self, table: &str, t: &[(&str, &str)], geom: &[Geom]) {
        let polys: Vec<Polygon> = geom.iter().flat_map(|g| if let Geom::Area(ps) = g { ps.clone() } else { vec![] }).collect();
        match table {
            "ne_10m_admin_0_countries" => {
                let ranked = Ranked { name: v(t, "name").map(str::to_string), rank: rank_of(&[num(t, "scalerank").unwrap_or(0.0), num(t, "labelrank").unwrap_or(0.0)], 6) };
                for p in &polys {
                    self.countries.push((Region::new(std::slice::from_ref(p)), ranked.clone()));
                }
                match v(t, "iso_a2") {
                    Some("US") => self.us = Some(Region::new(&polys)),
                    Some("GB") => self.gb = Some(Region::new(&polys)),
                    Some("IE") => self.ie = Some(Region::new(&polys)),
                    _ => {}
                }
            }
            "ne_10m_admin_1_states_provinces" => {
                if let (Some(s), Some(l)) = (num(t, "scalerank"), num(t, "labelrank"))
                    && s <= 6.0
                    && l <= 7.0
                {
                    let ranked = Ranked { name: v(t, "name").map(str::to_string), rank: rank_of(&[s, l, num(t, "datarank").unwrap_or(0.0)], 6) };
                    for p in &polys {
                        self.states.push((Region::new(std::slice::from_ref(p)), ranked.clone()));
                    }
                }
            }
            "ne_10m_populated_places" => {
                let Some(Geom::Point(p)) = geom.first() else { return };
                let mut names: Vec<String> = vec![];
                for k in ["name", "namealt", "meganame", "name_en", "nameascii"] {
                    if let Some(n) = v(t, k) {
                        let l = n.to_lowercase();
                        if !names.contains(&l) {
                            names.push(l);
                        }
                    }
                }
                let at = world(*p);
                let d = join_distance();
                self.city_cells.entry(((at[0] / d).floor() as i64, (at[1] / d).floor() as i64)).or_default().push(self.cities.len() as u32);
                self.cities.push(City {
                    at,
                    name: v(t, "name").map(str::to_string),
                    wikidata: v(t, "wikidataid").map(str::to_string),
                    scale_rank: num(t, "scalerank").unwrap_or(0.0) as i64,
                    names,
                });
            }
            "ne_10m_geography_marine_polys" => {
                if let (Some(name), Some(rank)) = (v(t, "name"), num(t, "scalerank")) {
                    self.marine.insert(marine_key(name), (Region::new(&polys), rank as i64));
                }
            }
            _ => {}
        }
    }

    /// The country a point (longitude/latitude) is in, else the nearest of those whose box it is in.
    pub fn country(&self, at: Pt) -> Option<&Ranked> {
        let p = world(at);
        let cands: Vec<&(Region, Ranked)> = self.countries.iter().filter(|(r, _)| r.in_bbox(p)).collect();
        if cands.len() == 1 {
            return Some(&cands[0].1);
        }
        if let Some((_, c)) = cands.iter().find(|(r, _)| r.contains(p)) {
            return Some(c);
        }
        cands.iter().map(|(r, c)| (r.distance(p), c)).min_by(|a, b| a.0.total_cmp(&b.0)).map(|(_, c)| c)
    }

    /// The state a point is in (of those Planetiler keeps: scale rank 6 and label rank 7 at most).
    pub fn state(&self, at: Pt) -> Option<&Ranked> {
        let p = world(at);
        self.states.iter().find(|(r, _)| r.contains(p)).map(|(_, s)| s)
    }

    /// The rank of a city, town or village from a Natural Earth place within 50 km with the
    /// same Wikidata item or name.
    pub fn city_rank(&self, at: Pt, t: &[(&str, &str)]) -> Option<i64> {
        let p = world(at);
        let d = join_distance();
        let (cx, cy) = ((p[0] / d).floor() as i64, (p[1] / d).floor() as i64);
        let mut near: Vec<u32> = vec![];
        for dx in -1..=1 {
            for dy in -1..=1 {
                if let Some(v) = self.city_cells.get(&(cx + dx, cy + dy)) {
                    near.extend(v.iter().filter(|&&i| {
                        let c = &self.cities[i as usize].at;
                        (c[0] - p[0]).hypot(c[1] - p[1]) <= d
                    }));
                }
            }
        }
        near.sort_unstable();
        let raw = v(t, "name").unwrap_or("");
        let name = raw.to_lowercase();
        let name_en = v(t, "name:en").unwrap_or("").to_lowercase();
        let plain = strip_accents(raw);
        let wikidata = v(t, "wikidata").unwrap_or("");
        near.into_iter()
            .map(|i| &self.cities[i as usize])
            .find(|c| c.wikidata.as_deref() == Some(wikidata) || c.names.contains(&name) || c.names.contains(&name_en) || c.name.as_deref() == Some(plain.as_str()))
            .map(|c| if c.scale_rank <= 5 { c.scale_rank + 1 } else { c.scale_rank })
    }

    /// The scale rank of the Natural Earth sea a sea name (point) matches, by name, English or
    /// Spanish name, or a name it begins, within 50 km.
    pub fn marine_rank(&self, at: Pt, t: &[(&str, &str)]) -> Option<i64> {
        let name = v(t, "name").unwrap_or("").to_lowercase();
        let by = |k: &str| self.marine.get(&v(t, k).unwrap_or("").to_lowercase());
        let (region, rank) = self
            .marine
            .get(&name)
            .or_else(|| by("name:en"))
            .or_else(|| by("name:es"))
            .or_else(|| self.marine.range(name.clone()..).next().filter(|(k, _)| k.starts_with(&name)).map(|(_, v)| v))?;
        (region.distance(world(at)) <= join_distance()).then_some(*rank)
    }

    pub fn in_region(region: &Option<Region>, at: Pt) -> bool {
        region.as_ref().is_some_and(|r| r.contains(world(at)))
    }
}

/// Java's `StringUtils.stripAccents` for the Latin letters: accents taken away.
pub fn strip_accents(s: &str) -> String {
    const FROM: &str = "ÀÁÂÃÄÅàáâãäåÇçÈÉÊËèéêëÌÍÎÏìíîïÑñÒÓÔÕÖòóôõöÙÚÛÜùúûüÝýÿĀāĂăĄąĆćĈĉĊċČčĎďĒēĔĕĖėĘęĚěĜĝĞğĠġĢģĤĥĨĩĪīĬĭĮįİĴĵĶķĹĺĻļĽľŃńŅņŇňŌōŎŏŐőŔŕŖŗŘřŚśŜŝŞşŠšŢţŤťŨũŪūŬŭŮůŰűŲųŴŵŶŷŸŹźŻżŽžŁłǍǎǏǐǑǒǓǔȘșȚțẞ";
    const TO: &str = "AAAAAAaaaaaaCcEEEEeeeeIIIIiiiiNnOOOOOoooooUUUUuuuuYyyAaAaAaCcCcCcCcDdEeEeEeEeEeGgGgGgGgHhIiIiIiIiIJjKkLlLlLlNnNnNnOoOoOoRrRrRrSsSsSsSsTtTtUuUuUuUuUuUuWwYyYZzZzZzLlAaIiOoUuSsTtẞ";
    s.chars().filter(|c| !('\u{0300}'..='\u{036F}').contains(c)).map(|c| FROM.chars().position(|f| f == c).and_then(|i| TO.chars().nth(i)).unwrap_or(c)).collect()
}

static GLOBAL_PX: [(u8, f64); 1] = [(u8::MAX, 0.0)];

fn class(name: &str, p: Props, min: u8, max: u8) -> Class {
    Class { layer: layer(name), props: p, min, max, min_px: None }
}

/// What a Natural Earth record draws.
pub fn draw(table: &str, t: &[(&str, &str)]) -> Made {
    let poly = |name: &str, p: Props, min: u8, max: u8| vec![(class(name, p, min, max), Draw::Polygon)];
    match table {
        "ne_110m_ocean" => poly("water", Props::new().with("class", "ocean"), 0, 1),
        "ne_50m_ocean" => poly("water", Props::new().with("class", "ocean"), 2, 4),
        "ne_10m_ocean" => poly("water", Props::new().with("class", "ocean"), 5, 5),
        "ne_110m_lakes" => poly("water", Props::new().with("class", "lake"), 0, 1),
        "ne_50m_lakes" => poly("water", Props::new().with("class", "lake"), 2, 3),
        "ne_10m_lakes" => poly("water", Props::new().with("class", "lake"), 4, 5),
        "ne_110m_glaciated_areas" => poly("landcover", Props::new().with("class", "ice").with("subclass", "glacier"), 0, 1),
        "ne_50m_glaciated_areas" => poly("landcover", Props::new().with("class", "ice").with("subclass", "glacier"), 2, 4),
        "ne_10m_glaciated_areas" => poly("landcover", Props::new().with("class", "ice").with("subclass", "glacier"), 5, 6),
        "ne_50m_antarctic_ice_shelves_polys" => poly("landcover", Props::new().with("class", "ice").with("subclass", "ice_shelf"), 2, 4),
        "ne_10m_antarctic_ice_shelves_polys" => poly("landcover", Props::new().with("class", "ice").with("subclass", "ice_shelf"), 5, 6),
        "ne_50m_urban_areas" => {
            let min = if num(t, "scalerank").is_some_and(|s| s <= 2.0) { 4 } else { 5 };
            poly("landuse", Props::new().with("class", "residential"), min, 5)
        }
        "ne_110m_rivers_lake_centerlines" | "ne_50m_rivers_lake_centerlines" if v(t, "featurecla") == Some("River") => {
            let (min, max) = if table.starts_with("ne_110m") { (3, 3) } else { (4, 5) };
            vec![(class("waterway", Props::new().with("class", "river"), min, max), Draw::Line)]
        }
        "ne_110m_admin_0_boundary_lines_land" | "ne_50m_admin_0_boundary_lines_land" | "ne_10m_admin_0_boundary_lines_land" | "ne_10m_admin_1_states_provinces_lines" => {
            let disputed = v(t, "featurecla").is_some_and(|f| f.starts_with("Disputed"));
            let info = match table {
                "ne_110m_admin_0_boundary_lines_land" => Some((2, 0, 0)),
                "ne_50m_admin_0_boundary_lines_land" => Some((2, 1, 3)),
                "ne_10m_admin_0_boundary_lines_land" => {
                    let (l, r) = (v(t, "adm0_left"), v(t, "adm0_right"));
                    let ss_ke = disputed && matches!((l, r), (Some("South Sudan"), Some("Kenya")) | (Some("Kenya"), Some("South Sudan")));
                    if ss_ke {
                        Some((2, 1, 4))
                    } else if v(t, "featurecla") == Some("Lease limit") {
                        None
                    } else {
                        Some((2, 4, 4))
                    }
                }
                _ => match num(t, "min_zoom") {
                    Some(z) if z <= 7.0 => Some((4, 1, 4)),
                    Some(z) if z <= 7.7 => Some((4, 4, 4)),
                    _ => None,
                },
            };
            let Some((level, min, max)) = info else { return vec![] };
            let p = Props::new().with("admin_level", level as i64).with("disputed", disputed as i64).with("maritime", 0i64);
            vec![(Class { layer: layer("boundary"), props: p, min, max, min_px: Some(&GLOBAL_PX) }, Draw::Line)]
        }
        _ => vec![],
    }
}
