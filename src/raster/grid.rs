//! Georeferenced raster grids and resampling in body-agnostic longitude/latitude degrees
//! (and native EPSG:3857 Web Mercator metres).

use crate::core::projection::{MAX_LAT, TileProjection, WebMercator};
use crate::raster::crs::Projection;

/// WGS84 equatorial radius used by EPSG:3857 (Pseudo-Mercator), in metres.
pub const WEB_MERCATOR_R: f64 = 6_378_137.0;
/// Half-circumference of the Web Mercator world (`PI * 6378137`), in metres.
pub const WEB_MERCATOR_HALF_WORLD: f64 = std::f64::consts::PI * WEB_MERCATOR_R;

/// Coordinate reference system of a raster grid's [`GeoTransform`].
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub enum GridCrs {
    /// Geographic / planetographic longitude & latitude in degrees (`EPSG:4326`, etc.).
    #[default]
    Geographic,
    /// Projected Web Mercator metres (`EPSG:3857`).
    WebMercator3857,
    /// Metres of another map projection.
    Projected(Projection),
}

/// Convert geographic `(lon, lat)` degrees to EPSG:3857 metres `(x, y)`.
#[inline]
pub fn lon_lat_to_mercator_m(lon: f64, lat: f64) -> (f64, f64) {
    let x = lon * (WEB_MERCATOR_HALF_WORLD / 180.0);
    let lat_c = lat.clamp(-MAX_LAT, MAX_LAT);
    let s = (lat_c * (std::f64::consts::PI / 180.0)).sin();
    let y = 0.5 * ((1.0 + s) / (1.0 - s)).ln() * WEB_MERCATOR_R;
    (x, y)
}

/// Convert EPSG:3857 metres `(x, y)` to geographic `(lon, lat)` degrees.
#[inline]
pub fn mercator_m_to_lon_lat(x: f64, y: f64) -> (f64, f64) {
    let lon = x * (180.0 / WEB_MERCATOR_HALF_WORLD);
    let lat = (y / WEB_MERCATOR_R).sinh().atan().to_degrees();
    (lon, lat)
}

/// Geographic bounding box in degrees (`west <= east`, `south <= north`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LonLatBounds {
    pub west: f64,
    pub south: f64,
    pub east: f64,
    pub north: f64,
}

impl LonLatBounds {
    pub fn global() -> Self {
        Self { west: -180.0, south: -90.0, east: 180.0, north: 90.0 }
    }

    pub fn is_global_lon(&self) -> bool {
        (self.east - self.west) >= 359.5
    }

    /// Whether two geographic bounding boxes may overlap (accounting for global longitude wrap).
    pub fn overlaps(&self, other: &LonLatBounds) -> bool {
        if self.north < other.south || self.south > other.north {
            return false;
        }
        if self.is_global_lon() || other.is_global_lon() {
            return true;
        }
        if self.east >= other.west && self.west <= other.east {
            return true;
        }
        // Check +/- 360 degree wrapped overlap.
        (self.east + 360.0 >= other.west && self.west + 360.0 <= other.east) || (self.east - 360.0 >= other.west && self.west - 360.0 <= other.east)
    }

    pub fn contains(&self, lon: f64, lat: f64) -> bool {
        if lat < self.south || lat > self.north {
            return false;
        }
        if self.is_global_lon() {
            return true;
        }
        let l = self.normalize_lon(lon);
        l >= self.west && l <= self.east
    }

    fn normalize_lon(&self, mut lon: f64) -> f64 {
        while lon < self.west - 180.0 {
            lon += 360.0;
        }
        while lon > self.east + 180.0 {
            lon -= 360.0;
        }
        lon
    }
}

/// Resampling kernel for inverse-projection raster warping.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Resampling {
    Nearest,
    Bilinear,
}

/// Affine mapping between pixel coordinates `(col, row)` and geographic/planetographic `(lon, lat)` degrees.
/// Pixel `(0, 0)` upper-left corner sits at `(origin_lon, origin_lat)`; typically `pixel_lat < 0`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GeoTransform {
    pub origin_lon: f64,
    pub origin_lat: f64,
    pub pixel_lon: f64,
    pub pixel_lat: f64,
}

impl GeoTransform {
    /// Convert `(lon, lat)` to continuous pixel coordinates where integer `(c, r)` is pixel center `(c + 0.5, r + 0.5)`.
    pub fn lon_lat_to_pixel(&self, lon: f64, lat: f64) -> (f64, f64) {
        let col = (lon - self.origin_lon) / self.pixel_lon - 0.5;
        let row = (lat - self.origin_lat) / self.pixel_lat - 0.5;
        (col, row)
    }

