//! Features in longitude/latitude to EqualTiles tiles: project to face coordinates, then for each
//! Norder simplify, cut at the tile edges and round to the tile's integer grid (y up).

use std::collections::{BTreeMap, HashMap};
use std::hash::{BuildHasherDefault, Hasher};

#[derive(Default)]
struct FastHasher(u64);

impl Hasher for FastHasher {
    #[inline]
    fn finish(&self) -> u64 {
        self.0
    }
    #[inline]
    fn write(&mut self, bytes: &[u8]) {
        let mut h = self.0;
        let mut chunks = bytes.chunks_exact(8);
        for c in chunks.by_ref() {
            let v = u64::from_ne_bytes(c.try_into().unwrap());
            h = (h.rotate_left(5) ^ v).wrapping_mul(0x517cc1b727220a95);
        }
        for &b in chunks.remainder() {
            h = (h.rotate_left(5) ^ b as u64).wrapping_mul(0x517cc1b727220a95);
        }
        self.0 = h;
    }
    #[inline]
    fn write_u8(&mut self, i: u8) {
        self.0 = (self.0.rotate_left(5) ^ i as u64).wrapping_mul(0x517cc1b727220a95);
    }
    #[inline]
    fn write_u32(&mut self, i: u32) {
        self.0 = (self.0.rotate_left(5) ^ i as u64).wrapping_mul(0x517cc1b727220a95);
    }
    #[inline]
    fn write_u64(&mut self, i: u64) {
        self.0 = (self.0.rotate_left(5) ^ i).wrapping_mul(0x517cc1b727220a95);
    }
}

type FastMap<K, V> = HashMap<K, V, BuildHasherDefault<FastHasher>>;

use anyhow::Result;
use mlt_core::encoder::{EncoderConfig, Network, Profile};
use mlt_core::geo_types::Coord;
use mlt_core::{FeatureWriter, GeometryType, LayerWriter, PropKind};
use rayon::prelude::*;

use crate::core::projection::{Healpix, TileProjection};
use crate::project::TOL;
use crate::schema::{Props, PropsLookup, Schema};
use crate::vector::geom::{
    Feature, Geom, Levels, Pt, Rect, clip_line, clip_polygon, clip_polygon_by_rings, clip_ring_halfplane, signed_area, simplify_ring_scaled, simplify_ring_scaled_into,
    simplify_scaled, simplify_scaled_into,
};
use crate::vector::props::{KEYS, PropsRef, Val, key_id};

pub const EXTENT: f64 = 4096.0;
/// Simplification tolerance, in pixels of the tile's 4096 grid, where no schema gives one
/// ([`Schema::tolerance_px`]).
pub const SIMPLIFY_PX: f64 = 0.5;
/// Areas smaller than this, in square pixels of the 4096 grid, are left out at the maximum zoom.
pub const MIN_AREA_PX: f64 = 4.0;
/// Below the maximum zoom, drop polygons smaller than 2x2 CSS pixels (4096/256 = 16 grid units/px
/// => 32x32 = 1024 square grid units), matching Planetiler's low-zoom visual filtering.
pub const LOW_ZOOM_MIN_AREA_PX: f64 = 1024.0;

/// A feature in one face.
#[derive(Debug, Clone, PartialEq)]
pub enum FaceGeom {
    Point(Pt),
    Lines(Vec<Vec<Pt>>),
    Polygons(Vec<(Vec<Pt>, Vec<Vec<Pt>>)>),
}

#[derive(Debug, Clone)]
pub struct FaceFeature {
    pub face: u8,
    pub layer: u8,
    pub props: u32,
    pub min: u8,
    pub max: u8,
    pub geom: FaceGeom,
}

/// Counts from projecting.
#[derive(Debug, Default)]
pub struct ProjectStats {
    /// Polygons cut at face edges into several faces.
    pub across_faces: u64,
}

/// Features to face coordinates, in parallel. Properties go to a table, the features refer to
/// them by index (the feature's position in the input).
pub fn project(features: Vec<Feature>) -> (Vec<FaceFeature>, Vec<Props>, ProjectStats) {
    project_with(&Healpix, features)
}

/// [`project`] in the given projection.
pub fn project_with(proj: &dyn TileProjection, features: Vec<Feature>) -> (Vec<FaceFeature>, Vec<Props>, ProjectStats) {
    let per: Vec<(Vec<FaceFeature>, u64)> = features.par_iter().enumerate().map(|(i, f)| project_one_with(proj, f, i as u32)).collect();
    let mut stats = ProjectStats::default();
    let mut out = vec![];
    for (fs, across) in per {
        out.extend(fs);
        stats.across_faces += across;
    }
    let props = features.into_iter().map(|f| f.class.props).collect();
    (out, props, stats)
}

pub fn project_one(f: &Feature, id: u32) -> (Vec<FaceFeature>, u64) {
    project_one_with(&Healpix, f, id)
}

/// A feature to the faces of the given projection; the count of polygons cut across faces.
pub fn project_one_with(proj: &dyn TileProjection, f: &Feature, id: u32) -> (Vec<FaceFeature>, u64) {
    let mut out = vec![];
    let across = project_one_into(proj, f, id, &mut out);
    (out, across)
}

/// Same as [`project_one_with`], reusing `out` to avoid per-feature `Vec` allocations. Nothing
/// comes of a feature whose numbers cannot be degrees, as files from anywhere may have them.
pub fn project_one_into(proj: &dyn TileProjection, f: &Feature, id: u32, out: &mut Vec<FaceFeature>) -> u64 {
    out.clear();
    if !f.geom.is_placed() {
        return 0;
    }
    let mut across = 0;
    let (layer, min, max) = (f.class.layer, f.class.min, f.class.max);
    let mut push = |face: u8, geom: FaceGeom| out.push(FaceFeature { face, layer, props: id, min, max, geom });
    match &f.geom {
        Geom::Point(p) => {
            let q = proj.to_face(p[0], p[1]);
            push(q.face, FaceGeom::Point([q.x, q.y]));
        }
        Geom::Line(_) | Geom::Lines(_) => {
            let ls = match &f.geom {
                Geom::Lines(ls) => ls.as_slice(),
                Geom::Line(l) => std::slice::from_ref(l),
                _ => unreachable!(),
            };
            if proj.faces() == 1 {
                let lines: Vec<Vec<Pt>> = ls.iter().flat_map(|l| proj.project_line(l, TOL)).map(|(_, pts)| pts).collect();
                if !lines.is_empty() {
                    push(0, FaceGeom::Lines(lines));
                }
            } else {
                let mut by_face: BTreeMap<u8, Vec<Vec<Pt>>> = BTreeMap::new();
                for (face, pts) in ls.iter().flat_map(|l| proj.project_line(l, TOL)) {
                    by_face.entry(face).or_default().push(pts);
                }
                for (face, lines) in by_face {
                    push(face, FaceGeom::Lines(lines));
                }
            }
        }
        Geom::Area(polys) => {
            if proj.faces() == 1 {
                if polys.len() == 1 {
                    let (outer, holes) = &polys[0];
                    let parts = proj.project_polygon(outer, holes, TOL);
                    if parts.len() > 1 {
                        across += 1;
                    }
                    if parts.len() == 1 {
                        let (_, p) = parts.into_iter().next().unwrap();
                        if !p.is_empty() {
                            push(0, FaceGeom::Polygons(p));
                        }
                    } else if !parts.is_empty() {
                        let mut ps: Vec<(Vec<Pt>, Vec<Vec<Pt>>)> = Vec::new();
                        for (_, p) in parts {
                            ps.extend(p);
                        }
                        if !ps.is_empty() {
                            push(0, FaceGeom::Polygons(ps));
                        }
                    }
                } else {
                    let mut ps: Vec<(Vec<Pt>, Vec<Vec<Pt>>)> = Vec::with_capacity(polys.len());
                    for (outer, holes) in polys {
                        let parts = proj.project_polygon(outer, holes, TOL);
                        if parts.len() > 1 {
                            across += 1;
                        }
                        for (_, p) in parts {
                            ps.extend(p);
                        }
                    }
                    if !ps.is_empty() {
                        push(0, FaceGeom::Polygons(ps));
                    }
                }
            } else {
                let mut by_face: BTreeMap<u8, Vec<(Vec<Pt>, Vec<Vec<Pt>>)>> = BTreeMap::new();
                for (outer, holes) in polys {
                    let parts = proj.project_polygon(outer, holes, TOL);
                    if parts.len() > 1 {
                        across += 1;
                    }
                    for (face, ps) in parts {
                        by_face.entry(face).or_default().extend(ps);
                    }
                }
                for (face, ps) in by_face {
                    push(face, FaceGeom::Polygons(ps));
                }
            }
        }
    }
    across
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
unsafe fn flip_y_avx2(pts: &mut [[i32; 2]], e: i32) {
    use std::arch::x86_64::*;
    let len = pts.len();
    let ptr = pts.as_mut_ptr() as *mut i32;
    let ve = _mm256_set1_epi32(e);
    let mut i = 0usize;
    while i + 4 <= len {
        let p = unsafe { ptr.add(i * 2) as *mut __m256i };
        let v = unsafe { _mm256_loadu_si256(p) };
        let sub = _mm256_sub_epi32(ve, v);
        // Replace odd lanes (y coordinates) with `e - y`, keeping even lanes (x) unchanged.
        let out = _mm256_blend_epi32(v, sub, 0xAA);
        unsafe { _mm256_storeu_si256(p, out) };
        i += 4;
    }
    while i < len {
        unsafe {
            let py = ptr.add(i * 2 + 1);
            *py = e - *py;
        }
        i += 1;
    }
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
unsafe fn to_xyz_avx2(features: &mut [TileFeature], e: i32) {
    for f in features.iter_mut() {
        match &mut f.geom {
            TileGeom::Point(v) => v[1] = e - v[1],
            TileGeom::Points(vs) => unsafe { flip_y_avx2(vs, e) },
            TileGeom::Lines(ls) => {
                for l in ls.iter_mut() {
                    unsafe { flip_y_avx2(l, e) };
                }
            }
            TileGeom::Polygons(ps) => {
                for ring in ps.iter_mut().flatten() {
                    unsafe { flip_y_avx2(ring, e) };
                    ring.reverse();
                }
            }
            TileGeom::Full { .. } => unreachable!("spilled pieces give a square for each tile"),
        }
    }
}

/// A tile of a projection of one face (Web Mercator) as XYZ: the row counted from the top, and
/// its features with y down and exterior rings clockwise on screen (positive area with y down,
/// as MVT has them), where the pipeline has y up and exterior rings counter-clockwise.
pub fn to_xyz(key: TileKey, features: &mut [TileFeature]) -> (u8, u32, u32) {
    let (k, _face, ix, iy) = key;
    let e = EXTENT as i32;
    #[cfg(target_arch = "x86_64")]
    if std::is_x86_feature_detected!("avx2") {
        // SAFETY: AVX2 verified at runtime once per tile.
        unsafe { to_xyz_avx2(features, e) };
        return (k, ix, (1u32 << k) - 1 - iy);
    }
    let flip = |v: &mut [i32; 2]| v[1] = e - v[1];
    for f in features.iter_mut() {
        match &mut f.geom {
            TileGeom::Point(v) => flip(v),
            TileGeom::Points(vs) => vs.iter_mut().for_each(flip),
            TileGeom::Lines(ls) => ls.iter_mut().flatten().for_each(flip),
            TileGeom::Polygons(ps) => {
                for ring in ps.iter_mut().flatten() {
                    ring.iter_mut().for_each(flip);
                    ring.reverse();
                }
            }
            TileGeom::Full { .. } => unreachable!("spilled pieces give a square for each tile"),
        }
    }
    (k, ix, (1u32 << k) - 1 - iy)
}

/// A tile: Norder, face, ix, iy.
pub type TileKey = (u8, u8, u32, u32);

/// Geometry of a feature in one tile, on the integer grid.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum TileGeom {
    Point([i32; 2]),
    /// Points of the same properties as one feature (a schema's work on a tile makes them).
    Points(Vec<[i32; 2]>),
    Lines(Vec<Vec<[i32; 2]>>),
    Polygons(Vec<Vec<Vec<[i32; 2]>>>),
    /// A block of `nx` by `ny` tiles, the piece's own the lowest of both, each wholly covered with
    /// its buffer of `m` units. Only on the way from the cutter to the spilled pieces, which give
    /// a square for each tile back ([`unfold`]).
    Full {
        nx: u32,
        ny: u32,
        m: i32,
    },
}

/// The square of a tile that is wholly covered, with its buffer of `m` units.
pub fn full_square(m: i32) -> TileGeom {
    let (lo, hi) = (-m, EXTENT as i32 + m);
    TileGeom::Polygons(vec![vec![vec![[lo, lo], [hi, lo], [hi, hi], [lo, hi], [lo, lo]]]])
}

/// A piece for each tile of a block of covered tiles ([`TileGeom::Full`]); any other piece as it is.
pub fn unfold(piece: Piece) -> impl Iterator<Item = Piece> {
    let ((k, face, ix, iy), f) = piece;
    let (nx, ny, m) = match f.geom {
        TileGeom::Full { nx, ny, m } => (nx, ny, Some(m)),
        _ => (1, 1, None),
    };
    let (layer, props) = (f.layer, f.props);
    let mut own = Some(f.geom);
    (0..nx).flat_map(move |x| (0..ny).map(move |y| (x, y))).map(move |(x, y)| {
        let geom = m.map_or_else(|| own.take().unwrap(), full_square);
        ((k, face, ix + x, iy + y), TileFeature { layer, props, geom })
    })
}

impl TileGeom {
    pub fn geometry_type(&self) -> GeometryType {
        match self {
            Self::Point(_) => GeometryType::Point,
            Self::Points(_) => GeometryType::MultiPoint,
            Self::Lines(lines) if lines.len() == 1 => GeometryType::LineString,
            Self::Lines(_) => GeometryType::MultiLineString,
            Self::Polygons(polygons) if polygons.len() == 1 => GeometryType::Polygon,
            Self::Full { .. } => GeometryType::Polygon,
            Self::Polygons(_) => GeometryType::MultiPolygon,
        }
    }

    pub fn write_geometry(&self, writer: &mut FeatureWriter<'_, '_>) -> Result<()> {
        let coord = |v: &[i32; 2]| Coord { x: v[0], y: v[1] };
        match self {
            Self::Point(point) => {
                writer.points([coord(point)])?;
            }
            Self::Points(points) => {
                writer.points(points.iter().map(coord))?;
            }
            Self::Lines(lines) => {
                for line in lines {
                    writer.line(line.iter().map(coord))?;
                }
            }
            Self::Polygons(polygons) => {
                for rings in polygons {
                    writer.exterior_ring(rings[0].iter().map(coord))?;
                    for hole in &rings[1..] {
                        writer.hole(hole.iter().map(coord))?;
                    }
                }
            }
            Self::Full { m, .. } => full_square(*m).write_geometry(writer)?,
        }
        Ok(())
    }
}

#[derive(Debug, Clone)]
pub struct TileFeature {
    pub layer: u8,
    pub props: u32,
    pub geom: TileGeom,
}

/// Tiles and the properties their features refer to.
pub struct Tiled {
    pub tiles: BTreeMap<TileKey, Vec<TileFeature>>,
    pub props: Vec<Props>,
}

/// Cut every feature into the tiles of every Norder in its range, then in each tile merge the
/// features of a layer that have the same properties at that Norder (lines joined end to end).
pub fn tile(features: &[FaceFeature], props: &[Props], min_order: u8, max_order: u8) -> Tiled {
    let pieces: Vec<Piece> = features.par_iter().flat_map_iter(|f| pieces_of(f, min_order, max_order)).collect();
    group(pieces, props)
}

/// A feature's part in one tile.
pub type Piece = (TileKey, TileFeature);

/// A face feature cut into the tiles of every Norder in its range; it keeps its property index.
pub fn pieces_of(f: &FaceFeature, min_order: u8, max_order: u8) -> impl Iterator<Item = Piece> + '_ {
    pieces_of_sized(f, min_order, max_order, None)
}

