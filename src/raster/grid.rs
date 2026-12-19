//! Georeferenced raster grids and resampling in body-agnostic longitude/latitude degrees.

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
        LonLatBounds {
            west: lon0.min(lon1),
            east: lon0.max(lon1),
            south: lat0.min(lat1),
            north: lat0.max(lat1),
        }
    }
}

/// Any georeferenced RGBA imagery source that can be sampled at `(lon, lat)` in degrees.
pub trait ImagerySource: Send + Sync {
    fn bounds(&self) -> LonLatBounds;
    fn sample(&self, lon: f64, lat: f64, mode: Resampling) -> Option<[u8; 4]>;
}

/// Any georeferenced elevation source that can be sampled at `(lon, lat)` in degrees (meters).
pub trait DemSource: Send + Sync {
    fn bounds(&self) -> LonLatBounds;
    fn sample(&self, lon: f64, lat: f64, mode: Resampling) -> Option<f32>;
}

/// In-memory RGBA8 raster grid in longitude/latitude equirectangular coordinates.
#[derive(Debug, Clone)]
pub struct RgbaGrid {
    pub width: usize,
    pub height: usize,
    pub transform: GeoTransform,
    /// Row-major RGBA bytes (`width * height * 4`).
    pub data: Vec<u8>,
}

impl RgbaGrid {
    pub fn new(width: usize, height: usize, transform: GeoTransform, data: Vec<u8>) -> Self {
        assert_eq!(data.len(), width * height * 4);
        Self { width, height, transform, data }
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
}

impl ImagerySource for RgbaGrid {
    fn bounds(&self) -> LonLatBounds {
        self.transform.bounds(self.width, self.height)
    }

    fn sample(&self, lon: f64, lat: f64, mode: Resampling) -> Option<[u8; 4]> {
        let b = self.bounds();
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

/// In-memory f32 elevation raster grid in longitude/latitude equirectangular coordinates (meters).
#[derive(Debug, Clone)]
pub struct DemGrid {
    pub width: usize,
    pub height: usize,
    pub transform: GeoTransform,
    /// Row-major elevation values (`width * height`). NaN or matching `nodata` means missing.
    pub data: Vec<f32>,
    pub nodata: Option<f32>,
}

impl DemGrid {
    pub fn new(width: usize, height: usize, transform: GeoTransform, data: Vec<f32>, nodata: Option<f32>) -> Self {
        assert_eq!(data.len(), width * height);
        Self { width, height, transform, data, nodata }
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
}

impl DemSource for DemGrid {
    fn bounds(&self) -> LonLatBounds {
        self.transform.bounds(self.width, self.height)
    }

    fn sample(&self, lon: f64, lat: f64, mode: Resampling) -> Option<f32> {
        let b = self.bounds();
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

fn union_bounds(list: impl Iterator<Item = LonLatBounds>) -> Option<LonLatBounds> {
    let mut acc: Option<LonLatBounds> = None;
    for b in list {
        acc = Some(match acc {
            None => b,
            Some(a) => LonLatBounds {
                west: a.west.min(b.west),
                south: a.south.min(b.south),
                east: a.east.max(b.east),
                north: a.north.max(b.north),
            },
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
        let bounds = union_bounds(with_bounds.iter().map(|(b, _)| *b))
            .ok_or_else(|| anyhow::anyhow!("imagery mosaic requires at least one grid"))?;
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
}

/// Multi-tile DEM mosaic backed by a list of [`DemGrid`]s.
pub struct DemMosaic {
    grids: Vec<(LonLatBounds, DemGrid)>,
    bounds: LonLatBounds,
}

impl DemMosaic {
    pub fn new(grids: Vec<DemGrid>) -> anyhow::Result<Self> {
        let with_bounds: Vec<_> = grids.into_iter().map(|g| (g.bounds(), g)).collect();
        let bounds = union_bounds(with_bounds.iter().map(|(b, _)| *b))
            .ok_or_else(|| anyhow::anyhow!("DEM mosaic requires at least one grid"))?;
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