    pub fn bounds(&self, width: usize, height: usize) -> LonLatBounds {
        let lon0 = self.origin_lon;
        let lon1 = self.origin_lon + self.pixel_lon * width as f64;
        let lat0 = self.origin_lat;
        let lat1 = self.origin_lat + self.pixel_lat * height as f64;
        LonLatBounds { west: lon0.min(lon1), east: lon0.max(lon1), south: lat0.min(lat1), north: lat0.max(lat1) }
    }
}

/// Any georeferenced RGBA imagery source that can be sampled at `(lon, lat)` in degrees.
pub trait ImagerySource: Send + Sync {
    fn bounds(&self) -> LonLatBounds;
    fn sample(&self, lon: f64, lat: f64, mode: Resampling) -> Option<[u8; 4]>;
    /// Sample directly in Web Mercator unit-square face coordinates `(fx, fy)` in `[0, 1]`
    /// (north-up: `fx=0` is `-180°`, `fy=1` is `+85.0511°`). EPSG:3857 sources override this to
    /// avoid `3857 -> lon/lat -> 3857` round-trips.
    fn sample_mercator(&self, fx: f64, fy: f64, mode: Resampling) -> Option<[u8; 4]> {
        let (lon, lat) = WebMercator.to_lon_lat(0, fx, fy);
        self.sample(lon, lat, mode)
    }
    /// Render a single north-up Web Mercator tile `(z, ix, iy)` of `size x size` RGBA8 pixels.
    /// Returns `None` if all pixels are transparent (`alpha == 0`).
    /// Implementations may precompute per-column/per-row transforms, prune mosaic panels once
    /// per tile, and fetch GeoTIFF chunks once per tile without per-pixel locking.
    fn render_tile_mercator(&self, z: u8, ix: u32, iy: u32, size: u32, mode: Resampling) -> Option<Vec<u8>> {
        let n = (1u64 << z) as f64;
        let s = size as f64;
        let mut rgba = vec![0u8; (size * size * 4) as usize];
        let mut any = false;
        for row in 0..size {
            let fy = (iy as f64 + ((size - 1 - row) as f64 + 0.5) / s) / n;
            for col in 0..size {
                let fx = (ix as f64 + (col as f64 + 0.5) / s) / n;
                if let Some(p) = self.sample_mercator(fx, fy, mode) {
                    if p[3] > 0 {
                        any = true;
                    }
                    let off = ((row * size + col) * 4) as usize;
                    rgba[off..off + 4].copy_from_slice(&p);
                }
            }
        }
        if any { Some(rgba) } else { None }
    }
    /// Render a single north-up tile from precomputed per-pixel `(lon, lat)` coordinates (row-major,
    /// `size * size` entries) and their conservative geographic `tile_bounds`.
    /// Enables panel pruning and per-tile lock-free chunk fetching for arbitrary projections (e.g. HEALPix).
    fn render_tile_lon_lats(&self, lon_lats: &[(f64, f64)], tile_bounds: LonLatBounds, size: u32, mode: Resampling) -> Option<Vec<u8>> {
        let _ = tile_bounds;
        let sz = size as usize;
        let mut rgba = vec![0u8; sz * sz * 4];
        let mut any = false;
        for (i, &(lon, lat)) in lon_lats.iter().enumerate() {
            if let Some(p) = self.sample(lon, lat, mode) {
                if p[3] > 0 {
                    any = true;
                }
                let off = i * 4;
                rgba[off..off + 4].copy_from_slice(&p);
            }
        }
        if any { Some(rgba) } else { None }
    }
    /// Return any deferred I/O or decode error recorded during parallel sampling (e.g. corrupt
    /// on-demand GeoTIFF chunks) so builds fail loudly instead of silently writing holes.
    fn check_error(&self) -> anyhow::Result<()> {
        Ok(())
    }
}

/// Precompute Web Mercator tile geographic bounds (`west, south, east, north`) for north-up `(z, ix, iy)`.
#[inline]
pub fn mercator_tile_bounds(z: u8, ix: u32, iy: u32) -> LonLatBounds {
    let n = (1u64 << z) as f64;
    let x0 = ix as f64 / n;
    let x1 = (ix + 1) as f64 / n;
    let y0 = iy as f64 / n;
    let y1 = (iy + 1) as f64 / n;
    let (west, south) = WebMercator.to_lon_lat(0, x0, y0);
    let (east, north) = WebMercator.to_lon_lat(0, x1, y1);
    LonLatBounds { west, south, east, north }
}

/// The longitude and latitude of each pixel of a north-up Web Mercator tile, row by row.
pub fn mercator_lon_lats(z: u8, ix: u32, iy: u32, size: u32) -> Vec<(f64, f64)> {
    let (n, s) = ((1u64 << z) as f64, size as f64);
    let lons: Vec<f64> = (0..size).map(|c| (ix as f64 + (c as f64 + 0.5) / s) / n * 360.0 - 180.0).collect();
    let lat = |r: u32| {
        let fy = (iy as f64 + ((size - 1 - r) as f64 + 0.5) / s) / n;
        ((2.0 * fy - 1.0) * std::f64::consts::PI).sinh().atan().to_degrees()
    };
    (0..size)
        .flat_map(|r| {
            let lat = lat(r);
            lons.iter().map(move |&lon| (lon, lat))
        })
        .collect()
}