/// The smallest area a polygon may have at zoom `k` below `max_order`, in square pixels of the
/// 4096 grid, from `(zoom, pixels)` thresholds of a 256-pixel tile (see `Class::min_px`).
pub fn min_area_at(k: u8, min_px: Option<&[(u8, f64)]>) -> f64 {
    match min_px.and_then(|t| t.iter().filter(|(z, _)| *z >= k).min_by_key(|(z, _)| *z)) {
        Some((_, px)) => (px * EXTENT / 256.0).powi(2),
        None => LOW_ZOOM_MIN_AREA_PX,
    }
}

/// The points the rings of a polygon feature have once simplified for Norder `k` with a tolerance
/// of `tolerance_px` pixels of a 256-pixel tile (the closing point of each ring counted, as JTS'
/// `getNumPoints` does); 0 for other features.
pub fn simplified_points(f: &FaceFeature, k: u8, tolerance_px: f64) -> usize {
    let FaceGeom::Polygons(polys) = &f.geom else { return 0 };
    let s = (1u64 << k) as f64 * EXTENT;
    let tol = tolerance_px * EXTENT / 256.0;
    polys.iter().map(|(outer, holes)| simplify_ring_scaled(outer, s, tol).len() + holes.iter().map(|h| simplify_ring_scaled(h, s, tol).len()).sum::<usize>()).sum()
}

/// The points of the rings of a polygon feature as they are; 0 for other features.
pub fn points(f: &FaceFeature) -> usize {
    let FaceGeom::Polygons(polys) = &f.geom else { return 0 };
    polys.iter().map(|(outer, holes)| outer.len() + holes.iter().map(Vec::len).sum::<usize>()).sum()
}

/// [`pieces_of`] with the feature's own minimum size below the highest zoom.
pub fn pieces_of_sized<'a>(f: &'a FaceFeature, min_order: u8, max_order: u8, min_px: Option<&'static [(u8, f64)]>) -> impl Iterator<Item = Piece> + 'a {
    pieces_of_buffered(f, min_order, max_order, min_px, 0.0)
}

/// [`pieces_of_sized`], with what lies within `buffer_px` pixels (of a 256-pixel tile, as
/// Planetiler's `buffer_size`) outside a tile written into it too.
pub fn pieces_of_buffered<'a>(f: &'a FaceFeature, min_order: u8, max_order: u8, min_px: Option<&'static [(u8, f64)]>, buffer_px: f64) -> impl Iterator<Item = Piece> + 'a {
    pieces_of_buffered_by(f, min_order, max_order, min_px, move |_| buffer_px)
}

/// [`pieces_of_buffered`], with the buffer each zoom has (Planetiler's
/// `setBufferPixelOverrides`).
pub fn pieces_of_buffered_by<'a>(
    f: &'a FaceFeature,
    min_order: u8,
    max_order: u8,
    min_px: Option<&'static [(u8, f64)]>,
    buffer_px: impl Fn(u8) -> f64 + 'a,
) -> impl Iterator<Item = Piece> + 'a {
    (f.min.max(min_order)..=f.max.min(max_order)).flat_map(move |k| {
        let buffer = buffer_px(k) * EXTENT / 256.0;
        let min_area = if k < max_order { min_area_at(k, min_px) } else { MIN_AREA_PX };
        // Lines by their length, and only when the class gives a size (Planetiler's
        // setMinPixelSize on a line).
        let min_length = min_px.and_then(|t| t.iter().filter(|(z, _)| *z >= k).min_by_key(|(z, _)| *z)).map(|(_, px)| if k < max_order { px * EXTENT / 256.0 } else { 0.0 });
        cut_buffered(f, k, min_area, min_length, buffer).into_iter().map(move |(key, geom)| (key, TileFeature { layer: f.layer, props: f.props, geom }))
    })
}

