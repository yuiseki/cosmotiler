//! The tile projection: longitude/latitude to faces, each a unit square cut into 2^k x 2^k tiles
//! at level k. Face coordinates are in [0, 1], x towards the east and y towards the north (as
//! far as a face has them), so that areas wind counter-clockwise with a positive area in both.
//!
//! - [`Healpix`]: the same faces cut by the latitude as given, as EqualTiles were before 2026-12-08.
//! - [`HealpixAuthalic`]: EqualTiles, 12 faces cut by authalic latitude, level = Norder.
//! - [`WebMercator`]: the XYZ tiles of web maps, one face, level = zoom. The tile row of XYZ counts
//!   from the top: row = 2^z - 1 - iy.

use crate::core::body::ReferenceBody;
use crate::core::hpx::{self, FaceXY};
use crate::vector::geom::{Polygon, Pt};

pub trait TileProjection: Send + Sync {
    /// Number of faces; face numbers are 0..faces.
    fn faces(&self) -> u8;
    /// Face and face coordinates of a point given in degrees.
    fn to_face(&self, lon: f64, lat: f64) -> FaceXY;
    /// Longitude in [-180, 180) and latitude, in degrees, of a point of a face.
    fn to_lon_lat(&self, face: u8, x: f64, y: f64) -> (f64, f64);
    /// The pieces of a line (in longitude/latitude), one per face it runs through, in order: a
    /// piece that leaves its face ends on the face's edge, and the next starts on the edge of its
    /// face. `tol` is how far, in face units, the projected line may stray from the true one.
    fn project_line(&self, line: &[Pt], tol: f64) -> Vec<(u8, Vec<Pt>)>;
    /// Whether tiles take a schema's buffer (see `Schema::buffer_px`). EqualTiles cut geometry
    /// exactly at the tile edge (SPEC section 5), so HEALPix tiles do not.
    fn buffers_tiles(&self) -> bool {
        self.faces() == 1
    }
    /// For EqualTiles, the ellipsoid tiles are cut on by authalic latitude; none otherwise.
    fn authalic_body(&self) -> Option<&'static dyn ReferenceBody> {
        None
    }
    /// A polygon (counter-clockwise outer ring, clockwise holes) per face it covers part of.
    fn project_polygon(&self, outer: &[Pt], holes: &[Vec<Pt>], tol: f64) -> Vec<(u8, Vec<Polygon>)> {
        crate::vector::project::polygon_from_lines(outer, holes, |r| self.project_line(r, tol))
    }
}

/// The HEALPix faces, cut by the latitude as given. Edges that are straight in longitude/latitude get
/// points where they bend in face coordinates.
#[derive(Debug, Clone, Copy, Default)]
pub struct Healpix;

impl TileProjection for Healpix {
    fn faces(&self) -> u8 {
        12
    }
    fn to_face(&self, lon: f64, lat: f64) -> FaceXY {
        hpx::to_face(lon, lat)
    }
    fn to_lon_lat(&self, face: u8, x: f64, y: f64) -> (f64, f64) {
        hpx::to_lon_lat(face, x, y)
    }
    fn project_line(&self, line: &[Pt], tol: f64) -> Vec<(u8, Vec<Pt>)> {
        crate::vector::project::project_line(line, tol)
    }
    fn project_polygon(&self, outer: &[Pt], holes: &[Vec<Pt>], tol: f64) -> Vec<(u8, Vec<Polygon>)> {
        crate::vector::project::project_polygon(outer, holes, tol)
    }
}

/// EqualTiles (SPEC.md section 2): the HEALPix faces cut by authalic latitude on an
/// ellipsoid, so that tiles of a level have equal areas on the ellipsoid and not only on the sphere.
/// Features stay in geodetic longitude and latitude: the authalic latitude is only how tile edges
/// and coordinates inside a tile are computed. [`Healpix`] cuts by the latitude as given.
pub struct HealpixAuthalic {
    body: &'static dyn ReferenceBody,
    /// Whether the latitudes given are planetocentric.
    centric: bool,
}

impl HealpixAuthalic {
    pub fn new(body: &'static dyn ReferenceBody) -> Self {
        Self { body, centric: false }
    }
    /// For maps in planetocentric latitude, as those of the planets on a sphere are.
    pub fn planetocentric(body: &'static dyn ReferenceBody) -> Self {
        Self { body, centric: true }
    }
    /// The authalic latitude of a latitude of the map.
    #[inline]
    fn cut_lat(&self, lat: f64) -> f64 {
        let lat = if self.centric { self.body.planetocentric_to_planetodetic_lat(lat) } else { lat };
        self.body.geodetic_to_authalic_lat(lat)
    }
    /// The ellipsoid the authalic latitude is taken on.
    pub fn body(&self) -> &'static dyn ReferenceBody {
        self.body
    }
}