/// Precompute source pixel column & row arrays for a north-up Web Mercator tile `(z, ix, iy)`, for
/// a raster whose columns and rows are the tile's (none in another projection).
pub fn precompute_mercator_col_row(z: u8, ix: u32, iy: u32, size: u32, tf: &GeoTransform, crs: GridCrs, width: usize, height: usize) -> Option<(Vec<f64>, Vec<f64>, bool)> {
    let n = (1u64 << z) as f64;
    let s = size as f64;
    let raw = tf.bounds(width, height);
    let mut cols = Vec::with_capacity(size as usize);
    let mut rows = Vec::with_capacity(size as usize);
    match crs {
        GridCrs::Geographic => {
            let wrap_x = raw.is_global_lon();
            for col in 0..size {
                let fx = (ix as f64 + (col as f64 + 0.5) / s) / n;
                let mut lon = fx * 360.0 - 180.0;
                if wrap_x {
                    while lon < raw.west {
                        lon += 360.0;
                    }
                    while lon >= raw.east {
                        lon -= 360.0;
                    }
                }
                cols.push((lon - tf.origin_lon) / tf.pixel_lon - 0.5);
            }
            for row in 0..size {
                let fy = (iy as f64 + ((size - 1 - row) as f64 + 0.5) / s) / n;
                let lat = ((2.0 * fy - 1.0) * std::f64::consts::PI).sinh().atan().to_degrees();
                rows.push((lat - tf.origin_lat) / tf.pixel_lat - 0.5);
            }
            Some((cols, rows, wrap_x))
        }
        GridCrs::WebMercator3857 => {
            let wrap_x = (raw.east - raw.west) >= (2.0 * WEB_MERCATOR_HALF_WORLD - 1e3);
            for col in 0..size {
                let fx = (ix as f64 + (col as f64 + 0.5) / s) / n;
                let mx = (fx * 2.0 - 1.0) * WEB_MERCATOR_HALF_WORLD;
                cols.push((mx - tf.origin_lon) / tf.pixel_lon - 0.5);
            }
            for row in 0..size {
                let fy = (iy as f64 + ((size - 1 - row) as f64 + 0.5) / s) / n;
                let my = (fy * 2.0 - 1.0) * WEB_MERCATOR_HALF_WORLD;
                rows.push((my - tf.origin_lat) / tf.pixel_lat - 0.5);
            }
            Some((cols, rows, wrap_x))
        }
        GridCrs::Projected(_) => None,
    }
}

/// Any georeferenced elevation source that can be sampled at `(lon, lat)` in degrees (meters).
pub trait DemSource: Send + Sync {
    fn bounds(&self) -> LonLatBounds;
    fn sample(&self, lon: f64, lat: f64, mode: Resampling) -> Option<f32>;
    /// Sample directly in Web Mercator unit-square face coordinates `(fx, fy)` in `[0, 1]`.
    fn sample_mercator(&self, fx: f64, fy: f64, mode: Resampling) -> Option<f32> {
        let (lon, lat) = WebMercator.to_lon_lat(0, fx, fy);
        self.sample(lon, lat, mode)
    }
}

/// In-memory RGBA8 raster grid in geographic degrees or native EPSG:3857 metres.
#[derive(Debug, Clone)]
pub struct RgbaGrid {
    pub width: usize,
    pub height: usize,
    pub transform: GeoTransform,
    pub crs: GridCrs,
    /// Row-major RGBA bytes (`width * height * 4`).
    pub data: Vec<u8>,
}

impl RgbaGrid {
    pub fn new(width: usize, height: usize, transform: GeoTransform, data: Vec<u8>) -> Self {
        Self::new_with_crs(width, height, transform, GridCrs::Geographic, data)
    }

    pub fn new_with_crs(width: usize, height: usize, transform: GeoTransform, crs: GridCrs, data: Vec<u8>) -> Self {
        assert_eq!(data.len(), width * height * 4);
        Self { width, height, transform, crs, data }
    }

    fn pixel(&self, c: isize, r: isize, wrap_x: bool) -> Option<[u8; 4]> {
        if r < 0 || r >= self.height as isize {
            return None;
        }
        let col = if wrap_x {
            c.rem_euclid(self.width as isize) as usize
        } else if c < 0 || c >= self.width as isize {
            return None;
        } else {
            c as usize
        };
        let idx = (r as usize * self.width + col) * 4;
        Some([self.data[idx], self.data[idx + 1], self.data[idx + 2], self.data[idx + 3]])
    }

