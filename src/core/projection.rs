//! The tile projection: longitude/latitude to faces, each a unit square cut into 2^k x 2^k tiles
//! at level k. Face coordinates are in [0, 1], x towards the east and y towards the north (as
//! far as a face has them), so that areas wind counter-clockwise with a positive area in both.
//!
//! - [`Healpix`]: EqualTiles, 12 faces, level = Norder.
//! - [`WebMercator`]: the XYZ tiles of web maps, one face, level = zoom. The tile row of XYZ counts
//!   from the top: row = 2^z - 1 - iy.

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
    /// A polygon (counter-clockwise outer ring, clockwise holes) per face it covers part of.
    fn project_polygon(&self, outer: &[Pt], holes: &[Vec<Pt>], tol: f64) -> Vec<(u8, Vec<Polygon>)> {
        crate::vector::project::polygon_from_lines(outer, holes, |r| self.project_line(r, tol))
    }
}

/// EqualTiles (SPEC.md): the HEALPix faces. Edges that are straight in longitude/latitude get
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

/// Web Mercator (EPSG:3857) on the unit square, latitude clamped to +-85.0511 degrees. Edges are
/// taken as straight in the projection (as web map tools do), so no points are added; a line is
/// split where it crosses the antimeridian, the face's west and east edges.
#[derive(Debug, Clone, Copy, Default)]
pub struct WebMercator;

/// The latitude at the top of the square: atan(sinh(pi)).
pub const MAX_LAT: f64 = 85.051_128_779_806_59;

impl WebMercator {
    /// x (not wrapped) and y of a point.
    fn xy(lon: f64, lat: f64) -> (f64, f64) {
        let x = (lon + 180.0) / 360.0;
        if lat >= MAX_LAT {
            return (x, 1.0);
        }
        if lat <= -MAX_LAT {
            return (x, 0.0);
        }
        let y = 0.5 + lat.to_radians().tan().asinh() / (2.0 * std::f64::consts::PI);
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
        let mut out: Vec<(u8, Vec<Pt>)> = vec![];
        let Some(&first) = line.first() else { return out };
        // lon: the longitude unwrapped so far; raw: as given.
        let (mut lon, mut raw) = (first[0], first[0]);
        let (x0, y0) = Self::xy(lon, first[1]);
        // The world copy the line is in: its points are at x - k.
        let mut k = if (0.0..=1.0).contains(&x0) { 0.0 } else { x0.floor() };
        let mut prev = [x0, y0];
        let mut cur = vec![[x0 - k, y0]];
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
