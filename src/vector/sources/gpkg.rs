//! A GeoPackage reader, read-only and written from the file formats: SQLite's (its tables:
//! <https://www.sqlite.org/fileformat2.html>) and GeoPackage's geometry blobs (a header around a
//! WKB). Enough for what is published as GeoPackage files, such as Natural Earth's
//! `natural_earth_vector.gpkg` and Daylight's land cover: whole tables are read in rowid order;
//! indexes, the WAL and writing are not supported.

use anyhow::{Context, Result, bail};

use crate::vector::geom::{Geom, Polygon, Pt, signed_area};
use crate::vector::sources::natural_earth::Record;

/// A value in a row.
#[derive(Debug, Clone, PartialEq)]
pub enum Value {
    Null,
    Int(i64),
    Real(f64),
    Text(String),
    Blob(Vec<u8>),
}

impl Value {
    /// As text, as an attribute: none for NULL and blobs.
    pub fn text(&self) -> Option<String> {
        match self {
            Value::Null | Value::Blob(_) => None,
            Value::Int(i) => Some(i.to_string()),
            Value::Real(f) => Some(f.to_string()),
            Value::Text(s) => Some(s.clone()),
        }
    }
}

/// A table: its column names and its rows, in rowid order.
#[derive(Debug, Clone)]
pub struct Table {
    pub columns: Vec<String>,
    pub rows: Vec<Vec<Value>>,
}

/// An SQLite database file, in memory or mapped.
pub struct Db<'a> {
    b: &'a [u8],
    page_size: usize,
    usable: usize,
}

fn varint(b: &[u8], at: &mut usize) -> Result<u64> {
    let mut v = 0u64;
    for i in 0..9 {
        let c = *b.get(*at).context("varint out of the page")?;
        *at += 1;
        if i == 8 {
            return Ok((v << 8) | c as u64);
        }
        v = (v << 7) | (c & 0x7f) as u64;
        if c & 0x80 == 0 {
            return Ok(v);
        }
    }
    unreachable!()
}

fn be(b: &[u8]) -> u64 {
    b.iter().fold(0, |v, &c| (v << 8) | c as u64)
}

/// A big-endian signed integer of `b.len()` bytes.
fn be_signed(b: &[u8]) -> i64 {
    let bits = 64 - 8 * b.len() as u32;
    ((be(b) << bits) as i64) >> bits
}

/// The values of a record (header of serial types, then the values).
fn record(p: &[u8]) -> Result<Vec<Value>> {
    let mut at = 0;
    let header = varint(p, &mut at)? as usize;
    let mut types = vec![];
    while at < header {
        types.push(varint(p, &mut at)?);
    }
    let mut at = header;
    let mut out = Vec::with_capacity(types.len());
    for t in types {
        let len = match t {
            0 | 8 | 9 => 0,
            1..=4 => t as usize,
            5 => 6,
            6 | 7 => 8,
            10 | 11 => bail!("reserved serial type {t}"),
            _ => (t as usize - 12) / 2,
        };
        let v = p.get(at..at.saturating_add(len)).context("record value out of its payload")?;
        at += len;
        out.push(match t {
            0 => Value::Null,
            1..=6 => Value::Int(be_signed(v)),
            7 => Value::Real(f64::from_bits(be(v))),
            8 => Value::Int(0),
            9 => Value::Int(1),
            _ if t % 2 == 0 => Value::Blob(v.to_vec()),
            _ => Value::Text(String::from_utf8_lossy(v).into_owned()),
        });
    }
    Ok(out)
}

