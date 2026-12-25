//! The country a point is in (`feature/CountryCoder.java`), from the borders of country-coder
//! (<https://github.com/rapideditor/country-coder>, ISC License, Copyright (c) 2019-2025,
//! Bryan Housel, Quincey Cantrell, Martin Raifer and contributors) as the Protomaps basemap ships
//! them (`borders.json`): each feature with geometry coded by its `iso1A2`, else its `country`.

use std::sync::OnceLock;

use crate::vector::geom::Pt;

struct PolyWithBbox {
    bbox: [f64; 4],
    /// Rings (outer and holes alike: inside is an odd number of crossings).
    rings: Vec<Vec<Pt>>,
}

struct Region {
    code: String,
    bbox: [f64; 4],
    polygons: Vec<PolyWithBbox>,
}

/// Countries' borders, indexed by a 1°×1° lon/lat grid for O(1) candidate lookup.
pub struct Countries {
    regions: Vec<Region>,
    /// Flat 360×180 grid of candidate region indices (in `regions` order).
    grid: Vec<Vec<u16>>,
}

fn crossings(p: Pt, ring: &[Pt]) -> bool {
    let mut c = false;
    for w in ring.windows(2) {
        let (a, b) = (w[0], w[1]);
        if (a[1] > p[1]) != (b[1] > p[1]) && p[0] < (b[0] - a[0]) * (p[1] - a[1]) / (b[1] - a[1]) + a[0] {
            c = !c;
        }
    }
    c
}

#[inline]
fn grid_x(lon: f64) -> usize {
    ((lon + 180.0).floor() as isize).clamp(0, 359) as usize
}

#[inline]
fn grid_y(lat: f64) -> usize {
    ((lat + 90.0).floor() as isize).clamp(0, 179) as usize
}

impl Countries {
    /// From a GeoJSON collection of features with MultiPolygon geometries.
    pub fn from_geojson(s: &str) -> Countries {
        let v: serde_json::Value = serde_json::from_str(s).expect("country borders are GeoJSON");
        let mut regions = vec![];
        let mut grid: Vec<Vec<u16>> = vec![vec![]; 360 * 180];
        for f in v["features"].as_array().into_iter().flatten() {
            let props = &f["properties"];
            let code = props["iso1A2"].as_str().or(props["country"].as_str()).unwrap_or("");
            let coords = &f["geometry"]["coordinates"];
            if code.is_empty() || !coords.is_array() {
                continue;
            }
            let polygons: Vec<PolyWithBbox> = coords
                .as_array()
                .unwrap()
                .iter()
                .filter_map(|poly| {
                    let rings: Vec<Vec<Pt>> = poly
                        .as_array()
                        .into_iter()
                        .flatten()
                        .map(|ring| ring.as_array().into_iter().flatten().map(|p| [p[0].as_f64().unwrap_or(0.0), p[1].as_f64().unwrap_or(0.0)]).collect())
                        .collect();
                    let mut pb = [f64::MAX, f64::MAX, f64::MIN, f64::MIN];
                    for p in rings.iter().flatten() {
                        pb = [pb[0].min(p[0]), pb[1].min(p[1]), pb[2].max(p[0]), pb[3].max(p[1])];
                    }
                    if pb[0] > pb[2] { None } else { Some(PolyWithBbox { bbox: pb, rings }) }
                })
                .collect();
            if polygons.is_empty() {
                continue;
            }
            let mut bbox = [f64::MAX, f64::MAX, f64::MIN, f64::MIN];
            for poly in &polygons {
                bbox = [bbox[0].min(poly.bbox[0]), bbox[1].min(poly.bbox[1]), bbox[2].max(poly.bbox[2]), bbox[3].max(poly.bbox[3])];
            }
            let ridx = regions.len() as u16;
            for poly in &polygons {
                let (x0, x1) = (grid_x(poly.bbox[0]), grid_x(poly.bbox[2]));
                let (y0, y1) = (grid_y(poly.bbox[1]), grid_y(poly.bbox[3]));
                for y in y0..=y1 {
                    let row = y * 360;
                    for x in x0..=x1 {
                        let cell = &mut grid[row + x];
                        if cell.last() != Some(&ridx) {
                            cell.push(ridx);
                        }
                    }
                }
            }
            regions.push(Region { code: code.to_string(), bbox, polygons });
        }
        Countries { regions, grid }
    }

    /// The borders the Protomaps basemap ships.
    pub fn shipped() -> &'static Countries {
        static C: OnceLock<Countries> = OnceLock::new();
        C.get_or_init(|| Countries::from_geojson(include_str!("borders.json")))
    }

    /// The code of the country the point (longitude, latitude) is in.
    pub fn code(&self, p: Pt) -> Option<&str> {
        let cell = &self.grid[grid_y(p[1]) * 360 + grid_x(p[0])];
        for &ridx in cell {
            let r = &self.regions[ridx as usize];
            if p[0] < r.bbox[0] || p[0] > r.bbox[2] || p[1] < r.bbox[1] || p[1] > r.bbox[3] {
                continue;
            }
            if r.polygons.iter().any(|poly| {
                p[0] >= poly.bbox[0]
                    && p[0] <= poly.bbox[2]
                    && p[1] >= poly.bbox[1]
                    && p[1] <= poly.bbox[3]
                    && poly.rings.iter().filter(|ring| crossings(p, ring)).count() % 2 == 1
            }) {
                return Some(r.code.as_str());
            }
        }
        None
    }
}