    fn sample_pixel(&self, col: f64, row: f64, wrap_x: bool, mode: Resampling) -> Option<[u8; 4]> {
        match mode {
            Resampling::Nearest => self.pixel(col.round() as isize, row.round() as isize, wrap_x),
            Resampling::Bilinear => {
                let c0 = col.floor() as isize;
                let r0 = row.floor() as isize;
                let fx = col - c0 as f64;
                let fy = row - r0 as f64;
                let samples = [
                    (self.pixel(c0, r0, wrap_x), (1.0 - fx) * (1.0 - fy)),
                    (self.pixel(c0 + 1, r0, wrap_x), fx * (1.0 - fy)),
                    (self.pixel(c0, r0 + 1, wrap_x), (1.0 - fx) * fy),
                    (self.pixel(c0 + 1, r0 + 1, wrap_x), fx * fy),
                ];
                let (mut r_acc, mut g_acc, mut b_acc, mut a_acc, mut w_rgb, mut w_all) = (0.0, 0.0, 0.0, 0.0, 0.0, 0.0);
                for (px, w) in samples {
                    let Some(p) = px else { continue };
                    let a = p[3] as f64 / 255.0;
                    w_all += w;
                    a_acc += w * a;
                    let wa = w * a;
                    w_rgb += wa;
                    r_acc += wa * p[0] as f64;
                    g_acc += wa * p[1] as f64;
                    b_acc += wa * p[2] as f64;
                }
                if w_all == 0.0 {
                    return None;
                }
                if w_rgb == 0.0 {
                    return Some([0, 0, 0, 0]);
                }
                Some([
                    (r_acc / w_rgb).round().clamp(0.0, 255.0) as u8,
                    (g_acc / w_rgb).round().clamp(0.0, 255.0) as u8,
                    (b_acc / w_rgb).round().clamp(0.0, 255.0) as u8,
                    ((a_acc / w_all) * 255.0).round().clamp(0.0, 255.0) as u8,
                ])
            }
        }
    }
}

impl ImagerySource for RgbaGrid {
    fn bounds(&self) -> LonLatBounds {
        let raw = self.transform.bounds(self.width, self.height);
        match self.crs {
            GridCrs::Geographic => raw,
            GridCrs::WebMercator3857 => {
                let (west, south) = mercator_m_to_lon_lat(raw.west, raw.south);
                let (east, north) = mercator_m_to_lon_lat(raw.east, raw.north);
                LonLatBounds { west, south, east, north }
            }
            GridCrs::Projected(p) => p.bounds(&self.transform, self.width, self.height),
        }
    }

    fn sample(&self, lon: f64, lat: f64, mode: Resampling) -> Option<[u8; 4]> {
        match self.crs {
            GridCrs::Geographic => {
                let b = self.transform.bounds(self.width, self.height);
                let wrap_x = b.is_global_lon();
                let lon = if wrap_x {
                    let mut l = lon;
                    while l < b.west {
                        l += 360.0;
                    }
                    while l >= b.east {
                        l -= 360.0;
                    }
                    l
                } else {
                    lon
                };
                let (col, row) = self.transform.lon_lat_to_pixel(lon, lat);
                self.sample_pixel(col, row, wrap_x, mode)
            }
            GridCrs::WebMercator3857 => {
                let (mx, my) = lon_lat_to_mercator_m(lon, lat);
                let raw = self.transform.bounds(self.width, self.height);
                let wrap_x = (raw.east - raw.west) >= (2.0 * WEB_MERCATOR_HALF_WORLD - 1e3);
                let (col, row) = self.transform.lon_lat_to_pixel(mx, my);
                self.sample_pixel(col, row, wrap_x, mode)
            }
            GridCrs::Projected(p) => {
                let (x, y) = p.forward(lon, lat)?;
                let (col, row) = self.transform.lon_lat_to_pixel(x, y);
                self.sample_pixel(col, row, false, mode)
            }
        }
    }

    fn sample_mercator(&self, fx: f64, fy: f64, mode: Resampling) -> Option<[u8; 4]> {
        match self.crs {
            GridCrs::Geographic | GridCrs::Projected(_) => {
                let (lon, lat) = WebMercator.to_lon_lat(0, fx, fy);
                self.sample(lon, lat, mode)
            }
            GridCrs::WebMercator3857 => {
                let mx = (fx * 2.0 - 1.0) * WEB_MERCATOR_HALF_WORLD;
                let my = (fy * 2.0 - 1.0) * WEB_MERCATOR_HALF_WORLD;
                let raw = self.transform.bounds(self.width, self.height);
                let wrap_x = (raw.east - raw.west) >= (2.0 * WEB_MERCATOR_HALF_WORLD - 1e3);
                let (col, row) = self.transform.lon_lat_to_pixel(mx, my);
                self.sample_pixel(col, row, wrap_x, mode)
            }
        }
    }