/// The columns of a `CREATE TABLE` statement, and which one (if any) is the rowid (`INTEGER
/// PRIMARY KEY`, stored as NULL in the records).
fn columns(sql: &str) -> Result<(Vec<String>, Option<usize>)> {
    let open = sql.find('(').context("no column list")?;
    let close = sql.rfind(')').context("no column list")?;
    let body = sql.get(open + 1..close).context("no column list")?;
    let mut parts = vec![];
    let (mut depth, mut start, mut quote) = (0, 0, None::<char>);
    for (i, c) in body.char_indices() {
        match (quote, c) {
            (Some(q), c) if c == q => quote = None,
            (Some(_), _) => {}
            (None, '"' | '\'' | '`') => quote = Some(c),
            (None, '[') => quote = Some(']'),
            (None, '(') => depth += 1,
            (None, ')') => depth -= 1,
            (None, ',') if depth == 0 => {
                parts.push(&body[start..i]);
                start = i + 1;
            }
            _ => {}
        }
    }
    parts.push(&body[start..]);
    let mut names = vec![];
    let mut rowid = None;
    for p in parts {
        let p = p.trim();
        let upper = p.to_ascii_uppercase();
        let first = upper.split_whitespace().next().unwrap_or("");
        if matches!(first, "CONSTRAINT" | "PRIMARY" | "UNIQUE" | "CHECK" | "FOREIGN") || p.is_empty() {
            continue;
        }
        let name = match p.chars().next() {
            Some(q @ ('"' | '`' | '[' | '\'')) => {
                let end = if q == '[' { ']' } else { q };
                let rest = &p[1..];
                &rest[..rest.find(end).context("unclosed column name")?]
            }
            _ => p.split_whitespace().next().unwrap_or(""),
        };
        let rest: Vec<&str> = upper.split_whitespace().collect();
        let integer_key = rest.get(1).is_some_and(|t| *t == "INTEGER") && upper.contains("PRIMARY KEY") && !upper.contains(" DESC");
        if integer_key && rowid.is_none() {
            rowid = Some(names.len());
        }
        names.push(name.to_string());
    }
    Ok((names, rowid))
}

impl<'a> Db<'a> {
    /// The database in these bytes.
    pub fn new(b: &'a [u8]) -> Result<Db<'a>> {
        if b.len() < 100 || &b[..16] != b"SQLite format 3\0" {
            bail!("not an SQLite database");
        }
        let page_size = match be(&b[16..18]) {
            1 => 65536,
            n => n as usize,
        };
        let usable = page_size.saturating_sub(b[20] as usize);
        if !page_size.is_power_of_two() || page_size < 512 || usable < 480 {
            bail!("not an SQLite database: pages of {page_size} bytes, of which {usable} are used");
        }
        if be(&b[56..60]) > 1 {
            bail!("only UTF-8 databases are read");
        }
        Ok(Db { b, page_size, usable })
    }

    fn page(&self, n: u64) -> Result<&'a [u8]> {
        let at = (n as usize).checked_sub(1).context("page 0")?.saturating_mul(self.page_size);
        self.b.get(at..at.saturating_add(self.page_size)).with_context(|| format!("page {n} out of the file"))
    }