/// Same as [`pieces_of_buffered_by`], appending directly into `out` while hoisting `bbox` out of
/// the zoom loop and reusing `simp_buf` for single-part ways, and with the simplification of each
/// zoom, in pixels of a 256-pixel tile. The tiles wholly inside a polygon come as blocks
/// ([`TileGeom::Full`]) rather than one by one.
pub fn pieces_of_buffered_into(
    f: &FaceFeature,
    min_order: u8,
    max_order: u8,
    min_px: Option<&'static [(u8, f64)]>,
    buffer_px: impl Fn(u8) -> f64,
    tolerance_px: impl Fn(u8) -> f64,
    simp_buf: &mut Vec<Pt>,
    out: &mut Vec<Piece>,
) {
    let lo = f.min.max(min_order);
    let hi = f.max.min(max_order);
    if lo > hi {
        return;
    }
    // Simplified once for all zooms where there are several, when the first of them needs it.
    let finest = || (lo..=hi).map(|k| tolerance_px(k) * EXTENT / 256.0 / ((1u64 << k) as f64 * EXTENT)).fold(f64::INFINITY, f64::min).powi(2);
    match &f.geom {
        FaceGeom::Point(p) => {
            for k in lo..=hi {
                let m = buffer_px(k) * EXTENT / 256.0;
                let s = (1u64 << k) as f64 * EXTENT;
                let last = (1u32 << k) - 1;
                let tile_of = |v: f64| ((v / EXTENT).floor().max(0.0) as u32).min(last);
                let q = [p[0] * s, p[1] * s];
                for iy in tile_of(q[1] - m)..=tile_of(q[1] + m) {
                    for ix in tile_of(q[0] - m)..=tile_of(q[0] + m) {
                        let g = [round(q[0] - ix as f64 * EXTENT), round(q[1] - iy as f64 * EXTENT)];
                        out.push(((k, f.face, ix, iy), TileFeature { layer: f.layer, props: f.props, geom: TileGeom::Point(g) }));
                    }
                }
            }
        }
        FaceGeom::Lines(lines) if lines.len() == 1 => {
            let raw = &lines[0];
            let Some(fb) = bbox(raw) else { return };
            let fb_span = (fb.x1 - fb.x0).max(fb.y1 - fb.y0);
            let mut levels = None;
            for k in lo..=hi {
                let m = buffer_px(k) * EXTENT / 256.0;
                let min_length =
                    min_px.and_then(|t| t.iter().filter(|(z, _)| *z >= k).min_by_key(|(z, _)| *z)).map(|(_, px)| if k < max_order { px * EXTENT / 256.0 } else { 0.0 });
                let s = (1u64 << k) as f64 * EXTENT;
                if min_length.is_none() && fb_span * s < 1.0 {
                    continue;
                }
                let tolerance = tolerance_px(k) * EXTENT / 256.0;
                if k == hi && levels.is_none() {
                    simplify_scaled_into(raw, s, tolerance, simp_buf);
                } else {
                    levels.get_or_insert_with(|| Levels::of_line(raw, finest())).simplify_into(raw, s, tolerance, simp_buf);
                }
                let Some(b) = bbox(simp_buf) else { continue };
                match min_length {
                    None if (b.x1 - b.x0).max(b.y1 - b.y0) < 1.0 => continue,
                    Some(ml) if ml > 0.0 && simp_buf.windows(2).map(|w| ((w[1][0] - w[0][0]).powi(2) + (w[1][1] - w[0][1]).powi(2)).sqrt()).sum::<f64>() < ml => continue,
                    _ => {}
                }
                let last = (1u32 << k) - 1;
                let tile_of = |v: f64| ((v / EXTENT).floor().max(0.0) as u32).min(last);
                let (ix0, ix1) = (tile_of(b.x0 - m), tile_of(b.x1 + m));
                let (iy0, iy1) = (tile_of(b.y0 - m), tile_of(b.y1 + m));
                if ix0 == ix1 && iy0 == iy1 {
                    let r = tile_rect(ix0, iy0);
                    if b.x0 >= r.x0 && b.x1 <= r.x1 && b.y0 >= r.y0 && b.y1 <= r.y1 {
                        let q = quantize(simp_buf, ix0, iy0);
                        if q.len() >= 2 {
                            out.push(((k, f.face, ix0, iy0), TileFeature { layer: f.layer, props: f.props, geom: TileGeom::Lines(vec![q]) }));
                        }
                        continue;
                    }
                }
                for iy in iy0..=iy1 {
                    for ix in ix0..=ix1 {
                        let r = tile_rect_m(ix, iy, m);
                        if b.x0 >= r.x0 && b.x1 <= r.x1 && b.y0 >= r.y0 && b.y1 <= r.y1 {
                            let q = quantize(simp_buf, ix, iy);
                            if q.len() >= 2 {
                                out.push(((k, f.face, ix, iy), TileFeature { layer: f.layer, props: f.props, geom: TileGeom::Lines(vec![q]) }));
                            }
                            continue;
                        }
                        let mut ls = vec![];
                        for piece in clip_line(simp_buf, &r) {
                            let q = quantize(&piece, ix, iy);
                            if q.len() >= 2 {
                                ls.push(q);
                            }
                        }
                        if !ls.is_empty() {
                            out.push(((k, f.face, ix, iy), TileFeature { layer: f.layer, props: f.props, geom: TileGeom::Lines(ls) }));
                        }
                    }
                }
            }
        }
        FaceGeom::Polygons(polys) if polys.len() == 1 => {
            let (outer, holes) = &polys[0];
            let Some(fb) = bbox(outer) else { return };
            let fb_area = (fb.x1 - fb.x0) * (fb.y1 - fb.y0);
            let mut levels = None;
            // Each hole with the area of its box.
            let mut hole_levels: Vec<(f64, Option<Levels>)> = holes.iter().map(|h| (bbox(h).map_or(-1.0, |b| (b.x1 - b.x0) * (b.y1 - b.y0)), None)).collect();
            for k in lo..=hi {
                let s = (1u64 << k) as f64 * EXTENT;
                let min_area = if k < max_order { min_area_at(k, min_px) } else { MIN_AREA_PX };
                if fb_area * s * s < min_area {
                    continue;
                }
                let tolerance = tolerance_px(k) * EXTENT / 256.0;
                let simplify = |ring: &[Pt], levels: &mut Option<Levels>, out: &mut Vec<Pt>| {
                    if k == hi && levels.is_none() {
                        simplify_ring_scaled_into(ring, s, tolerance, out);
                    } else {
                        levels.get_or_insert_with(|| Levels::of_ring(ring, finest())).simplify_into(ring, s, tolerance, out);
                    }
                };
                simplify(outer, &mut levels, simp_buf);
                if simp_buf.len() < 4 {
                    continue;
                }
                let o_area = signed_area(simp_buf);
                if o_area.abs() < min_area {
                    continue;
                }
                let m = buffer_px(k) * EXTENT / 256.0;
                let mut hs: Vec<Vec<Pt>> = Vec::new();
                let mut all_holes_neg = true;
                for (h, (box_area, levels)) in holes.iter().zip(&mut hole_levels) {
                    // (Below 0: no points.)
                    if *box_area < 0.0 || *box_area * s * s < min_area {
                        continue;
                    }
                    let mut sh = vec![];
                    simplify(h, levels, &mut sh);
                    if sh.len() < 4 {
                        continue;
                    }
                    let ha = signed_area(&sh);
                    if ha.abs() >= min_area {
                        if ha >= 0.0 {
                            all_holes_neg = false;
                        }
                        hs.push(sh);
                    }
                }
                let Some(b) = bbox(simp_buf) else { continue };
                let last = (1u32 << k) - 1;
                let tile_of = |v: f64| ((v / EXTENT).floor().max(0.0) as u32).min(last);
                let (ix0, ix1) = (tile_of(b.x0 - m), tile_of(b.x1 + m));
                let (iy0, iy1) = (tile_of(b.y0 - m), tile_of(b.y1 + m));
                if ix0 == ix1 && iy0 == iy1 && o_area > 0.0 && all_holes_neg {
                    let r = tile_rect(ix0, iy0);
                    if b.x0 > r.x0
                        && b.x1 < r.x1
                        && b.y0 > r.y0
                        && b.y1 < r.y1
                        && hs.iter().all(|h| bbox(h).is_some_and(|hb| hb.x0 > r.x0 && hb.x1 < r.x1 && hb.y0 > r.y0 && hb.y1 < r.y1))
                    {
                        let co = quantize_ring(simp_buf, ix0, iy0);
                        if !co.is_empty() {
                            let mut rings = Vec::with_capacity(1 + hs.len());
                            rings.push(co);
                            for h in &hs {
                                let ch = quantize_ring(h, ix0, iy0);
                                if !ch.is_empty() {
                                    rings.push(ch);
                                }
                            }
                            out.push(((k, f.face, ix0, iy0), TileFeature { layer: f.layer, props: f.props, geom: TileGeom::Polygons(vec![rings]) }));
                        }
                        continue;
                    }
                }
                let tiles = (ix1 - ix0 + 1) as u64 * (iy1 - iy0 + 1) as u64;
                if tiles < SUBDIVIDE_FROM {
                    for iy in iy0..=iy1 {
                        for ix in ix0..=ix1 {
                            let r = tile_rect_m(ix, iy, m);
                            if o_area > 0.0
                                && all_holes_neg
                                && b.x0 > r.x0
                                && b.x1 < r.x1
                                && b.y0 > r.y0
                                && b.y1 < r.y1
                                && (hs.is_empty() || hs.iter().all(|h| bbox(h).is_some_and(|hb| hb.x0 > r.x0 && hb.x1 < r.x1 && hb.y0 > r.y0 && hb.y1 < r.y1)))
                            {
                                let co = quantize_ring(simp_buf, ix, iy);
                                if !co.is_empty() {
                                    let mut rings = Vec::with_capacity(1 + hs.len());
                                    rings.push(co);
                                    for h in &hs {
                                        let ch = quantize_ring(h, ix, iy);
                                        if !ch.is_empty() {
                                            rings.push(ch);
                                        }
                                    }
                                    out.push(((k, f.face, ix, iy), TileFeature { layer: f.layer, props: f.props, geom: TileGeom::Polygons(vec![rings]) }));
                                }
                                continue;
                            }
                            let ps = tile_polys(simp_buf, &hs, &r, ix, iy);
                            if !ps.is_empty() {
                                out.push(((k, f.face, ix, iy), TileFeature { layer: f.layer, props: f.props, geom: TileGeom::Polygons(ps) }));
                            }
                        }
                    }
                    continue;
                }
                let mut per: BTreeMap<(u32, u32), Vec<Vec<Vec<[i32; 2]>>>> = BTreeMap::new();
                let mut full = vec![];
                cut_area_in(k, simp_buf, &hs, b, SUBDIVIDE_FROM, m, &mut per, &mut full);
                for [ix0, ix1, iy0, iy1] in full {
                    let geom = TileGeom::Full { nx: ix1 - ix0 + 1, ny: iy1 - iy0 + 1, m: m.round() as i32 };
                    out.push(((k, f.face, ix0, iy0), TileFeature { layer: f.layer, props: f.props, geom }));
                }
                for ((ix, iy), ps) in per {
                    out.push(((k, f.face, ix, iy), TileFeature { layer: f.layer, props: f.props, geom: TileGeom::Polygons(ps) }));
                }
            }
        }
        _ => {
            let line = matches!(f.geom, FaceGeom::Lines(_));
            let mut levels: Vec<Option<Levels>> = vec![];
            for k in lo..=hi {
                let buffer = buffer_px(k) * EXTENT / 256.0;
                let min_area = if k < max_order { min_area_at(k, min_px) } else { MIN_AREA_PX };
                let min_length =
                    min_px.and_then(|t| t.iter().filter(|(z, _)| *z >= k).min_by_key(|(z, _)| *z)).map(|(_, px)| if k < max_order { px * EXTENT / 256.0 } else { 0.0 });
                let (s, tolerance) = ((1u64 << k) as f64 * EXTENT, tolerance_px(k) * EXTENT / 256.0);
                let simplify = |i: usize, pts: &[Pt]| {
                    if levels.len() <= i {
                        levels.resize_with(i + 1, || None);
                    }
                    let mut out = vec![];
                    match (&mut levels[i], line) {
                        (None, true) if k == hi => simplify_scaled_into(pts, s, tolerance, &mut out),
                        (None, false) if k == hi => simplify_ring_scaled_into(pts, s, tolerance, &mut out),
                        (levels, _) => levels
                            .get_or_insert_with(|| if line { Levels::of_line(pts, finest()) } else { Levels::of_ring(pts, finest()) })
                            .simplify_into(pts, s, tolerance, &mut out),
                    }
                    out
                };
                for (key, geom) in cut_simplified_by(f, k, min_area, min_length, buffer, simplify) {
                    out.push((key, TileFeature { layer: f.layer, props: f.props, geom }));
                }
            }
        }
    }
}