impl TileProjection for HealpixAuthalic {
    fn faces(&self) -> u8 {
        12
    }
    fn authalic_body(&self) -> Option<&'static dyn ReferenceBody> {
        Some(self.body)
    }
    fn to_face(&self, lon: f64, lat: f64) -> FaceXY {
        hpx::to_face(lon, self.cut_lat(lat))
    }
    fn to_lon_lat(&self, face: u8, x: f64, y: f64) -> (f64, f64) {
        let (lon, beta) = hpx::to_lon_lat(face, x, y);
        let lat = self.body.authalic_to_geodetic_lat(beta);
        (lon, if self.centric { self.body.planetodetic_to_planetocentric_lat(lat) } else { lat })
    }
    fn project_line(&self, line: &[Pt], tol: f64) -> Vec<(u8, Vec<Pt>)> {
        // Edges are straight in the latitude given, so each point added to one is converted itself.
        crate::vector::project::project_line_by(|lat| self.cut_lat(lat), line, tol)
    }
}

/// Web Mercator (EPSG:3857) on the unit square, latitude clamped to +-85.0511 degrees. Edges are
/// taken as straight in the projection (as web map tools do), so no points are added; a line is
/// split where it crosses the antimeridian, the face's west and east edges.
#[derive(Debug, Clone, Copy, Default)]
pub struct WebMercator;

/// The latitude at the top of the square: atan(sinh(pi)).
pub const MAX_LAT: f64 = 85.051_128_779_806_59;

impl WebMercator {
    /// x (not wrapped) and y of a point.
    #[inline]
    fn xy(lon: f64, lat: f64) -> (f64, f64) {
        let x = (lon + 180.0) * (1.0 / 360.0);
        if lat >= MAX_LAT {
            return (x, 1.0);
        }
        if lat <= -MAX_LAT {
            return (x, 0.0);
        }
        // asinh(tan(phi)) == 0.5 * ln((1 + sin(phi)) / (1 - sin(phi)));
        // sin + ln is noticeably faster than tan + asinh on glibc/libm.
        let s = (lat * (std::f64::consts::PI / 180.0)).sin();
        let y = 0.5 + ((1.0 + s) / (1.0 - s)).ln() * (0.25 * std::f64::consts::FRAC_1_PI);
        (x, y.clamp(0.0, 1.0))
    }
}

impl TileProjection for WebMercator {
    fn faces(&self) -> u8 {
        1
    }
    fn to_face(&self, lon: f64, lat: f64) -> FaceXY {
        let (x, y) = Self::xy(lon, lat);
        let x = x.rem_euclid(1.0);
        FaceXY { face: 0, x, y }
    }
    fn to_lon_lat(&self, _face: u8, x: f64, y: f64) -> (f64, f64) {
        let lon = x * 360.0 - 180.0;
        let lat = ((2.0 * y - 1.0) * std::f64::consts::PI).sinh().atan().to_degrees();
        (lon, lat)
    }
    fn project_line(&self, line: &[Pt], _tol: f64) -> Vec<(u8, Vec<Pt>)> {
        let Some(&first) = line.first() else { return vec![] };
        let mut out: Vec<(u8, Vec<Pt>)> = Vec::with_capacity(1);
        // lon: the longitude unwrapped so far; raw: as given.
        let (mut lon, mut raw) = (first[0], first[0]);
        let (x0, y0) = Self::xy(lon, first[1]);
        // The world copy the line is in: its points are at x - k.
        let mut k = if (0.0..=1.0).contains(&x0) { 0.0 } else { x0.floor() };
        let mut prev = [x0, y0];
        let mut cur = Vec::with_capacity(line.len());
        cur.push([x0 - k, y0]);
        for p in &line[1..] {
            // Unwrapped: within 180 degrees of the point before; but an edge from one side of the
            // antimeridian exactly to the other (along the box of the world) is taken as given.
            let mut l = lon + (p[0] - raw);
            if !(raw.abs() == 180.0 && p[0].abs() == 180.0) {
                while l - lon > 180.0 {
                    l -= 360.0;
                }
                while l - lon < -180.0 {
                    l += 360.0;
                }
            }
            (lon, raw) = (l, p[0]);
            let (x, y) = Self::xy(l, p[1]);
            // Cross the edges between the copies, east or west.
            while x > k + 1.0 || x < k {
                let (edge, next) = if x > k + 1.0 { (k + 1.0, k + 1.0) } else { (k, k - 1.0) };
                let t = (edge - prev[0]) / (x - prev[0]);
                let ye = prev[1] + (y - prev[1]) * t;
                cur.push([edge - k, ye]);
                out.push((0, std::mem::take(&mut cur)));
                k = next;
                cur.push([edge - k, ye]);
            }
            cur.push([x - k, y]);
            prev = [x, y];
        }
        out.push((0, cur));
        out.retain(|(_, pts)| pts.len() >= 2);
        out
    }
    fn project_polygon(&self, outer: &[Pt], holes: &[Vec<Pt>], tol: f64) -> Vec<(u8, Vec<Polygon>)> {
        if holes.is_empty() && outer.len() >= 4 {
            let first = outer[0];
            let (mut lon, mut raw) = (first[0], first[0]);
            let (x0, y0) = Self::xy(lon, first[1]);
            let k = if (0.0..=1.0).contains(&x0) { 0.0 } else { x0.floor() };
            let mut pts = Vec::with_capacity(outer.len());
            pts.push([x0 - k, y0]);
            let mut crossed = false;
            for p in &outer[1..] {
                let mut l = lon + (p[0] - raw);
                if !(raw.abs() == 180.0 && p[0].abs() == 180.0) {
                    while l - lon > 180.0 {
                        l -= 360.0;
                    }
                    while l - lon < -180.0 {
                        l += 360.0;
                    }
                }
                (lon, raw) = (l, p[0]);
                let (x, y) = Self::xy(l, p[1]);
                if x > k + 1.0 || x < k {
                    crossed = true;
                    break;
                }
                pts.push([x - k, y]);
            }
            if !crossed {
                let (a, b) = (pts[0], pts[pts.len() - 1]);
                if (a[0] - b[0]).abs() < 1e-9 && (a[1] - b[1]).abs() < 1e-9 {
                    let n = pts.len();
                    pts[n - 1] = a;
                    return vec![(0, vec![(pts, vec![])])];
                }
            }
        }
        crate::vector::project::polygon_from_lines(outer, holes, |r| self.project_line(r, tol))
    }
}