    /// A cell's payload of `len` bytes starting at `at` in `page`, with what overflows.
    fn payload(&self, page: &'a [u8], at: usize, len: usize) -> Result<std::borrow::Cow<'a, [u8]>> {
        let u = self.usable;
        let x = u - 35;
        if len > self.b.len() {
            bail!("a cell of {len} bytes in a file of {}", self.b.len());
        }
        if len <= x {
            return Ok(std::borrow::Cow::Borrowed(page.get(at..at + len).context("cell out of its page")?));
        }
        let m = (u - 12) * 32 / 255 - 23;
        let k = m + (len - m) % (u - 4);
        let local = if k <= x { k } else { m };
        let mut out = Vec::with_capacity(len);
        out.extend_from_slice(page.get(at..at + local).context("cell out of its page")?);
        let mut next = be(page.get(at + local..at + local + 4).context("cell out of its page")?);
        while out.len() < len {
            let p = self.page(next)?;
            let take = (len - out.len()).min(u - 4);
            out.extend_from_slice(&p[4..4 + take]);
            next = be(&p[..4]);
        }
        Ok(std::borrow::Cow::Owned(out))
    }

    /// Every row of the table b-tree rooted at `root`, in rowid order: its rowid and its record.
    fn scan(&self, root: u64, f: &mut dyn FnMut(i64, Vec<Value>) -> Result<()>) -> Result<()> {
        let mut stack = vec![root];
        // Children are pushed right to left, so that pages are left in rowid order.
        // A page is in a tree once: more steps than there are pages go round in circles.
        let mut left = self.b.len() / self.page_size;
        while let Some(n) = stack.pop() {
            left = left.checked_sub(1).context("the pages of a table go round in circles")?;
            let page = self.page(n)?;
            let h = if n == 1 { 100 } else { 0 };
            let kind = page[h];
            let cells = be(&page[h + 3..h + 5]) as usize;
            let head = if kind == 0x05 { 12 } else { 8 };
            let ends = page.get(h + head..h + head + 2 * cells).context("cells out of their page")?;
            let ptr = |i: usize| be(&ends[2 * i..2 * i + 2]) as usize;
            match kind {
                0x0d => {
                    for i in 0..cells {
                        let mut at = ptr(i);
                        let len = varint(page, &mut at)? as usize;
                        let rowid = varint(page, &mut at)? as i64;
                        let p = self.payload(page, at, len)?;
                        f(rowid, record(&p)?)?;
                    }
                }
                0x05 => {
                    stack.push(be(&page[h + 8..h + 12]));
                    for i in (0..cells).rev() {
                        let at = ptr(i);
                        stack.push(be(page.get(at..at + 4).context("cell out of its page")?));
                    }
                }
                k => bail!("page {n} is not of a table b-tree (type {k:#x})"),
            }
        }
        Ok(())
    }

    /// The tables of the schema: (name, root page, SQL).
    fn schema(&self) -> Result<Vec<(String, u64, String)>> {
        let mut out = vec![];
        self.scan(1, &mut |_, r| {
            if let [Value::Text(ty), Value::Text(name), _, Value::Int(root), sql, ..] = r.as_slice()
                && ty == "table"
            {
                let sql = if let Value::Text(s) = sql { s.clone() } else { String::new() };
                out.push((name.clone(), *root as u64, sql));
            }
            Ok(())
        })?;
        Ok(out)
    }

    /// A table, whole.
    pub fn table(&self, name: &str) -> Result<Table> {
        let (_, root, sql) = self.schema()?.into_iter().find(|(n, _, _)| n == name).with_context(|| format!("no table {name}"))?;
        let (columns, rowid) = columns(&sql).with_context(|| format!("reading the columns of {name}"))?;
        let mut rows = vec![];
        self.scan(root, &mut |id, mut r| {
            r.resize(columns.len(), Value::Null);
            if let Some(i) = rowid {
                r[i] = Value::Int(id);
            }
            rows.push(r);
            Ok(())
        })?;
        Ok(Table { columns, rows })
    }

    /// The feature tables, each with its geometry column (from `gpkg_geometry_columns`).
    pub fn feature_tables(&self) -> Result<Vec<(String, String)>> {
        let t = self.table("gpkg_geometry_columns")?;
        let col = |n: &str| t.columns.iter().position(|c| c.eq_ignore_ascii_case(n)).with_context(|| format!("no {n} in gpkg_geometry_columns"));
        let (tn, cn) = (col("table_name")?, col("column_name")?);
        Ok(t.rows
            .iter()
            .filter_map(|r| match (&r[tn], &r[cn]) {
                (Value::Text(a), Value::Text(b)) => Some((a.clone(), b.clone())),
                _ => None,
            })
            .collect())
    }
}

/// How deep collections may lie in one another.
const DEEPEST: usize = 32;

/// A WKB reader.
struct Wkb<'a> {
    b: &'a [u8],
    at: usize,
}

