//! Lake centerlines from a GeoParquet file in the layout of Planetiler's `lake_centerline.parquet`
//! (OpenMapTiles' osm-lakelines): an `OSM_ID` column of doubles (negative for relations) and a
//! `geometry` column of `geoarrow.linestring` (a list of `x`/`y` structs, in longitude/latitude).
//! OpenMapTiles' `water_name` labels the lakes and bays of those ids along these lines.

use std::collections::HashMap;
use std::path::Path;

use anyhow::{Context, Result, bail};

pub use super::geoparquet::ReadStats;
use super::geoparquet::read_groups;
use crate::vector::geom::{Pt, Rect};

/// The lines of each water, by the OpenStreetMap id of its way or relation (a relation's without
/// its sign, as Planetiler joins them).
pub type Centerlines = HashMap<i64, Vec<Vec<Pt>>>;

/// The lines whose box meets `within` (all of them without it), by their water's id; a water's
/// lines are in the file's order.
pub fn read(path: &Path, within: Option<Rect>) -> Result<(Centerlines, ReadStats)> {
    let (groups, st) = read_groups(path, &["OSM_ID", "geometry.list.element.x", "geometry.list.element.y"], within, |c| {
        let (id, x, y) = (&c[0], &c[1], &c[2]);
        if x.max_rep != 1 {
            bail!("{}: `geometry` is not a geoarrow.linestring (a list of x/y structs)", path.display());
        }
        if x.values.len() != y.values.len() {
            bail!("{}: {} x and {} y", path.display(), x.values.len(), y.values.len());
        }
        // One id a row (none where its definition level is below the column's highest).
        let mut ids = Vec::with_capacity(id.def.len().max(id.values.len()));
        if id.max_def == 0 {
            ids.extend(id.values.iter().map(|v| Some(*v)));
        } else {
            let mut v = 0;
            for &d in &id.def {
                ids.push((d == id.max_def).then(|| {
                    v += 1;
                    id.values[v - 1]
                }));
            }
        }
        // A repetition level of 0 starts a row's line; a point is there at the highest
        // definition level.
        let mut lines: Vec<Vec<Pt>> = vec![];
        let mut v = 0;
        for i in 0..x.def.len() {
            if x.rep[i] == 0 {
                lines.push(vec![]);
            }
            if x.def[i] == x.max_def {
                lines.last_mut().context("a point without a line")?.push([x.values[v], y.values[v]]);
                v += 1;
            }
        }
        if lines.len() != ids.len() {
            bail!("{}: {} ids and {} lines in a row group", path.display(), ids.len(), lines.len());
        }
        Ok(ids.into_iter().zip(lines).collect::<Vec<_>>())
    })?;
    let mut out = Centerlines::new();
    for (id, line) in groups.into_iter().flatten() {
        let Some(id) = id.map(|v| (v as i64).abs()).filter(|v| *v != 0) else { continue };
        let meets = within.is_none_or(|b| {
            let (mut x0, mut y0, mut x1, mut y1) = (f64::MAX, f64::MAX, f64::MIN, f64::MIN);
            for p in &line {
                (x0, y0, x1, y1) = (x0.min(p[0]), y0.min(p[1]), x1.max(p[0]), y1.max(p[1]));
            }
            x0 <= b.x1 && x1 >= b.x0 && y0 <= b.y1 && y1 >= b.y0
        });
        if line.len() >= 2 && meets {
            out.entry(id).or_default().push(line);
        }
    }
    Ok((out, st))
}