impl WebMercator {
    /// Inclusive `(ix0, ix1, iy0, iy1)` tile range in north-up face coordinates at zoom `z`
    /// covering `[min_lon, min_lat, max_lon, max_lat]`.
    pub fn tile_range(z: u8, bounds: [f64; 4]) -> (u32, u32, u32, u32) {
        let [min_lon, min_lat, max_lon, max_lat] = bounds;
        let (x0, y0) = Self::xy(min_lon.clamp(-180.0, 180.0), min_lat);
        let (x1, y1) = Self::xy(max_lon.clamp(-180.0, 180.0), max_lat);
        let n = (1u32 << z) as f64;
        let last = (1u32 << z) - 1;
        let tile = |v: f64| ((v * n).floor().max(0.0) as u32).min(last);
        let (ix0, ix1) = (tile(x0.min(x1)), tile(x0.max(x1)));
        let (iy0, iy1) = (tile(y0.min(y1)), tile(y0.max(y1)));
        (ix0, ix1, iy0, iy1)
    }

    /// Whether a north-up tile key `(z, face, ix, iy)` intersects `bounds` (`[min_lon, min_lat, max_lon, max_lat]`).
    pub fn tile_in_bounds(key: (u8, u8, u32, u32), bounds: [f64; 4]) -> bool {
        let (z, _, ix, iy) = key;
        let (ix0, ix1, iy0, iy1) = Self::tile_range(z, bounds);
        ix >= ix0 && ix <= ix1 && iy >= iy0 && iy <= iy1
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn web_mercator_xy_matches_tan_asinh() {
        for deg in -85..=85 {
            let lat = deg as f64 + 0.123456;
            let (_, y) = WebMercator::xy(139.7, lat);
            let ref_y = (0.5 + lat.to_radians().tan().asinh() / (2.0 * std::f64::consts::PI)).clamp(0.0, 1.0);
            assert!((y - ref_y).abs() < 1e-14, "lat={lat}: y={y}, ref={ref_y}");
        }
    }

    #[test]
    fn web_mercator_project_polygon_matches_generic() {
        let wm = WebMercator;
        // Normal building ring (no antimeridian crossing)
        let outer = vec![[139.70, 35.68], [139.71, 35.68], [139.71, 35.69], [139.70, 35.69], [139.70, 35.68]];
        let fast = wm.project_polygon(&outer, &[], 0.0);
        let generic = crate::vector::project::polygon_from_lines(&outer, &[], |r| wm.project_line(r, 0.0));
        assert_eq!(fast, generic);

        // Antimeridian crossing polygon
        let cross = vec![[179.5, 10.0], [-179.5, 10.0], [-179.5, 11.0], [179.5, 11.0], [179.5, 10.0]];
        let fast_c = wm.project_polygon(&cross, &[], 0.0);
        let generic_c = crate::vector::project::polygon_from_lines(&cross, &[], |r| wm.project_line(r, 0.0));
        assert_eq!(fast_c, generic_c);
    }
}