/// Pieces to tiles: properties as written at each Norder, pieces of a tile together and merged.
pub fn group<P: PropsLookup + ?Sized>(pieces: Vec<Piece>, props: &P) -> Tiled {
    let (groups, table) = group_vec(pieces, props);
    Tiled { tiles: groups.into_iter().collect(), props: table }
}

/// Same as [`group`], but the features `schema` keeps apart ([`Schema::keeps_apart`]) are not
/// merged.
pub fn group_for<P: PropsLookup + ?Sized>(pieces: Vec<Piece>, props: &P, schema: &dyn Schema) -> Tiled {
    let (groups, table) = group_vec_with_order(pieces, props, Some(schema), false, true);
    Tiled { tiles: groups.into_iter().collect(), props: table }
}

/// Same as [`group`], returning the already-sorted `Vec` of tiles without building an intermediate
/// `BTreeMap`.
pub fn group_vec<P: PropsLookup + ?Sized>(pieces: Vec<Piece>, props: &P) -> (Vec<(TileKey, Vec<TileFeature>)>, Vec<Props>) {
    group_vec_with_order(pieces, props, None, false, true)
}

/// Same as [`group_vec`], skipping the sort when `already_sorted` is true (pieces are already
/// sorted by [`TileKey`]) and optionally running sequentially when called inside an outer parallel
/// loop. The features `schema` keeps apart are not merged; without one, all are.
pub fn group_vec_with_order<P: PropsLookup + ?Sized>(
    mut pieces: Vec<Piece>,
    props: &P,
    schema: Option<&dyn Schema>,
    already_sorted: bool,
    parallel: bool,
) -> (Vec<(TileKey, Vec<TileFeature>)>, Vec<Props>) {
    use std::hash::Hash;

    // Properties as written at each Norder (each attribute from its own zoom), one entry per
    // distinct set. Collect unique (orig_id, zoom) pairs in first-seen order so we can decode and
    // hash them in parallel, then deduplicate into `table` without cloning `Props` into a map key.
    // Fast path when every piece shares the same zoom (always true for spilled buckets): key by
    // `u32` prop id alone with a 1-entry last-seen cache, and also track `(ix, iy)` bounds for
    // O(N) counting-sort grouping below.
    let mut single_kf = !pieces.is_empty();
    let (first_k, first_face) = pieces.first().map_or((0, 0), |(k, _)| (k.0, k.1));
    let mut min_ix = u32::MAX;
    let mut max_ix = 0u32;
    let mut min_iy = u32::MAX;
    let mut max_iy = 0u32;
    for &(key, _) in &pieces {
        if key.0 != first_k || key.1 != first_face {
            single_kf = false;
            break;
        }
        if key.2 < min_ix {
            min_ix = key.2;
        }
        if key.2 > max_ix {
            max_ix = key.2;
        }
        if key.3 < min_iy {
            min_iy = key.3;
        }
        if key.3 > max_iy {
            max_iy = key.3;
        }
    }

    let mut unique_pairs: Vec<(u32, u8)> = Vec::with_capacity(pieces.len().min(1 << 16));
    if single_kf {
        let mut prop_to_tmp: FastMap<u32, u32> = FastMap::with_capacity_and_hasher(pieces.len().min(1 << 16), Default::default());
        let mut last_orig = u32::MAX;
        let mut last_tmp = 0u32;
        for (_, f) in pieces.iter_mut() {
            let orig = f.props;
            if orig == last_orig {
                f.props = last_tmp;
                continue;
            }
            let tmp = *prop_to_tmp.entry(orig).or_insert_with(|| {
                let idx = unique_pairs.len() as u32;
                unique_pairs.push((orig, first_k));
                idx
            });
            last_orig = orig;
            last_tmp = tmp;
            f.props = tmp;
        }
    } else {
        let mut pair_to_tmp: FastMap<(u32, u8), u32> = FastMap::with_capacity_and_hasher(pieces.len().min(1 << 18), Default::default());
        for (key, f) in pieces.iter_mut() {
            let pair = (f.props, key.0);
            let tmp = *pair_to_tmp.entry(pair).or_insert_with(|| {
                let idx = unique_pairs.len() as u32;
                unique_pairs.push(pair);
                idx
            });
            f.props = tmp;
        }
    }

    let hash_props = |p: &Props| -> u64 {
        let mut h = FastHasher::default();
        p.hash(&mut h);
        let mut v = h.finish();
        v ^= v >> 33;
        v = v.wrapping_mul(0xff51afd7ed558ccd);
        v ^ (v >> 33)
    };

    let decoded: Vec<(Props, u64)> = if parallel && unique_pairs.len() >= 4096 {
        unique_pairs
            .par_iter()
            .map(|&(orig, z)| {
                let q = props.get_props_at(orig, z);
                let h = hash_props(&q);
                (q, h)
            })
            .collect()
    } else {
        unique_pairs
            .iter()
            .map(|&(orig, z)| {
                let q = props.get_props_at(orig, z);
                let h = hash_props(&q);
                (q, h)
            })
            .collect()
    };
    drop(unique_pairs);

    // Open-addressed dedup table indexed directly into `table` (zero `Props` clones).
    const EMPTY: u32 = u32::MAX;
    let init_cap = ((decoded.len() * 10 / 7).next_power_of_two()).max(64);
    let mut slots = vec![EMPTY; init_cap];
    let mask = init_cap - 1;
    let mut table: Vec<Props> = Vec::with_capacity(decoded.len().min(65536));
    let mut hashes: Vec<u64> = Vec::with_capacity(decoded.len().min(65536));
    let mut remap: Vec<u32> = Vec::with_capacity(decoded.len());
    for (q, h) in decoded {
        let mut pos = (h as usize) & mask;
        let id = loop {
            let cur = slots[pos];
            if cur == EMPTY {
                let id = table.len() as u32;
                table.push(q);
                hashes.push(h);
                slots[pos] = id;
                break id;
            }
            if hashes[cur as usize] == h && table[cur as usize] == q {
                break cur;
            }
            pos = (pos + 1) & mask;
        };
        remap.push(id);
    }
    drop(slots);
    drop(hashes);

    if parallel && pieces.len() >= 16384 {
        pieces.par_iter_mut().for_each(|(_, f)| {
            f.props = remap[f.props as usize];
        });
    } else {
        for (_, f) in pieces.iter_mut() {
            f.props = remap[f.props as usize];
        }
    }
    drop(remap);

    let mut groups: Vec<(TileKey, Vec<TileFeature>)>;
    let grid_cells = if !already_sorted && single_kf && min_ix <= max_ix && min_iy <= max_iy {
        let sx = (max_ix - min_ix) as usize + 1;
        let sy = (max_iy - min_iy) as usize + 1;
        sx.checked_mul(sy).filter(|&c| c <= 4096)
    } else {
        None
    };
    if let Some(cells) = grid_cells {
        // O(N) stable counting-sort scatter into `(ix, iy)` grid cells: preserves exact
        // `TileKey` lexicographic order and exact within-tile piece order without O(N log N) sort.
        let sy = (max_iy - min_iy) as usize + 1;
        let mut counts = vec![0u32; cells];
        for &(key, _) in &pieces {
            let c = (key.2 - min_ix) as usize * sy + (key.3 - min_iy) as usize;
            counts[c] += 1;
        }
        let mut cell_to_group = vec![u32::MAX; cells];
        let mut non_empty = 0usize;
        for &cnt in &counts {
            if cnt > 0 {
                non_empty += 1;
            }
        }
        groups = Vec::with_capacity(non_empty);
        for (c, &cnt) in counts.iter().enumerate() {
            if cnt > 0 {
                cell_to_group[c] = groups.len() as u32;
                let ix = min_ix + (c / sy) as u32;
                let iy = min_iy + (c % sy) as u32;
                groups.push(((first_k, first_face, ix, iy), Vec::with_capacity(cnt as usize)));
            }
        }
        for (key, f) in pieces {
            let c = (key.2 - min_ix) as usize * sy + (key.3 - min_iy) as usize;
            let gi = cell_to_group[c] as usize;
            groups[gi].1.push(f);
        }
    } else {
        if !already_sorted {
            if parallel {
                pieces.par_sort_by_key(|(key, _)| *key);
            } else {
                pieces.sort_by_key(|(key, _)| *key);
            }
        }
        groups = vec![];
        for (key, f) in pieces {
            match groups.last_mut() {
                Some((k, fs)) if *k == key => fs.push(f),
                _ => groups.push((key, vec![f])),
            }
        }
    }
    let merged = |zoom: u8, fs: Vec<TileFeature>| match schema {
        Some(s) => merge_unless(fs, |f| s.keeps_apart(f.layer, zoom, &table[f.props as usize], &f.geom)),
        None => merge(fs),
    };
    if parallel && groups.len() > 1 {
        groups.par_iter_mut().for_each(|(key, fs)| *fs = merged(key.0, std::mem::take(fs)));
    } else {
        for (key, fs) in &mut groups {
            *fs = merged(key.0, std::mem::take(fs));
        }
    }
    (groups, table)
}

/// Features of one tile with the same layer and properties become one.
pub fn merge(fs: Vec<TileFeature>) -> Vec<TileFeature> {
    merge_unless(fs, |_| false)
}