impl Wkb<'_> {
    fn u32(&mut self, little: bool) -> Result<u32> {
        let s: [u8; 4] = self.b.get(self.at..self.at + 4).context("WKB too short")?.try_into().unwrap();
        self.at += 4;
        Ok(if little { u32::from_le_bytes(s) } else { u32::from_be_bytes(s) })
    }
    fn f64(&mut self, little: bool) -> Result<f64> {
        let s: [u8; 8] = self.b.get(self.at..self.at + 8).context("WKB too short")?.try_into().unwrap();
        self.at += 8;
        Ok(if little { f64::from_le_bytes(s) } else { f64::from_be_bytes(s) })
    }
    fn points(&mut self, little: bool, dims: usize) -> Result<Vec<Pt>> {
        let n = self.u32(little)? as usize;
        if little && dims == 2 {
            let need = n.checked_mul(16).context("WKB point count overflow")?;
            let end = self.at.checked_add(need).context("WKB too short")?;
            let slice = self.b.get(self.at..end).context("WKB too short")?;
            self.at = end;
            let mut out = Vec::with_capacity(n);
            for c in slice.chunks_exact(16) {
                let x = f64::from_le_bytes(c[0..8].try_into().unwrap());
                let y = f64::from_le_bytes(c[8..16].try_into().unwrap());
                out.push([x, y]);
            }
            return Ok(out);
        }
        let mut out = Vec::with_capacity(n.min(self.b.len() / 16));
        for _ in 0..n {
            let x = self.f64(little)?;
            let y = self.f64(little)?;
            for _ in 2..dims {
                self.f64(little)?;
            }
            out.push([x, y]);
        }
        Ok(out)
    }
    /// One geometry, into `out` (as [`Record`] has them: parts of lines, points, polygons).
    fn geometry(&mut self, depth: usize, lines: &mut Vec<Vec<Pt>>, points: &mut Vec<Pt>, polygons: &mut Vec<Polygon>) -> Result<()> {
        if depth > DEEPEST {
            bail!("WKB collections more than {DEEPEST} deep");
        }
        let little = *self.b.get(self.at).context("WKB too short")? == 1;
        self.at += 1;
        let raw = self.u32(little)?;
        // EWKB flags, or ISO's thousands.
        let (mut z, mut m) = (raw & 0x8000_0000 != 0, raw & 0x4000_0000 != 0);
        if raw & 0x2000_0000 != 0 {
            self.u32(little)?;
        }
        let iso = raw & 0x0fff_ffff;
        let ty = iso % 1000;
        match iso / 1000 {
            1 => z = true,
            2 => m = true,
            3 => (z, m) = (true, true),
            _ => {}
        }
        let dims = 2 + z as usize + m as usize;
        match ty {
            1 => {
                let x = self.f64(little)?;
                let y = self.f64(little)?;
                for _ in 2..dims {
                    self.f64(little)?;
                }
                if x.is_finite() && y.is_finite() {
                    points.push([x, y]);
                }
            }
            2 => lines.push(self.points(little, dims)?),
            3 => {
                let n = self.u32(little)?;
                let mut rings = vec![];
                for _ in 0..n {
                    rings.push(self.points(little, dims)?);
                }
                let mut rings = rings.into_iter().filter(|r| r.len() >= 4);
                if let Some(mut outer) = rings.next() {
                    if signed_area(&outer) < 0.0 {
                        outer.reverse();
                    }
                    let holes = rings
                        .map(|mut h| {
                            if signed_area(&h) > 0.0 {
                                h.reverse();
                            }
                            h
                        })
                        .collect();
                    polygons.push((outer, holes));
                }
            }
            4..=7 => {
                let n = self.u32(little)?;
                for _ in 0..n {
                    self.geometry(depth + 1, lines, points, polygons)?;
                }
            }
            t => bail!("WKB geometry type {t} is not read"),
        }
        Ok(())
    }
}