    fn render_tile_mercator(&self, z: u8, ix: u32, iy: u32, size: u32, mode: Resampling) -> Option<Vec<u8>> {
        let Some((cols, rows, wrap_x)) = precompute_mercator_col_row(z, ix, iy, size, &self.transform, self.crs, self.width, self.height) else {
            let tile = mercator_tile_bounds(z, ix, iy);
            return if self.bounds().overlaps(&tile) { self.render_tile_lon_lats(&mercator_lon_lats(z, ix, iy, size), tile, size, mode) } else { None };
        };
        let h_isize = self.height as isize;
        let w_isize = self.width as isize;
        // Quick vertical bounds rejection before allocating the tile buffer.
        let r_min = rows.iter().copied().fold(f64::INFINITY, f64::min).floor() as isize;
        let r_max = rows.iter().copied().fold(f64::NEG_INFINITY, f64::max).floor() as isize + 1;
        if r_max < 0 || r_min >= h_isize {
            return None;
        }
        if !wrap_x {
            let c_min = cols.iter().copied().fold(f64::INFINITY, f64::min).floor() as isize;
            let c_max = cols.iter().copied().fold(f64::NEG_INFINITY, f64::max).floor() as isize + 1;
            if c_max < 0 || c_min >= w_isize {
                return None;
            }
        }
        let mut rgba = vec![0u8; (size * size * 4) as usize];
        let mut any = false;
        let sz = size as usize;
        for r in 0..sz {
            let sr = rows[r];
            let row_off = r * sz * 4;
            for c in 0..sz {
                if let Some(p) = self.sample_pixel(cols[c], sr, wrap_x, mode) {
                    if p[3] > 0 {
                        any = true;
                    }
                    let off = row_off + c * 4;
                    rgba[off..off + 4].copy_from_slice(&p);
                }
            }
        }
        if any { Some(rgba) } else { None }
    }
}

/// In-memory f32 elevation raster grid in geographic degrees or native EPSG:3857 metres (meters).
#[derive(Debug, Clone)]
pub struct DemGrid {
    pub width: usize,
    pub height: usize,
    pub transform: GeoTransform,
    pub crs: GridCrs,
    /// Row-major elevation values (`width * height`). NaN or matching `nodata` means missing.
    pub data: Vec<f32>,
    pub nodata: Option<f32>,
}

impl DemGrid {
    pub fn new(width: usize, height: usize, transform: GeoTransform, data: Vec<f32>, nodata: Option<f32>) -> Self {
        Self::new_with_crs(width, height, transform, GridCrs::Geographic, data, nodata)
    }

    pub fn new_with_crs(width: usize, height: usize, transform: GeoTransform, crs: GridCrs, data: Vec<f32>, nodata: Option<f32>) -> Self {
        assert_eq!(data.len(), width * height);
        Self { width, height, transform, crs, data, nodata }
    }

    fn is_nodata(&self, v: f32) -> bool {
        if !v.is_finite() {
            return true;
        }
        self.nodata.is_some_and(|nd| (v - nd).abs() <= 1e-6 * nd.abs().max(1.0))
    }

    fn value(&self, c: isize, r: isize, wrap_x: bool) -> Option<f32> {
        if r < 0 || r >= self.height as isize {
            return None;
        }
        let col = if wrap_x {
            c.rem_euclid(self.width as isize) as usize
        } else if c < 0 || c >= self.width as isize {
            return None;
        } else {
            c as usize
        };
        let v = self.data[r as usize * self.width + col];
        if self.is_nodata(v) { None } else { Some(v) }
    }

    fn sample_value(&self, col: f64, row: f64, wrap_x: bool, mode: Resampling) -> Option<f32> {
        match mode {
            Resampling::Nearest => self.value(col.round() as isize, row.round() as isize, wrap_x),
            Resampling::Bilinear => {
                let c0 = col.floor() as isize;
                let r0 = row.floor() as isize;
                let fx = col - c0 as f64;
                let fy = row - r0 as f64;
                let samples = [
                    (self.value(c0, r0, wrap_x), (1.0 - fx) * (1.0 - fy)),
                    (self.value(c0 + 1, r0, wrap_x), fx * (1.0 - fy)),
                    (self.value(c0, r0 + 1, wrap_x), (1.0 - fx) * fy),
                    (self.value(c0 + 1, r0 + 1, wrap_x), fx * fy),
                ];
                let (mut sum, mut wsum) = (0.0, 0.0);
                for (val, w) in samples {
                    if let Some(v) = val {
                        sum += v as f64 * w;
                        wsum += w;
                    }
                }
                if wsum == 0.0 { None } else { Some((sum / wsum) as f32) }
            }
        }
    }
}