/// Same as [`merge`], but the features `apart` picks stay as they are, in their order.
pub fn merge_unless(fs: Vec<TileFeature>, apart: impl Fn(&TileFeature) -> bool) -> Vec<TileFeature> {
    if fs.len() <= 1 {
        return fs;
    }
    let mut out = Vec::with_capacity(fs.len());
    let mut lines: Vec<(u8, u32, Vec<Vec<[i32; 2]>>)> = Vec::new();
    let mut polys: Vec<(u8, u32, Vec<Vec<Vec<[i32; 2]>>>)> = Vec::new();
    for f in fs {
        if !matches!(f.geom, TileGeom::Point(_)) && apart(&f) {
            out.push(f);
            continue;
        }
        match f.geom {
            TileGeom::Lines(ls) => lines.push((f.layer, f.props, ls)),
            TileGeom::Polygons(ps) => polys.push((f.layer, f.props, ps)),
            TileGeom::Point(_) | TileGeom::Points(_) | TileGeom::Full { .. } => out.push(f),
        }
    }
    if !lines.is_empty() {
        if lines.len() > 1 {
            lines.sort_by_key(|(layer, props, _)| (*layer, *props));
        }
        let mut it = lines.into_iter();
        let (mut cur_l, mut cur_p, mut cur_ls) = it.next().unwrap();
        for (l, p, ls) in it {
            if l == cur_l && p == cur_p {
                cur_ls.extend(ls);
            } else {
                out.push(TileFeature { layer: cur_l, props: cur_p, geom: TileGeom::Lines(join_lines(cur_ls)) });
                cur_l = l;
                cur_p = p;
                cur_ls = ls;
            }
        }
        out.push(TileFeature { layer: cur_l, props: cur_p, geom: TileGeom::Lines(join_lines(cur_ls)) });
    }
    if !polys.is_empty() {
        if polys.len() > 1 {
            polys.sort_by_key(|(layer, props, _)| (*layer, *props));
        }
        let mut it = polys.into_iter();
        let (mut cur_l, mut cur_p, mut cur_ps) = it.next().unwrap();
        for (l, p, ps) in it {
            if l == cur_l && p == cur_p {
                cur_ps.extend(ps);
            } else {
                out.push(TileFeature { layer: cur_l, props: cur_p, geom: TileGeom::Polygons(cur_ps) });
                cur_l = l;
                cur_p = p;
                cur_ps = ps;
            }
        }
        out.push(TileFeature { layer: cur_l, props: cur_p, geom: TileGeom::Polygons(cur_ps) });
    }
    out
}

/// Join lines whose end is another's start (in their own direction), as long as possible.
pub fn join_lines(mut ls: Vec<Vec<[i32; 2]>>) -> Vec<Vec<[i32; 2]>> {
    if ls.len() <= 1 {
        return ls;
    }
    if ls.len() == 2 {
        let a_end = *ls[0].last().unwrap();
        let b_start = ls[1][0];
        let b_end = *ls[1].last().unwrap();
        let a_start = ls[0][0];
        if a_end == b_start && b_end != a_start {
            let b = ls.pop().unwrap();
            ls[0].extend_from_slice(&b[1..]);
            return ls;
        }
        if b_end == a_start && a_end != b_start {
            let mut b = ls.pop().unwrap();
            let a = ls.pop().unwrap();
            b.extend_from_slice(&a[1..]);
            return vec![b];
        }
        if a_end == b_start && b_end == a_start {
            let b = ls.pop().unwrap();
            ls[0].extend_from_slice(&b[1..]);
            return ls;
        }
        return ls;
    }
    let mut ls: Vec<Option<Vec<[i32; 2]>>> = ls.into_iter().map(Some).collect();
    let mut starts: FastMap<[i32; 2], Vec<usize>> = FastMap::with_capacity_and_hasher(ls.len(), Default::default());
    let mut has_pred = vec![false; ls.len()];
    for (i, l) in ls.iter().enumerate() {
        starts.entry(l.as_ref().unwrap()[0]).or_default().push(i);
    }
    for l in ls.iter().flatten() {
        if let Some(v) = starts.get(l.last().unwrap()) {
            for &j in v {
                has_pred[j] = true;
            }
        }
    }
    let mut out = vec![];
    // Chains from lines nothing leads into first, then whatever is left (loops).
    let order: Vec<usize> = (0..ls.len()).filter(|&i| !has_pred[i]).chain(0..ls.len()).collect();
    for i in order {
        let Some(mut chain) = ls[i].take() else { continue };
        loop {
            let end = *chain.last().unwrap();
            let Some(j) = starts.get(&end).and_then(|v| v.iter().copied().find(|&j| ls[j].is_some())) else { break };
            let next = ls[j].take().unwrap();
            chain.extend_from_slice(&next[1..]);
        }
        out.push(chain);
    }
    out
}

/// Keep at most `limit` point features per grid cell (`grid_cells x grid_cells` across the 4096
/// tile) in `layer_id`, ranked by descending integer `population` attribute (then coordinates for
/// determinism). Features in all other layers are left untouched.
pub fn thin_point_labels<P: PropsRef + ?Sized>(fs: Vec<TileFeature>, props: &P, layer_id: u8, grid_cells: i32, limit: usize) -> Vec<TileFeature> {
    use crate::props::Val;
    if grid_cells <= 0 || limit == 0 || !fs.iter().any(|f| f.layer == layer_id) {
        return fs;
    }
    let cell = ((EXTENT as i32) / grid_cells).max(1);
    let mut cells: BTreeMap<(i32, i32), Vec<(i64, [i32; 2], TileFeature)>> = BTreeMap::new();
    let mut out = Vec::with_capacity(fs.len());
    for f in fs {
        if f.layer == layer_id
            && let TileGeom::Point(pt) = f.geom
        {
            let pop = match props.props_ref(f.props).get("population") {
                Some(Val::Int(n)) => *n,
                _ => 0,
            };
            let cx = pt[0].div_euclid(cell);
            let cy = pt[1].div_euclid(cell);
            cells.entry((cx, cy)).or_default().push((pop, pt, f));
            continue;
        }
        out.push(f);
    }
    for (_, mut v) in cells {
        v.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
        for (_, _, f) in v.into_iter().take(limit) {
            out.push(f);
        }
    }
    out
}

/// One feature at Norder k: its pieces per tile (with [`MIN_AREA_PX`]).
pub fn cut(f: &FaceFeature, k: u8) -> Vec<(TileKey, TileGeom)> {
    cut_with_min_area(f, k, MIN_AREA_PX)
}

/// One feature at Norder k: its pieces per tile, dropping polygons whose simplified area is below
/// `min_area` square pixels of the 4096 grid.
pub fn cut_with_min_area(f: &FaceFeature, k: u8, min_area: f64) -> Vec<(TileKey, TileGeom)> {
    cut_sized(f, k, min_area, None)
}

/// [`cut_with_min_area`], with lines by their length: with `min_length` (pixels of the 4096
/// grid), those shorter go and the rest are kept however small, as long as they round to two
/// points; without, lines within a grid unit go.
pub fn cut_sized(f: &FaceFeature, k: u8, min_area: f64, min_length: Option<f64>) -> Vec<(TileKey, TileGeom)> {
    cut_buffered(f, k, min_area, min_length, 0.0)
}

/// [`cut_sized`], with what lies within `m` units of the 4096 grid outside a tile (its buffer)
/// written into that tile too, in the tile's coordinates (below 0 or above 4096). Tiles end at
/// the face's edge: nothing is written across it.
pub fn cut_buffered(f: &FaceFeature, k: u8, min_area: f64, min_length: Option<f64>, m: f64) -> Vec<(TileKey, TileGeom)> {
    cut_simplified(f, k, min_area, min_length, m, SIMPLIFY_PX)
}

/// [`cut_buffered`], simplified with a tolerance of `tolerance` units of the 4096 grid.
pub fn cut_simplified(f: &FaceFeature, k: u8, min_area: f64, min_length: Option<f64>, m: f64, tolerance: f64) -> Vec<(TileKey, TileGeom)> {
    let s = (1u64 << k) as f64 * EXTENT;
    cut_simplified_by(f, k, min_area, min_length, m, |_, pts| {
        if matches!(f.geom, FaceGeom::Lines(_)) { simplify_scaled(pts, s, tolerance) } else { simplify_ring_scaled(pts, s, tolerance) }
    })
}

