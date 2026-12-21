//! The sea from a GeoParquet file of water polygons, in the layout of Planetiler's
//! `water_polygons.parquet` (the OpenStreetMap Data water polygons, split into squares of about
//! 2.8 degrees): a `geometry` column of `geoarrow.polygon` (lists of rings of `x`/`y` structs, in
//! longitude/latitude), and a `bbox` struct whose statistics let row groups beyond the extract be
//! skipped.
//!
//! An extract's coastlines cannot say where its sea ends: land beyond the extract but within the
//! box of its header has no coastline in the file, and the sea made from the coastlines fills it.
//! Water polygons made from the whole planet's coastlines do not.

use std::fs::File;
use std::path::Path;

use anyhow::{Context, Result, bail};
use parquet::column::reader::get_typed_column_reader;
use parquet::data_type::DoubleType;
use parquet::file::reader::FileReader;
use parquet::file::serialized_reader::SerializedFileReader;
use parquet::file::statistics::Statistics;
use rayon::prelude::*;

use crate::vector::geom::{Polygon, Pt, Rect, signed_area};

/// What [`read`] read.
#[derive(Debug, Default, Clone, Copy)]
pub struct ReadStats {
    pub row_groups: usize,
    pub row_groups_read: usize,
    pub rows_read: usize,
}

/// The polygons whose exterior's box meets `within` (all of them without it), exteriors
/// counter-clockwise and holes clockwise. They are not cut to `within`.
pub fn read(path: &Path, within: Option<Rect>) -> Result<(Vec<Polygon>, ReadStats)> {
    let file = File::open(path).with_context(|| format!("opening {}", path.display()))?;
    let reader = SerializedFileReader::new(file).with_context(|| format!("reading {} as Parquet", path.display()))?;
    let meta = reader.metadata();
    let schema = meta.file_metadata().schema_descr();
    let col = |name: &str| (0..schema.num_columns()).find(|&i| schema.column(i).path().string() == name);
    let (Some(cx), Some(cy)) = (col("geometry.list.element.list.element.x"), col("geometry.list.element.list.element.y")) else {
        bail!("{}: no geoarrow.polygon `geometry` column of x/y structs (as in Planetiler's water_polygons.parquet)", path.display());
    };
    let (max_def, max_rep) = (schema.column(cx).max_def_level(), schema.column(cx).max_rep_level());
    if max_rep != 2 {
        bail!("{}: `geometry` is not a list of rings", path.display());
    }
    let bbox = ["bbox.xmin", "bbox.ymin", "bbox.xmax", "bbox.ymax"].map(col);
    let n = reader.num_row_groups();
    let wanted: Vec<usize> = (0..n)
        .filter(|&g| {
            let (Some(b), [Some(x0), Some(y0), Some(x1), Some(y1)]) = (within, bbox) else { return true };
            let rg = meta.row_group(g);
            let lo = |c: usize| match rg.column(c).statistics() {
                Some(Statistics::Double(s)) => s.min_opt().copied(),
                _ => None,
            };
            let hi = |c: usize| match rg.column(c).statistics() {
                Some(Statistics::Double(s)) => s.max_opt().copied(),
                _ => None,
            };
            // Kept unless the statistics show the whole group beyond the box.
            !(lo(x0).is_some_and(|v| v > b.x1) || hi(x1).is_some_and(|v| v < b.x0) || lo(y0).is_some_and(|v| v > b.y1) || hi(y1).is_some_and(|v| v < b.y0))
        })
        .collect();
    let groups: Vec<(Vec<Polygon>, usize)> = wanted
        .par_iter()
        // A reader of its own for each thread: cloned file handles share one offset.
        .map_init(
            || File::open(path).map_err(anyhow::Error::from).and_then(|f| Ok(SerializedFileReader::new(f)?)),
            |own, &g| -> Result<(Vec<Polygon>, usize)> {
                let own = own.as_ref().map_err(|e| anyhow::anyhow!("{e:#}"))?;
                let rg = own.get_row_group(g)?;
                let rows = rg.metadata().num_rows() as usize;
                let column = |c: usize| -> Result<(Vec<f64>, Vec<i16>, Vec<i16>)> {
                    let mut r = get_typed_column_reader::<DoubleType>(rg.get_column_reader(c)?);
                    let (mut v, mut d, mut rp) = (vec![], vec![], vec![]);
                    loop {
                        let (records, _, _) = r.read_records(rows.max(1), Some(&mut d), Some(&mut rp), &mut v)?;
                        if records == 0 {
                            break;
                        }
                    }
                    Ok((v, d, rp))
                };
                let (xs, def, rep) = column(cx)?;
                let (ys, ..) = column(cy)?;
                if xs.len() != ys.len() {
                    bail!("row group {g}: {} x and {} y", xs.len(), ys.len());
                }
                Ok((polygons(&xs, &ys, &def, &rep, max_def, within), rows))
            },
        )
        .collect::<Result<_>>()?;
    let st = ReadStats { row_groups: n, row_groups_read: wanted.len(), rows_read: groups.iter().map(|g| g.1).sum() };
    Ok((groups.into_iter().flat_map(|g| g.0).collect(), st))
}

/// The polygons of one column chunk's levels: a repetition level of 0 starts a polygon, 1 a ring,
/// and a point is there when the definition level is the column's highest.
fn polygons(xs: &[f64], ys: &[f64], def: &[i16], rep: &[i16], max_def: i16, within: Option<Rect>) -> Vec<Polygon> {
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
            rings.last_mut().expect("a point starts its ring").push([xs[v], ys[v]]);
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
    out
}
