//! The sea from a GeoParquet file of water polygons, in the layout of Planetiler's
//! `water_polygons.parquet` (the OpenStreetMap Data water polygons, split into squares of about
//! 2.8 degrees): a `geometry` column of `geoarrow.polygon` (lists of rings of `x`/`y` structs, in
//! longitude/latitude), and a `bbox` struct whose statistics let row groups beyond the extract be
//! skipped.
//!
//! An extract's coastlines cannot say where its sea ends: land beyond the extract but within the
//! box of its header has no coastline in the file, and the sea made from the coastlines fills it.
//! Water polygons made from the whole planet's coastlines do not.

use std::path::Path;

use anyhow::{Context, Result, bail};

pub use super::geoparquet::ReadStats;
use super::geoparquet::read_groups;
use crate::vector::geom::{Polygon, Pt, Rect, signed_area};

const X: &str = "geometry.list.element.list.element.x";
const Y: &str = "geometry.list.element.list.element.y";

/// The squares of the file's split (the tiles of zoom 7) that a box meets, as one box around them
/// and it.
pub fn squares(b: &Rect) -> Rect {
    use crate::core::projection::WebMercator;
    let n = 128.0;
    let (x0, x1, y0, y1) = WebMercator::tile_range(7, [b.x0, b.y0, b.x1, b.y1]);
    let lon = |x: u32| f64::from(x) / n * 360.0 - 180.0;
    let lat = |y: u32| (std::f64::consts::PI * (2.0 * f64::from(y) / n - 1.0)).sinh().atan().to_degrees();
    Rect { x0: lon(x0).min(b.x0), y0: lat(y0).min(b.y0), x1: lon(x1 + 1).max(b.x1), y1: lat(y1 + 1).max(b.y1) }
}

/// The polygons whose exterior's box meets `within` (all of them without it), exteriors
/// counter-clockwise and holes clockwise. They are not cut to `within`.
pub fn read(path: &Path, within: Option<Rect>) -> Result<(Vec<Polygon>, ReadStats)> {
    let (groups, st) = read_groups(path, &[X, Y], within, |c| {
        let (x, y) = (&c[0], &c[1]);
        if x.max_rep != 2 {
            bail!("{}: `geometry` is not a geoarrow.polygon (a list of rings of x/y structs)", path.display());
        }
        if x.values.len() != y.values.len() {
            bail!("{}: {} x and {} y", path.display(), x.values.len(), y.values.len());
        }
        polygons(&x.values, &y.values, &x.def, &x.rep, x.max_def, within).with_context(|| format!("in {}", path.display()))
    })?;
    Ok((groups.into_iter().flatten().collect(), st))
}

/// The polygons of one column chunk's levels: a repetition level of 0 starts a polygon, 1 a ring,
/// and a point is there when the definition level is the column's highest.
fn polygons(xs: &[f64], ys: &[f64], def: &[i16], rep: &[i16], max_def: i16, within: Option<Rect>) -> Result<Vec<Polygon>> {
    let mut out = vec![];
    let mut rings: Vec<Vec<Pt>> = vec![];
    let mut v = 0;
    let mut finish = |rings: &mut Vec<Vec<Pt>>| {
        rings.retain(|r| r.len() >= 4);
        if rings.is_empty() {
            return;
        }
        let mut it = std::mem::take(rings).into_iter();
        let mut outer = it.next().unwrap();
        let meets = within.is_none_or(|b| {
            let (mut x0, mut y0, mut x1, mut y1) = (f64::MAX, f64::MAX, f64::MIN, f64::MIN);
            for p in &outer {
                (x0, y0, x1, y1) = (x0.min(p[0]), y0.min(p[1]), x1.max(p[0]), y1.max(p[1]));
            }
            x0 <= b.x1 && x1 >= b.x0 && y0 <= b.y1 && y1 >= b.y0
        });
        if !meets {
            return;
        }
        if signed_area(&outer) < 0.0 {
            outer.reverse();
        }
        let holes: Vec<Vec<Pt>> = it
            .map(|mut h| {
                if signed_area(&h) > 0.0 {
                    h.reverse();
                }
                h
            })
            .collect();
        out.push((outer, holes));
    };
    for i in 0..def.len() {
        if rep[i] == 0 {
            finish(&mut rings);
        }
        if rep[i] <= 1 && def[i] >= max_def - 1 {
            rings.push(vec![]);
        }
        if def[i] == max_def {
            rings.last_mut().context("a point without a ring")?.push([xs[v], ys[v]]);
            v += 1;
        }
    }
    finish(&mut rings);
    for (o, hs) in &mut out {
        for r in std::iter::once(o).chain(hs.iter_mut()) {
            if r.first() != r.last() {
                r.push(r[0]);
            }
        }
    }
    Ok(out)
}