impl DemSource for DemGrid {
    fn bounds(&self) -> LonLatBounds {
        let raw = self.transform.bounds(self.width, self.height);
        match self.crs {
            GridCrs::Geographic => raw,
            GridCrs::WebMercator3857 => {
                let (west, south) = mercator_m_to_lon_lat(raw.west, raw.south);
                let (east, north) = mercator_m_to_lon_lat(raw.east, raw.north);
                LonLatBounds { west, south, east, north }
            }
            GridCrs::Projected(p) => p.bounds(&self.transform, self.width, self.height),
        }
    }

    fn sample(&self, lon: f64, lat: f64, mode: Resampling) -> Option<f32> {
        match self.crs {
            GridCrs::Geographic => {
                let b = self.transform.bounds(self.width, self.height);
                let wrap_x = b.is_global_lon();
                let lon = if wrap_x {
                    let mut l = lon;
                    while l < b.west {
                        l += 360.0;
                    }
                    while l >= b.east {
                        l -= 360.0;
                    }
                    l
                } else {
                    lon
                };
                let (col, row) = self.transform.lon_lat_to_pixel(lon, lat);
                self.sample_value(col, row, wrap_x, mode)
            }
            GridCrs::WebMercator3857 => {
                let (mx, my) = lon_lat_to_mercator_m(lon, lat);
                let raw = self.transform.bounds(self.width, self.height);
                let wrap_x = (raw.east - raw.west) >= (2.0 * WEB_MERCATOR_HALF_WORLD - 1e3);
                let (col, row) = self.transform.lon_lat_to_pixel(mx, my);
                self.sample_value(col, row, wrap_x, mode)
            }
            GridCrs::Projected(p) => {
                let (x, y) = p.forward(lon, lat)?;
                let (col, row) = self.transform.lon_lat_to_pixel(x, y);
                self.sample_value(col, row, false, mode)
            }
        }
    }

    fn sample_mercator(&self, fx: f64, fy: f64, mode: Resampling) -> Option<f32> {
        match self.crs {
            GridCrs::Geographic | GridCrs::Projected(_) => {
                let (lon, lat) = WebMercator.to_lon_lat(0, fx, fy);
                self.sample(lon, lat, mode)
            }
            GridCrs::WebMercator3857 => {
                let mx = (fx * 2.0 - 1.0) * WEB_MERCATOR_HALF_WORLD;
                let my = (fy * 2.0 - 1.0) * WEB_MERCATOR_HALF_WORLD;
                let raw = self.transform.bounds(self.width, self.height);
                let wrap_x = (raw.east - raw.west) >= (2.0 * WEB_MERCATOR_HALF_WORLD - 1e3);
                let (col, row) = self.transform.lon_lat_to_pixel(mx, my);
                self.sample_value(col, row, wrap_x, mode)
            }
        }
    }
}

fn union_bounds(list: impl Iterator<Item = LonLatBounds>) -> Option<LonLatBounds> {
    let mut acc: Option<LonLatBounds> = None;
    for b in list {
        acc = Some(match acc {
            None => b,
            Some(a) => LonLatBounds { west: a.west.min(b.west), south: a.south.min(b.south), east: a.east.max(b.east), north: a.north.max(b.north) },
        });
    }
    acc
}

/// Multi-tile imagery mosaic backed by a list of [`RgbaGrid`]s.
pub struct ImageryMosaic {
    grids: Vec<(LonLatBounds, RgbaGrid)>,
    bounds: LonLatBounds,
}

impl ImageryMosaic {
    pub fn new(grids: Vec<RgbaGrid>) -> anyhow::Result<Self> {
        let with_bounds: Vec<_> = grids.into_iter().map(|g| (g.bounds(), g)).collect();
        let bounds = union_bounds(with_bounds.iter().map(|(b, _)| *b)).ok_or_else(|| anyhow::anyhow!("imagery mosaic requires at least one grid"))?;
        Ok(Self { grids: with_bounds, bounds })
    }
}

impl ImagerySource for ImageryMosaic {
    fn bounds(&self) -> LonLatBounds {
        self.bounds
    }

    fn sample(&self, lon: f64, lat: f64, mode: Resampling) -> Option<[u8; 4]> {
        for (b, g) in &self.grids {
            if b.contains(lon, lat) {
                if let Some(p) = g.sample(lon, lat, mode) {
                    if p[3] > 0 {
                        return Some(p);
                    }
                }
            }
        }
        None
    }

    fn sample_mercator(&self, fx: f64, fy: f64, mode: Resampling) -> Option<[u8; 4]> {
        let (lon, lat) = WebMercator.to_lon_lat(0, fx, fy);
        for (b, g) in &self.grids {
            if b.contains(lon, lat) {
                if let Some(p) = g.sample_mercator(fx, fy, mode) {
                    if p[3] > 0 {
                        return Some(p);
                    }
                }
            }
        }
        None
    }