/// [`cut_simplified`], where `simplify` scales and simplifies each line or ring, given with its
/// number among those of the feature (a polygon's outer ring, its holes, the next polygon's).
fn cut_simplified_by(f: &FaceFeature, k: u8, min_area: f64, min_length: Option<f64>, m: f64, mut simplify: impl FnMut(usize, &[Pt]) -> Vec<Pt>) -> Vec<(TileKey, TileGeom)> {
    let n = (1u64 << k) as f64;
    let s = n * EXTENT; // face units to pixels of Norder k
    let px = |p: &Pt| [p[0] * s, p[1] * s];
    let last = (1u32 << k) - 1;
    let tile_of = |v: f64| ((v / EXTENT).floor().max(0.0) as u32).min(last);
    let mut out = vec![];
    match &f.geom {
        FaceGeom::Point(p) => {
            let q = px(p);
            for iy in tile_of(q[1] - m)..=tile_of(q[1] + m) {
                for ix in tile_of(q[0] - m)..=tile_of(q[0] + m) {
                    let g = [round(q[0] - ix as f64 * EXTENT), round(q[1] - iy as f64 * EXTENT)];
                    out.push(((k, f.face, ix, iy), TileGeom::Point(g)));
                }
            }
        }
        FaceGeom::Lines(lines) => {
            if lines.len() == 1 {
                let raw = &lines[0];
                let Some(fb) = bbox(raw) else { return out };
                if min_length.is_none() && (fb.x1 - fb.x0).max(fb.y1 - fb.y0) * s < 1.0 {
                    return out;
                }
                let l = simplify(0, raw);
                let Some(b) = bbox(&l) else { return out };
                match min_length {
                    None if (b.x1 - b.x0).max(b.y1 - b.y0) < 1.0 => return out,
                    Some(m) if m > 0.0 && l.windows(2).map(|w| ((w[1][0] - w[0][0]).powi(2) + (w[1][1] - w[0][1]).powi(2)).sqrt()).sum::<f64>() < m => return out,
                    _ => {}
                }
                let (ix0, ix1) = (tile_of(b.x0 - m), tile_of(b.x1 + m));
                let (iy0, iy1) = (tile_of(b.y0 - m), tile_of(b.y1 + m));
                if ix0 == ix1 && iy0 == iy1 {
                    let r = tile_rect(ix0, iy0);
                    if b.x0 >= r.x0 && b.x1 <= r.x1 && b.y0 >= r.y0 && b.y1 <= r.y1 {
                        let q = quantize(&l, ix0, iy0);
                        if q.len() >= 2 {
                            out.push(((k, f.face, ix0, iy0), TileGeom::Lines(vec![q])));
                        }
                        return out;
                    }
                }
                for iy in iy0..=iy1 {
                    for ix in ix0..=ix1 {
                        let r = tile_rect_m(ix, iy, m);
                        let mut ls = vec![];
                        for piece in clip_line(&l, &r) {
                            let q = quantize(&piece, ix, iy);
                            if q.len() >= 2 {
                                ls.push(q);
                            }
                        }
                        if !ls.is_empty() {
                            out.push(((k, f.face, ix, iy), TileGeom::Lines(ls)));
                        }
                    }
                }
                return out;
            }
            let mut per: BTreeMap<(u32, u32), Vec<Vec<[i32; 2]>>> = BTreeMap::new();
            for (i, raw) in lines.iter().enumerate() {
                let Some(fb) = bbox(raw) else { continue };
                if min_length.is_none() && (fb.x1 - fb.x0).max(fb.y1 - fb.y0) * s < 1.0 {
                    continue;
                }
                let l = simplify(i, raw);
                let Some(b) = bbox(&l) else { continue };
                match min_length {
                    None if (b.x1 - b.x0).max(b.y1 - b.y0) < 1.0 => continue,
                    Some(m) if m > 0.0 && l.windows(2).map(|w| ((w[1][0] - w[0][0]).powi(2) + (w[1][1] - w[0][1]).powi(2)).sqrt()).sum::<f64>() < m => continue,
                    _ => {}
                }
                let (ix0, ix1) = (tile_of(b.x0 - m), tile_of(b.x1 + m));
                let (iy0, iy1) = (tile_of(b.y0 - m), tile_of(b.y1 + m));
                if ix0 == ix1 && iy0 == iy1 {
                    let r = tile_rect(ix0, iy0);
                    if b.x0 >= r.x0 && b.x1 <= r.x1 && b.y0 >= r.y0 && b.y1 <= r.y1 {
                        let q = quantize(&l, ix0, iy0);
                        if q.len() >= 2 {
                            per.entry((ix0, iy0)).or_default().push(q);
                        }
                        continue;
                    }
                }
                for iy in iy0..=iy1 {
                    for ix in ix0..=ix1 {
                        let r = tile_rect_m(ix, iy, m);
                        for piece in clip_line(&l, &r) {
                            let q = quantize(&piece, ix, iy);
                            if q.len() >= 2 {
                                per.entry((ix, iy)).or_default().push(q);
                            }
                        }
                    }
                }
            }
            for ((ix, iy), ls) in per {
                out.push(((k, f.face, ix, iy), TileGeom::Lines(ls)));
            }
        }
        FaceGeom::Polygons(polys) => {
            if polys.len() == 1 {
                let (outer, holes) = &polys[0];
                let Some(fb) = bbox(outer) else { return out };
                if (fb.x1 - fb.x0) * (fb.y1 - fb.y0) * s * s < min_area {
                    return out;
                }
                let o = simplify(0, outer);
                if o.len() < 4 {
                    return out;
                }
                let o_area = signed_area(&o);
                if o_area.abs() < min_area {
                    return out;
                }
                let mut hs: Vec<Vec<Pt>> = Vec::new();
                let mut all_holes_neg = true;
                for (i, h) in holes.iter().enumerate() {
                    let Some(hfb) = bbox(h) else { continue };
                    if (hfb.x1 - hfb.x0) * (hfb.y1 - hfb.y0) * s * s < min_area {
                        continue;
                    }
                    let sh = simplify(1 + i, h);
                    if sh.len() < 4 {
                        continue;
                    }
                    let ha = signed_area(&sh);
                    if ha.abs() >= min_area {
                        if ha >= 0.0 {
                            all_holes_neg = false;
                        }
                        hs.push(sh);
                    }
                }
                let Some(b) = bbox(&o) else { return out };
                let (ix0, ix1) = (tile_of(b.x0 - m), tile_of(b.x1 + m));
                let (iy0, iy1) = (tile_of(b.y0 - m), tile_of(b.y1 + m));
                if ix0 == ix1 && iy0 == iy1 && o_area > 0.0 && all_holes_neg {
                    let r = tile_rect(ix0, iy0);
                    if b.x0 > r.x0
                        && b.x1 < r.x1
                        && b.y0 > r.y0
                        && b.y1 < r.y1
                        && hs.iter().all(|h| bbox(h).is_some_and(|hb| hb.x0 > r.x0 && hb.x1 < r.x1 && hb.y0 > r.y0 && hb.y1 < r.y1))
                    {
                        let co = quantize_ring(&o, ix0, iy0);
                        if !co.is_empty() {
                            let mut rings = Vec::with_capacity(1 + hs.len());
                            rings.push(co);
                            for h in &hs {
                                let ch = quantize_ring(h, ix0, iy0);
                                if !ch.is_empty() {
                                    rings.push(ch);
                                }
                            }
                            out.push(((k, f.face, ix0, iy0), TileGeom::Polygons(vec![rings])));
                        }
                        return out;
                    }
                }
                let mut per: BTreeMap<(u32, u32), Vec<Vec<Vec<[i32; 2]>>>> = BTreeMap::new();
                cut_area_tiles(k, &o, &hs, b, SUBDIVIDE_FROM, m, &mut per);
                for ((ix, iy), ps) in per {
                    out.push(((k, f.face, ix, iy), TileGeom::Polygons(ps)));
                }
                return out;
            }
            let mut per: BTreeMap<(u32, u32), Vec<Vec<Vec<[i32; 2]>>>> = BTreeMap::new();
            let mut next = 0;
            for (outer, holes) in polys {
                let at = next;
                next += 1 + holes.len();
                let Some(fb) = bbox(outer) else { continue };
                if (fb.x1 - fb.x0) * (fb.y1 - fb.y0) * s * s < min_area {
                    continue;
                }
                let o = simplify(at, outer);
                if o.len() < 4 {
                    continue;
                }
                let o_area = signed_area(&o);
                if o_area.abs() < min_area {
                    continue;
                }
                let mut hs: Vec<Vec<Pt>> = Vec::new();
                let mut all_holes_neg = true;
                for (i, h) in holes.iter().enumerate() {
                    let Some(hfb) = bbox(h) else { continue };
                    if (hfb.x1 - hfb.x0) * (hfb.y1 - hfb.y0) * s * s < min_area {
                        continue;
                    }
                    let sh = simplify(at + 1 + i, h);
                    if sh.len() < 4 {
                        continue;
                    }
                    let ha = signed_area(&sh);
                    if ha.abs() >= min_area {
                        if ha >= 0.0 {
                            all_holes_neg = false;
                        }
                        hs.push(sh);
                    }
                }
                let Some(b) = bbox(&o) else { continue };
                let (ix0, ix1) = (tile_of(b.x0 - m), tile_of(b.x1 + m));
                let (iy0, iy1) = (tile_of(b.y0 - m), tile_of(b.y1 + m));
                if ix0 == ix1 && iy0 == iy1 && o_area > 0.0 && all_holes_neg {
                    let r = tile_rect(ix0, iy0);
                    if b.x0 > r.x0
                        && b.x1 < r.x1
                        && b.y0 > r.y0
                        && b.y1 < r.y1
                        && hs.iter().all(|h| bbox(h).is_some_and(|hb| hb.x0 > r.x0 && hb.x1 < r.x1 && hb.y0 > r.y0 && hb.y1 < r.y1))
                    {
                        push_tile_poly(&mut per, ix0, iy0, &o, &hs);
                        continue;
                    }
                }
                cut_area_tiles(k, &o, &hs, b, SUBDIVIDE_FROM, m, &mut per);
            }
            for ((ix, iy), ps) in per {
                out.push(((k, f.face, ix, iy), TileGeom::Polygons(ps)));
            }
        }
    }
    out
}

/// Polygons over this many tiles or more are first split in halves along tile edges.
pub const SUBDIVIDE_FROM: u64 = 5;

/// One area (simplified, in pixels of Norder `k`'s grid; counter-clockwise outer, clockwise holes)
/// cut into tiles and rounded, added to `per` by tile. Areas over `subdivide_from` tiles or more
/// are split in halves along tile edges first, which must not change the result (tests compare).
pub fn cut_area(k: u8, o: &[Pt], hs: &[Vec<Pt>], subdivide_from: u64, per: &mut BTreeMap<(u32, u32), Vec<Vec<Vec<[i32; 2]>>>>) {
    cut_area_buffered(k, o, hs, subdivide_from, 0.0, per);
}

/// [`cut_area`], each tile with its buffer of `m` units of the grid (see [`cut_buffered`]).
pub fn cut_area_buffered(k: u8, o: &[Pt], hs: &[Vec<Pt>], subdivide_from: u64, m: f64, per: &mut BTreeMap<(u32, u32), Vec<Vec<Vec<[i32; 2]>>>>) {
    let Some(b) = bbox(o) else { return };
    cut_area_tiles(k, o, hs, b, subdivide_from, m, per);
}

/// [`cut_area_in`], with a square for each covered tile.
#[allow(clippy::too_many_arguments)]
fn cut_area_tiles(k: u8, o: &[Pt], hs: &[Vec<Pt>], b: Rect, subdivide_from: u64, m: f64, per: &mut BTreeMap<(u32, u32), Vec<Vec<Vec<[i32; 2]>>>>) {
    let mut full = vec![];
    cut_area_in(k, o, hs, b, subdivide_from, m, per, &mut full);
    for [ix0, ix1, iy0, iy1] in full {
        for iy in iy0..=iy1 {
            for ix in ix0..=ix1 {
                let TileGeom::Polygons(square) = full_square(m.round() as i32) else { unreachable!() };
                per.entry((ix, iy)).or_default().extend(square);
            }
        }
    }
}

/// The tiles wholly covered go to `full` as blocks `[ix0, ix1, iy0, iy1]` (ends included), the
/// others to `per`; no tile is in both.
#[allow(clippy::too_many_arguments)]
fn cut_area_in(k: u8, o: &[Pt], hs: &[Vec<Pt>], b: Rect, subdivide_from: u64, m: f64, per: &mut BTreeMap<(u32, u32), Vec<Vec<Vec<[i32; 2]>>>>, full: &mut Vec<[u32; 4]>) {
    let last = (1u32 << k) - 1;
    let tile_of = |v: f64| ((v / EXTENT).floor().max(0.0) as u32).min(last);
    let (ix0, ix1) = (tile_of(b.x0 - m), tile_of(b.x1 + m));
    let (iy0, iy1) = (tile_of(b.y0 - m), tile_of(b.y1 + m));
    let tiles = (ix1 - ix0 + 1) as u64 * (iy1 - iy0 + 1) as u64;
    if tiles < subdivide_from {
        for iy in iy0..=iy1 {
            for ix in ix0..=ix1 {
                let r = tile_rect_m(ix, iy, m);
                let ps = tile_polys(o, hs, &r, ix, iy);
                if !ps.is_empty() {
                    per.entry((ix, iy)).or_default().extend(ps);
                }
            }
        }
    } else {
        cut_polygon_subdivide(o, hs, ix0, ix1, iy0, iy1, m, per, full);
    }
}