/// The geometry in a GeoPackage geometry blob, as a [`Record`] has it: the parts of a line, or
/// one area, or points (a collection: those of its members). Coordinates are as stored.
pub fn geometry(blob: &[u8]) -> Result<Vec<Geom>> {
    if blob.len() < 8 || &blob[..2] != b"GP" {
        bail!("not a GeoPackage geometry");
    }
    let flags = blob[3];
    if flags & 0x10 != 0 {
        return Ok(vec![]);
    }
    let envelope = match (flags >> 1) & 7 {
        0 => 0,
        1 => 32,
        2 | 3 => 48,
        4 => 64,
        e => bail!("envelope indicator {e}"),
    };
    wkb(blob.get(8 + envelope..).context("GeoPackage geometry shorter than its envelope")?)
}

/// The geometry in plain WKB, as [`geometry`] gives it.
pub fn wkb(b: &[u8]) -> Result<Vec<Geom>> {
    // Fast path for the common 2D little-endian single-geometry cases (Point, LineString, single-ring Polygon).
    if b.len() >= 5 && b[0] == 1 {
        let raw = u32::from_le_bytes([b[1], b[2], b[3], b[4]]);
        match raw {
            1 if b.len() >= 21 => {
                let x = f64::from_le_bytes(b[5..13].try_into().unwrap());
                let y = f64::from_le_bytes(b[13..21].try_into().unwrap());
                return Ok(if x.is_finite() && y.is_finite() { vec![Geom::Point([x, y])] } else { vec![] });
            }
            2 if b.len() >= 9 => {
                let mut w = Wkb { b, at: 5 };
                let pts = w.points(true, 2)?;
                return Ok(if pts.len() >= 2 { vec![Geom::Line(pts)] } else { vec![] });
            }
            3 if b.len() >= 9 => {
                let n_rings = u32::from_le_bytes([b[5], b[6], b[7], b[8]]);
                if n_rings == 1 {
                    let mut w = Wkb { b, at: 9 };
                    let mut outer = w.points(true, 2)?;
                    if outer.len() < 4 {
                        return Ok(vec![]);
                    }
                    if signed_area(&outer) < 0.0 {
                        outer.reverse();
                    }
                    return Ok(vec![Geom::Area(vec![(outer, vec![])])]);
                }
            }
            _ => {}
        }
    }
    let mut w = Wkb { b, at: 0 };
    let (mut lines, mut points, mut polygons) = (vec![], vec![], vec![]);
    w.geometry(0, &mut lines, &mut points, &mut polygons)?;
    let mut out: Vec<Geom> = points.into_iter().map(Geom::Point).collect();
    out.extend(lines.into_iter().filter(|l| l.len() >= 2).map(Geom::Line));
    if !polygons.is_empty() {
        out.push(Geom::Area(polygons));
    }
    Ok(out)
}

/// The records of a feature table: attributes named in lower case (NULLs and the geometry left
/// out) and the geometry. Rows without a geometry are left out.
pub fn records(db: &Db<'_>, table: &str) -> Result<Vec<Record>> {
    let geom_col = db.feature_tables()?.into_iter().find(|(t, _)| t == table).map(|(_, c)| c).with_context(|| format!("{table} is not a feature table"))?;
    let t = db.table(table)?;
    let gi = t.columns.iter().position(|c| *c == geom_col).with_context(|| format!("no column {geom_col} in {table}"))?;
    let names: Vec<String> = t.columns.iter().map(|c| c.to_lowercase()).collect();
    let mut out = vec![];
    for r in t.rows {
        let Value::Blob(b) = &r[gi] else { continue };
        let geom = geometry(b).with_context(|| format!("a geometry of {table}"))?;
        if geom.is_empty() {
            continue;
        }
        let attrs = r.iter().enumerate().filter(|(i, _)| *i != gi).filter_map(|(i, v)| v.text().map(|s| (names[i].clone(), s))).collect();
        out.push(Record { attrs, geom });
    }
    Ok(out)
}