    fn render_tile_mercator(&self, z: u8, ix: u32, iy: u32, size: u32, mode: Resampling) -> Option<Vec<u8>> {
        let tb = mercator_tile_bounds(z, ix, iy);
        // Select candidate panels once per tile (preserving first-panel-wins order).
        let mut cands: Vec<usize> = Vec::new();
        for (i, (b, _)) in self.grids.iter().enumerate() {
            if b.overlaps(&tb) {
                cands.push(i);
            }
        }
        match cands.as_slice() {
            [] => None,
            [only] => self.grids[*only].1.render_tile_mercator(z, ix, iy, size, mode),
            many => {
                // Multi-panel boundary tile: precompute lon/lat once per column/row and check only candidates.
                let n = (1u64 << z) as f64;
                let s = size as f64;
                let sz = size as usize;
                let fxs: Vec<f64> = (0..size).map(|c| (ix as f64 + (c as f64 + 0.5) / s) / n).collect();
                let fys: Vec<f64> = (0..size).map(|r| (iy as f64 + ((size - 1 - r) as f64 + 0.5) / s) / n).collect();
                let lons: Vec<f64> = fxs.iter().map(|&fx| fx * 360.0 - 180.0).collect();
                let lats: Vec<f64> = fys.iter().map(|&fy| ((2.0 * fy - 1.0) * std::f64::consts::PI).sinh().atan().to_degrees()).collect();
                let mut rgba = vec![0u8; sz * sz * 4];
                let mut any = false;
                for r in 0..sz {
                    let lat = lats[r];
                    let fy = fys[r];
                    let row_off = r * sz * 4;
                    for c in 0..sz {
                        let lon = lons[c];
                        let fx = fxs[c];
                        for &ci in many {
                            let (b, g) = &self.grids[ci];
                            if b.contains(lon, lat) {
                                let p = match g.crs {
                                    GridCrs::Geographic | GridCrs::Projected(_) => g.sample(lon, lat, mode),
                                    GridCrs::WebMercator3857 => g.sample_mercator(fx, fy, mode),
                                };
                                if let Some(p) = p {
                                    if p[3] > 0 {
                                        any = true;
                                        let off = row_off + c * 4;
                                        rgba[off..off + 4].copy_from_slice(&p);
                                        break;
                                    }
                                }
                            }
                        }
                    }
                }
                if any { Some(rgba) } else { None }
            }
        }
    }
    fn render_tile_lon_lats(&self, lon_lats: &[(f64, f64)], tile_bounds: LonLatBounds, size: u32, mode: Resampling) -> Option<Vec<u8>> {
        let mut cands: Vec<usize> = Vec::new();
        for (i, (b, _)) in self.grids.iter().enumerate() {
            if b.overlaps(&tile_bounds) {
                cands.push(i);
            }
        }
        match cands.as_slice() {
            [] => None,
            [only] => self.grids[*only].1.render_tile_lon_lats(lon_lats, tile_bounds, size, mode),
            many => {
                let sz = size as usize;
                let mut rgba = vec![0u8; sz * sz * 4];
                let mut any = false;
                for (i, &(lon, lat)) in lon_lats.iter().enumerate() {
                    for &ci in many {
                        let (b, g) = &self.grids[ci];
                        if b.contains(lon, lat) {
                            if let Some(p) = g.sample(lon, lat, mode) {
                                if p[3] > 0 {
                                    any = true;
                                    let off = i * 4;
                                    rgba[off..off + 4].copy_from_slice(&p);
                                    break;
                                }
                            }
                        }
                    }
                }
                if any { Some(rgba) } else { None }
            }
        }
    }
}

/// Multi-tile imagery mosaic backed by arbitrary boxed [`ImagerySource`]s (in-memory or on-demand tiled).
pub struct BoxedImageryMosaic {
    sources: Vec<(LonLatBounds, Box<dyn ImagerySource>)>,
    bounds: LonLatBounds,
}

impl BoxedImageryMosaic {
    pub fn new(sources: Vec<Box<dyn ImagerySource>>) -> anyhow::Result<Self> {
        let with_bounds: Vec<_> = sources.into_iter().map(|s| (s.bounds(), s)).collect();
        let bounds = union_bounds(with_bounds.iter().map(|(b, _)| *b)).ok_or_else(|| anyhow::anyhow!("imagery mosaic requires at least one source"))?;
        Ok(Self { sources: with_bounds, bounds })
    }
}

impl ImagerySource for BoxedImageryMosaic {
    fn bounds(&self) -> LonLatBounds {
        self.bounds
    }