/// To the nearest whole number, halves up: so a point has the same place in a tile and in the buffer
/// of the next, whole numbers apart (LeanGeodesy, `round_neighbour`). Halves away from zero, as
/// [`f64::round`] has them, go one way left of a tile's edge and the other way right of it.
pub(crate) fn round(v: f64) -> i32 {
    let whole = v.floor();
    (if v - whole >= 0.5 { whole + 1.0 } else { whole }) as i32
}

fn tile_rect(ix: u32, iy: u32) -> Rect {
    tile_rect_m(ix, iy, 0.0)
}

/// A tile with its buffer of `m` units around it.
fn tile_rect_m(ix: u32, iy: u32, m: f64) -> Rect {
    Rect { x0: ix as f64 * EXTENT - m, y0: iy as f64 * EXTENT - m, x1: (ix + 1) as f64 * EXTENT + m, y1: (iy + 1) as f64 * EXTENT + m }
}

fn span_rect(ix0: u32, ix1: u32, iy0: u32, iy1: u32) -> Rect {
    Rect { x0: ix0 as f64 * EXTENT, y0: iy0 as f64 * EXTENT, x1: (ix1 + 1) as f64 * EXTENT, y1: (iy1 + 1) as f64 * EXTENT }
}

fn push_tile_poly(per: &mut BTreeMap<(u32, u32), Vec<Vec<Vec<[i32; 2]>>>>, ix: u32, iy: u32, po: &[Pt], phs: &[Vec<Pt>]) {
    if let Some(p) = on_grid(po, phs, ix, iy) {
        per.entry((ix, iy)).or_default().push(p);
    }
}

/// A polygon rounded to a tile's grid; none if nothing is left of it.
fn on_grid(o: &[Pt], hs: &[Vec<Pt>], ix: u32, iy: u32) -> Option<Vec<Vec<[i32; 2]>>> {
    let co = quantize_ring(o, ix, iy);
    if co.is_empty() {
        return None;
    }
    let mut rings = Vec::with_capacity(1 + hs.len());
    rings.push(co);
    rings.extend(hs.iter().map(|h| quantize_ring(h, ix, iy)).filter(|h| !h.is_empty()));
    Some(rings)
}

/// A polygon cut to the tile `r` and rounded to its grid. Pieces that each stand on their own; but
/// where one of several touches or crosses itself, the polygon stays one, cut ring by ring:
/// [`crate::vector::validity::repair`] tells the inside by how often the rings go round it, and
/// where two pieces go round it opposite ways only both of them say that it is outside.
fn tile_polys(o: &[Pt], hs: &[Vec<Pt>], r: &Rect, ix: u32, iy: u32) -> Vec<Vec<Vec<[i32; 2]>>> {
    let ps: Vec<_> = clip_polygon(o, hs, r).into_iter().filter_map(|(o, hs)| on_grid(&o, &hs, ix, iy)).collect();
    if ps.len() > 1 && !ps.iter().all(|p| crate::vector::validity::is_plain(p)) {
        return clip_polygon_by_rings(o, hs, r).and_then(|(o, hs)| on_grid(&o, &hs, ix, iy)).into_iter().collect();
    }
    ps
}

/// Whether a ring in the rectangle, of no area, goes round nothing: it only runs along the
/// rectangle's edge, or is tiny. (One that crosses itself can go round as much one way as the
/// other.)
fn holds_nothing(ring: &[Pt], r: &Rect) -> bool {
    let along = ring.windows(2).all(|w| {
        let (a, b) = (w[0], w[1]);
        (a[0] == b[0] && (a[0] == r.x0 || a[0] == r.x1)) || (a[1] == b[1] && (a[1] == r.y0 || a[1] == r.y1))
    });
    along || bbox(ring).is_none_or(|b| (b.x1 - b.x0) * (b.y1 - b.y0) < MIN_AREA_PX)
}

/// Whether a ring is the rectangle itself, once round either way: its area is the rectangle's and
/// every segment runs along the rectangle's edge (so it encloses every point inside once). Area
/// alone is not enough: a ring that crosses itself can have the rectangle's area and cover less.
fn is_rect(ring: &[Pt], area: f64, r: &Rect) -> bool {
    is_full_rect_area(area.abs(), r)
        && ring.windows(2).all(|w| {
            let (a, b) = (w[0], w[1]);
            (a[0] == b[0] && (a[0] == r.x0 || a[0] == r.x1)) || (a[1] == b[1] && (a[1] == r.y0 || a[1] == r.y1))
        })
}

fn is_full_rect_area(area: f64, r: &Rect) -> bool {
    let expected = (r.x1 - r.x0) * (r.y1 - r.y0);
    expected > 0.0 && (area - expected).abs() <= 1e-6 * expected
}

/// Recursively subdivide a multi-tile polygon along tile boundaries using exact half-plane
/// Sutherland-Hodgman clipping, and run the bridge-free tile clipper only at single-tile leaves.
/// Completely empty or hole-covered sub-rectangles are pruned in O(1), and completely covered
/// hole-free rectangles go to `full` whole, without further clipping.
#[allow(clippy::too_many_arguments)]
fn cut_polygon_subdivide(
    outer: &[Pt],
    holes: &[Vec<Pt>],
    ix0: u32,
    ix1: u32,
    iy0: u32,
    iy1: u32,
    m: f64,
    per: &mut BTreeMap<(u32, u32), Vec<Vec<Vec<[i32; 2]>>>>,
    full: &mut Vec<[u32; 4]>,
) {
    let nx = ix1 - ix0 + 1;
    let ny = iy1 - iy0 + 1;
    if nx == 1 && ny == 1 {
        let r = tile_rect_m(ix0, iy0, m);
        let ps = tile_polys(outer, holes, &r, ix0, iy0);
        if !ps.is_empty() {
            per.entry((ix0, iy0)).or_default().extend(ps);
        }
        return;
    }

    let (axis, split, a, b) = if ny >= nx {
        let mid = iy0 + ny / 2 - 1;
        let bound = (mid + 1) as f64 * EXTENT;
        (1usize, bound, (ix0, ix1, iy0, mid), (ix0, ix1, mid + 1, iy1))
    } else {
        let mid = ix0 + nx / 2 - 1;
        let bound = (mid + 1) as f64 * EXTENT;
        (0usize, bound, (ix0, mid, iy0, iy1), (mid + 1, ix1, iy0, iy1))
    };

    let clip_half = |above: bool, (hx0, hx1, hy0, hy1): (u32, u32, u32, u32), out: &mut BTreeMap<(u32, u32), Vec<Vec<Vec<[i32; 2]>>>>, full: &mut Vec<[u32; 4]>| {
        // Each half keeps the buffer of the tiles along the split: the halves overlap by 2m.
        let at = if above { split - m } else { split + m };
        let po = clip_ring_halfplane(outer, axis, at, above);
        if po.is_empty() {
            return;
        }
        let hr = span_rect(hx0, hx1, hy0, hy1);
        let hr = Rect { x0: hr.x0 - m, y0: hr.y0 - m, x1: hr.x1 + m, y1: hr.y1 + m };
        let o_area = signed_area(&po);
        if o_area.abs() < MIN_AREA_PX && holds_nothing(&po, &hr) {
            return;
        }
        let covered = o_area > 0.0 && is_rect(&po, o_area, &hr);
        let mut phs = Vec::new();
        for h in holes {
            let ch = clip_ring_halfplane(h, axis, at, above);
            if ch.is_empty() {
                continue;
            }
            let a = signed_area(&ch);
            if a.abs() < MIN_AREA_PX && holds_nothing(&ch, &hr) {
                continue;
            }
            if covered && is_rect(&ch, a, &hr) {
                // This hole covers the entire sub-rectangle, as the outline does once: nothing of
                // the polygon survives here. (Where the outline runs through what a hole covers,
                // it may go round some of it twice.)
                return;
            }
            phs.push(ch);
        }
        if phs.is_empty() && covered {
            full.push([hx0, hx1, hy0, hy1]);
            return;
        }
        let Some(pb) = bbox(&po) else { return };
        let px0 = (((pb.x0 - m) / EXTENT).floor().max(hx0 as f64) as u32).min(hx1);
        let px1 = (((pb.x1 + m) / EXTENT).floor().max(hx0 as f64) as u32).min(hx1);
        let py0 = (((pb.y0 - m) / EXTENT).floor().max(hy0 as f64) as u32).min(hy1);
        let py1 = (((pb.y1 + m) / EXTENT).floor().max(hy0 as f64) as u32).min(hy1);
        cut_polygon_subdivide(&po, &phs, px0, px1, py0, py1, m, out, full);
    };

    if (nx as u64) * (ny as u64) >= 64 {
        let (mut ma, mut mb) = (BTreeMap::new(), BTreeMap::new());
        let mut fb = vec![];
        rayon::join(|| clip_half(false, a, &mut ma, full), || clip_half(true, b, &mut mb, &mut fb));
        full.extend(fb);
        for (k, v) in ma {
            per.entry(k).or_default().extend(v);
        }
        for (k, v) in mb {
            per.entry(k).or_default().extend(v);
        }
    } else {
        clip_half(false, a, per, full);
        clip_half(true, b, per, full);
    }
}

fn bbox(p: &[Pt]) -> Option<Rect> {
    let first = p.first()?;
    let mut r = Rect { x0: first[0], y0: first[1], x1: first[0], y1: first[1] };
    for q in p {
        r.x0 = r.x0.min(q[0]);
        r.y0 = r.y0.min(q[1]);
        r.x1 = r.x1.max(q[0]);
        r.y1 = r.y1.max(q[1]);
    }
    Some(r)
}

/// To the tile's grid, without repeated points.
fn quantize(p: &[Pt], ix: u32, iy: u32) -> Vec<[i32; 2]> {
    let (ox, oy) = (ix as f64 * EXTENT, iy as f64 * EXTENT);
    let mut out: Vec<[i32; 2]> = Vec::with_capacity(p.len());
    for q in p {
        let v = [round(q[0] - ox), round(q[1] - oy)];
        if out.last() != Some(&v) {
            out.push(v);
        }
    }
    out
}

/// A closed ring to the grid; empty when less than a triangle is left.
fn quantize_ring(p: &[Pt], ix: u32, iy: u32) -> Vec<[i32; 2]> {
    let q = quantize(p, ix, iy);
    if q.len() < 4 { vec![] } else { q }
}

