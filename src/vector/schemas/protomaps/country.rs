//! The country a point is in (`feature/CountryCoder.java`), from the borders of country-coder
//! (<https://github.com/rapideditor/country-coder>, ISC License, Copyright (c) 2019-2025,
//! Bryan Housel, Quincey Cantrell, Martin Raifer and contributors) as the Protomaps basemap ships
//! them (`borders.json`): each feature with geometry coded by its `iso1A2`, else its `country`.

use std::sync::OnceLock;

use crate::vector::geom::Pt;

struct Region {
    code: String,
    bbox: [f64; 4],
    /// Rings (outer and holes alike: inside is an odd number of crossings).
    polygons: Vec<Vec<Vec<Pt>>>,
}

/// Countries' borders.
pub struct Countries {
    regions: Vec<Region>,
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

impl Countries {
    /// From a GeoJSON collection of features with MultiPolygon geometries.
    pub fn from_geojson(s: &str) -> Countries {
        let v: serde_json::Value = serde_json::from_str(s).expect("country borders are GeoJSON");
        let mut regions = vec![];
        for f in v["features"].as_array().into_iter().flatten() {
            let props = &f["properties"];
            let code = props["iso1A2"].as_str().or(props["country"].as_str()).unwrap_or("");
            let coords = &f["geometry"]["coordinates"];
            if code.is_empty() || !coords.is_array() {
                continue;
            }
            let polygons: Vec<Vec<Vec<Pt>>> = coords
                .as_array()
                .unwrap()
                .iter()
                .map(|poly| {
                    poly.as_array()
                        .into_iter()
                        .flatten()
                        .map(|ring| ring.as_array().into_iter().flatten().map(|p| [p[0].as_f64().unwrap_or(0.0), p[1].as_f64().unwrap_or(0.0)]).collect())
                        .collect()
                })
                .collect();
            let mut bbox = [f64::MAX, f64::MAX, f64::MIN, f64::MIN];
            for p in polygons.iter().flatten().flatten() {
                bbox = [bbox[0].min(p[0]), bbox[1].min(p[1]), bbox[2].max(p[0]), bbox[3].max(p[1])];
            }
            if polygons.is_empty() {
                continue;
            }
            regions.push(Region { code: code.to_string(), bbox, polygons });
        }
        Countries { regions }
    }

    /// The borders the Protomaps basemap ships.
    pub fn shipped() -> &'static Countries {
        static C: OnceLock<Countries> = OnceLock::new();
        C.get_or_init(|| Countries::from_geojson(include_str!("borders.json")))
    }

    /// The code of the country the point (longitude, latitude) is in.
    pub fn code(&self, p: Pt) -> Option<&str> {
        self.regions
            .iter()
            .filter(|r| p[0] >= r.bbox[0] && p[0] <= r.bbox[2] && p[1] >= r.bbox[1] && p[1] <= r.bbox[3])
            .find(|r| r.polygons.iter().any(|rings| rings.iter().filter(|ring| crossings(p, ring)).count() % 2 == 1))
            .map(|r| r.code.as_str())
    }
}