    fn sample(&self, lon: f64, lat: f64, mode: Resampling) -> Option<[u8; 4]> {
        for (b, s) in &self.sources {
            if b.contains(lon, lat) {
                if let Some(p) = s.sample(lon, lat, mode) {
                    if p[3] > 0 {
                        return Some(p);
                    }
                }
            }
        }
        None
    }

    fn sample_mercator(&self, fx: f64, fy: f64, mode: Resampling) -> Option<[u8; 4]> {
        let (lon, lat) = WebMercator.to_lon_lat(0, fx, fy);
        for (b, s) in &self.sources {
            if b.contains(lon, lat) {
                if let Some(p) = s.sample_mercator(fx, fy, mode) {
                    if p[3] > 0 {
                        return Some(p);
                    }
                }
            }
        }
        None
    }

    fn render_tile_mercator(&self, z: u8, ix: u32, iy: u32, size: u32, mode: Resampling) -> Option<Vec<u8>> {
        let tb = mercator_tile_bounds(z, ix, iy);
        let mut cands: Vec<usize> = Vec::new();
        for (i, (b, _)) in self.sources.iter().enumerate() {
            if b.overlaps(&tb) {
                cands.push(i);
            }
        }
        match cands.as_slice() {
            [] => None,
            [only] => self.sources[*only].1.render_tile_mercator(z, ix, iy, size, mode),
            many => {
                // Composite per-panel rendered tiles in priority order so each panel still uses
                // its own per-tile chunk fetch and column/row transform fast path.
                let mut out: Option<Vec<u8>> = None;
                for &ci in many {
                    let Some(panel) = self.sources[ci].1.render_tile_mercator(z, ix, iy, size, mode) else {
                        continue;
                    };
                    match &mut out {
                        None => out = Some(panel),
                        Some(dst) => {
                            let mut all_opaque = true;
                            for (d, s) in dst.chunks_exact_mut(4).zip(panel.chunks_exact(4)) {
                                if d[3] == 0 {
                                    if s[3] > 0 {
                                        d.copy_from_slice(s);
                                    } else {
                                        all_opaque = false;
                                    }
                                }
                            }
                            if all_opaque {
                                break;
                            }
                        }
                    }
                }
                out
            }
        }
    }

    fn render_tile_lon_lats(&self, lon_lats: &[(f64, f64)], tile_bounds: LonLatBounds, size: u32, mode: Resampling) -> Option<Vec<u8>> {
        let mut cands: Vec<usize> = Vec::new();
        for (i, (b, _)) in self.sources.iter().enumerate() {
            if b.overlaps(&tile_bounds) {
                cands.push(i);
            }
        }
        match cands.as_slice() {
            [] => None,
            [only] => self.sources[*only].1.render_tile_lon_lats(lon_lats, tile_bounds, size, mode),
            many => {
                let mut out: Option<Vec<u8>> = None;
                for &ci in many {
                    let Some(panel) = self.sources[ci].1.render_tile_lon_lats(lon_lats, tile_bounds, size, mode) else {
                        continue;
                    };
                    match &mut out {
                        None => out = Some(panel),
                        Some(dst) => {
                            let mut all_opaque = true;
                            for (d, s) in dst.chunks_exact_mut(4).zip(panel.chunks_exact(4)) {
                                if d[3] == 0 {
                                    if s[3] > 0 {
                                        d.copy_from_slice(s);
                                    } else {
                                        all_opaque = false;
                                    }
                                }
                            }
                            if all_opaque {
                                break;
                            }
                        }
                    }
                }
                out
            }
        }
    }

    fn check_error(&self) -> anyhow::Result<()> {
        for (_, s) in &self.sources {
            s.check_error()?;
        }
        Ok(())
    }
}

/// Multi-tile DEM mosaic backed by a list of [`DemGrid`]s.
pub struct DemMosaic {
    grids: Vec<(LonLatBounds, DemGrid)>,
    bounds: LonLatBounds,
}

impl DemMosaic {
    pub fn new(grids: Vec<DemGrid>) -> anyhow::Result<Self> {
        let with_bounds: Vec<_> = grids.into_iter().map(|g| (g.bounds(), g)).collect();
        let bounds = union_bounds(with_bounds.iter().map(|(b, _)| *b)).ok_or_else(|| anyhow::anyhow!("DEM mosaic requires at least one grid"))?;
        Ok(Self { grids: with_bounds, bounds })
    }
}

impl DemSource for DemMosaic {
    fn bounds(&self) -> LonLatBounds {
        self.bounds
    }

    fn sample(&self, lon: f64, lat: f64, mode: Resampling) -> Option<f32> {
        for (b, g) in &self.grids {
            if b.contains(lon, lat) {
                if let Some(v) = g.sample(lon, lat, mode) {
                    return Some(v);
                }
            }
        }
        None
    }
}