/// Encode one tile's features as MLT, one layer after another.
/// How hard the MLT encoder works on a tile's streams.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum MltProfile {
    /// mlt-core's profile for MapLibre GL JS on 4G: no FastPFOR or FSST (they lose bytes after
    /// HTTP compression), but shared string dictionaries and encodings raced for the smallest.
    Web,
    /// mlt-core's quickest encode: no sorts, shared dictionaries or optional codecs. The tiles are
    /// gzipped after, which takes back what the encoder leaves: on Japan the gzipped tiles came
    /// out 0.016% smaller than with Web, and the encoding took 14% less time.
    #[default]
    Fast,
}

impl MltProfile {
    pub fn config(self) -> EncoderConfig {
        match self {
            MltProfile::Web => EncoderConfig::from_profile(Profile::Web(Network::Cellular4G)),
            MltProfile::Fast => EncoderConfig::from_profile(Profile::FastEncoding),
        }
    }
}

/// A tile's features as MLT, with the default (fast) profile.
pub fn encode(features: &[TileFeature], props: &[Props]) -> Result<Vec<u8>> {
    encode_with(features, props, MltProfile::default())
}

/// A tile's features as MLT, with the given profile, in the layers of the default schema.
pub fn encode_with(features: &[TileFeature], props: &[Props], profile: MltProfile) -> Result<Vec<u8>> {
    encode_layers(features, props, profile, crate::schema::default_schema().layers())
}

/// A tile's features as MLT, with the given profile; a feature's layer is named by its index in
/// `layers`.
pub fn encode_layers<P: PropsRef + ?Sized>(features: &[TileFeature], props: &P, profile: MltProfile, layers: &[&str]) -> Result<Vec<u8>> {
    if features.is_empty() {
        return Ok(vec![]);
    }
    let mut out = vec![];
    let cfg = profile.config();
    let n_layers = layers.len();
    let mut active_mask = 0u64;
    let use_mask = n_layers <= 64;
    let mut counts = [0usize; 64];
    if use_mask {
        for f in features {
            let li = f.layer as usize;
            if li < n_layers {
                active_mask |= 1u64 << li;
                counts[li] += 1;
            }
        }
        if active_mask == 0 {
            return Ok(vec![]);
        }
    }
    let mut seen_props: Vec<u32> = Vec::with_capacity(64);
    let mut seen_props_map: FastMap<u32, ()> = FastMap::default();
    const KEY_WORDS: usize = 5;
    const _: () = assert!(KEYS.len() <= KEY_WORDS * 64);
    let mut active_cols = Vec::with_capacity(16);
    // Helper closure to encode one layer's features.
    let mut encode_one = |name: &str, slice: &[&TileFeature]| -> Result<()> {
        let mut w = LayerWriter::new(name, EXTENT as u32)?;
        let mut kinds: [Option<PropKind>; KEYS.len()] = [None; KEYS.len()];
        let mut active_bits = [0u64; KEY_WORDS];
        let mut any_key = false;
        seen_props.clear();
        seen_props_map.clear();
        let mut use_map = false;
        let mut last_props = u32::MAX;
        for f in slice {
            let pid = f.props;
            if pid == last_props {
                continue;
            }
            last_props = pid;
            if !use_map {
                if seen_props.contains(&pid) {
                    continue;
                }
                if seen_props.len() < 64 {
                    seen_props.push(pid);
                } else {
                    use_map = true;
                    seen_props_map.reserve(seen_props.len() + 64);
                    for &old in &seen_props {
                        seen_props_map.insert(old, ());
                    }
                    seen_props_map.insert(pid, ());
                }
            } else if seen_props_map.insert(pid, ()).is_some() {
                continue;
            }
            for a in &props.props_ref(pid).attrs {
                if a.key.starts_with('_') {
                    continue;
                }
                let idx = key_id(a.key) as usize;
                let word = idx >> 6;
                let bit = 1u64 << (idx & 63);
                if (active_bits[word] & bit) == 0 {
                    active_bits[word] |= bit;
                    any_key = true;
                    kinds[idx] = Some(match a.val {
                        Val::Str(_) => PropKind::Str,
                        Val::Int(_) => PropKind::I64,
                        Val::Bool(_) => PropKind::Bool,
                        Val::Float(_) => PropKind::F64,
                    });
                }
            }
        }
        let mut cols = [None; KEYS.len()];
        active_cols.clear();
        if any_key {
            for (w_idx, &bits) in active_bits.iter().enumerate() {
                let mut m = bits;
                while m != 0 {
                    let b = m.trailing_zeros() as usize;
                    m &= m - 1;
                    let i = (w_idx << 6) + b;
                    let k = kinds[i].unwrap();
                    let col = w.add_property(KEYS[i], k)?;
                    cols[i] = Some(col);
                    active_cols.push((KEYS[i], col, k));
                }
            }
        }
        let small_cols = active_cols.len() <= 8;
        for f in slice {
            let p = props.props_ref(f.props);
            let mut fw = w.feature(f.geom.geometry_type());
            f.geom.write_geometry(&mut fw)?;
            if any_key && !p.attrs.is_empty() {
                if small_cols {
                    for a in &p.attrs {
                        let a_ptr = a.key.as_ptr();
                        let mut found = None;
                        for &(ck, col, kind) in &active_cols {
                            if (std::ptr::eq(ck.as_ptr(), a_ptr) && ck.len() == a.key.len()) || ck == a.key {
                                found = Some((col, kind));
                                break;
                            }
                        }
                        let Some((col, kind)) = found else { continue };
                        match (&a.val, kind) {
                            (Val::Str(v), PropKind::Str) => {
                                fw.property(col, &**v)?;
                            }
                            (Val::Int(v), PropKind::I64) => {
                                fw.property(col, *v)?;
                            }
                            (Val::Bool(v), PropKind::Bool) => {
                                fw.property(col, *v)?;
                            }
                            (Val::Float(v), PropKind::F64) => {
                                fw.property(col, *v)?;
                            }
                            _ => {}
                        }
                    }
                } else {
                    for a in &p.attrs {
                        let idx = key_id(a.key) as usize;
                        let (Some(col), Some(kind)) = (cols[idx], kinds[idx]) else { continue };
                        match (&a.val, kind) {
                            (Val::Str(v), PropKind::Str) => {
                                fw.property(col, &**v)?;
                            }
                            (Val::Int(v), PropKind::I64) => {
                                fw.property(col, *v)?;
                            }
                            (Val::Bool(v), PropKind::Bool) => {
                                fw.property(col, *v)?;
                            }
                            (Val::Float(v), PropKind::F64) => {
                                fw.property(col, *v)?;
                            }
                            _ => {}
                        }
                    }
                }
            }
            fw.finish()?;
        }
        out.extend(w.encode(cfg)?);
        Ok(())
    };

    if use_mask {
        let n_active = active_mask.count_ones();
        if n_active == 1 {
            let li = active_mask.trailing_zeros() as usize;
            let mut layer_fs: Vec<&TileFeature> = Vec::with_capacity(counts[li]);
            for f in features {
                if f.layer as usize == li {
                    layer_fs.push(f);
                }
            }
            encode_one(layers[li], &layer_fs)?;
            return Ok(out);
        }
        // Single-pass bucket scatter into a flat slice using prefix sums (avoids n_active scans).
        let mut offsets = [0usize; 65];
        let mut total = 0usize;
        let mut m = active_mask;
        while m != 0 {
            let li = m.trailing_zeros() as usize;
            m &= m - 1;
            offsets[li] = total;
            total += counts[li];
        }
        let mut cursors = offsets;
        let mut flat: Vec<&TileFeature> = vec![&features[0]; total];
        for f in features {
            let li = f.layer as usize;
            if li < n_layers {
                let pos = cursors[li];
                flat[pos] = f;
                cursors[li] = pos + 1;
            }
        }
        let mut m = active_mask;
        while m != 0 {
            let li = m.trailing_zeros() as usize;
            m &= m - 1;
            let start = offsets[li];
            let end = start + counts[li];
            encode_one(layers[li], &flat[start..end])?;
        }
        return Ok(out);
    }

    let mut layer_fs: Vec<&TileFeature> = Vec::new();
    for (li, name) in layers.iter().enumerate() {
        layer_fs.clear();
        for f in features {
            if f.layer as usize == li {
                layer_fs.push(f);
            }
        }
        if !layer_fs.is_empty() {
            encode_one(name, &layer_fs)?;
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::vector::geom::simplify;

    #[test]
    fn simplify_scaled_matches_simplify_small_and_large() {
        for n in [4usize, 16, 64, 128] {
            let pts: Vec<Pt> = (0..n)
                .map(|i| {
                    let t = i as f64 / n as f64;
                    [t, (t * 10.0).sin() * 0.05]
                })
                .collect();
            let s = 4096.0 * 16.0;
            let expected = simplify(&pts.iter().map(|p| [p[0] * s, p[1] * s]).collect::<Vec<_>>(), SIMPLIFY_PX);
            let actual = simplify_scaled(&pts, s, SIMPLIFY_PX);
            assert_eq!(actual, expected, "mismatch for n={n}");
        }
    }

    #[test]
    fn cut_sized_single_tile_polygon_matches_cut_area() {
        // Strictly inside tile (2, 3) at k=4 (tile x in [2/16, 3/16], y in [3/16, 4/16])
        let outer = vec![[0.14, 0.20], [0.17, 0.20], [0.17, 0.23], [0.14, 0.23], [0.14, 0.20]];
        let hole = vec![[0.15, 0.21], [0.15, 0.22], [0.16, 0.22], [0.16, 0.21], [0.15, 0.21]];
        let f = FaceFeature { face: 0, layer: 0, props: 0, min: 0, max: 14, geom: FaceGeom::Polygons(vec![(outer.clone(), vec![hole.clone()])]) };
        let got = cut_sized(&f, 4, MIN_AREA_PX, None);
        assert_eq!(got.len(), 1);
        let s = (1u64 << 4) as f64 * EXTENT;
        let o = simplify_ring_scaled(&outer, s, SIMPLIFY_PX);
        let h = simplify_ring_scaled(&hole, s, SIMPLIFY_PX);
        let mut per = BTreeMap::new();
        cut_area(4, &o, &[h], SUBDIVIDE_FROM, &mut per);
        let expected: Vec<(TileKey, TileGeom)> = per.into_iter().map(|((ix, iy), ps)| ((4, 0, ix, iy), TileGeom::Polygons(ps))).collect();
        assert_eq!(got.len(), expected.len());
        assert_eq!(got[0].0, expected[0].0);
        match (&got[0].1, &expected[0].1) {
            (TileGeom::Polygons(a), TileGeom::Polygons(b)) => assert_eq!(a, b),
            _ => panic!("expected polygons"),
        }
    }
}
