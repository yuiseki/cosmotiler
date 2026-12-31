//! Map projections of GeoTIFFs in metres: Transverse Mercator (UTM, Japan's plane rectangular
//! systems, New Zealand's...) and Polar Stereographic, on an ellipsoid.
//!
//! Coordinates come out as longitude and latitude on the file's own datum. Those taken here by
//! their EPSG code are within a metre or two of WGS84, the difference `gdalwarp` leaves as well
//! without grids; codes of older datums (NAD27, Tokyo, OSGB36...), hundreds of metres off, are not
//! known here and so refused.

use anyhow::{Result, bail, ensure};

use crate::raster::grid::{GeoTransform, LonLatBounds};

const WGS84: Ellipsoid = Ellipsoid { a: 6_378_137.0, f: 1.0 / 298.257_223_563 };
const GRS80: Ellipsoid = Ellipsoid { a: 6_378_137.0, f: 1.0 / 298.257_222_101 };

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Ellipsoid {
    pub a: f64,
    pub f: f64,
}

/// The conformal latitude's tangent from the geodetic latitude's, with eccentricity `e` (Karney
/// 2011, eqs. 7-9).
fn conformal(tau: f64, e: f64) -> f64 {
    let h = tau.hypot(1.0);
    let s = (e * (e * tau / h).atanh()).sinh();
    tau * s.hypot(1.0) - s * h
}

/// The inverse of [`conformal`], by Newton's method (Karney 2011, eqs. 19-21).
fn geodetic(taup: f64, e: f64) -> f64 {
    let e2m = 1.0 - e * e;
    // Near a pole the equation is linear.
    let mut tau = if taup.abs() > 70.0 { taup * (e * e.atanh()).exp() } else { taup / e2m };
    if !tau.is_finite() || tau.abs() > 1e12 {
        return tau;
    }
    for _ in 0..6 {
        let t = conformal(tau, e);
        let d = (taup - t) / t.hypot(1.0) * (1.0 + e2m * tau * tau) / (e2m * tau.hypot(1.0));
        tau += d;
        if d.abs() < 1e-14 * tau.abs().max(1.0) {
            break;
        }
    }
    tau
}

/// Degrees from `from` to `lon`, in -180..180.
fn turn(lon: f64, from: f64) -> f64 {
    (lon - from + 180.0).rem_euclid(360.0) - 180.0
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Method {
    /// Krüger's series to the sixth order, good to micrometres within the widest zones in use.
    TransverseMercator { k: f64, xi0: f64, alpha: [f64; 6], beta: [f64; 6] },
    /// `k` is the radius on the map for each unit of the tangent of half the conformal colatitude.
    PolarStereographic { south: bool, k: f64 },
}

/// A map projection, from longitude and latitude in degrees to metres.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Projection {
    e: f64,
    lon0: f64,
    easting: f64,
    northing: f64,
    method: Method,
}

impl Projection {
    pub fn transverse_mercator(on: Ellipsoid, lon0: f64, lat0: f64, scale: f64, easting: f64, northing: f64) -> Self {
        let n = on.f / (2.0 - on.f);
        let e = (on.f * (2.0 - on.f)).sqrt();
        let n2 = n * n;
        let k = scale * on.a / (1.0 + n) * (1.0 + n2 / 4.0 + n2 * n2 / 64.0 + n2 * n2 * n2 / 256.0);
        // Coefficients of n, n^2, ... (Karney 2011, eqs. 35 and 36).
        let series = |c: [&[f64]; 6]| {
            let mut out = [0.0; 6];
            for (j, c) in c.iter().enumerate() {
                out[j] = n.powi(j as i32 + 1) * c.iter().rev().fold(0.0, |v, &c| v * n + c);
            }
            out
        };
        let alpha = series([
            &[1.0 / 2.0, -2.0 / 3.0, 5.0 / 16.0, 41.0 / 180.0, -127.0 / 288.0, 7891.0 / 37800.0],
            &[13.0 / 48.0, -3.0 / 5.0, 557.0 / 1440.0, 281.0 / 630.0, -1983433.0 / 1935360.0],
            &[61.0 / 240.0, -103.0 / 140.0, 15061.0 / 26880.0, 167603.0 / 181440.0],
            &[49561.0 / 161280.0, -179.0 / 168.0, 6601661.0 / 7257600.0],
            &[34729.0 / 80640.0, -3418889.0 / 1995840.0],
            &[212378941.0 / 319334400.0],
        ]);
        let beta = series([
            &[1.0 / 2.0, -2.0 / 3.0, 37.0 / 96.0, -1.0 / 360.0, -81.0 / 512.0, 96199.0 / 604800.0],
            &[1.0 / 48.0, 1.0 / 15.0, -437.0 / 1440.0, 46.0 / 105.0, -1118711.0 / 3870720.0],
            &[17.0 / 480.0, -37.0 / 840.0, -209.0 / 4480.0, 5569.0 / 90720.0],
            &[4397.0 / 161280.0, -11.0 / 504.0, -830251.0 / 7257600.0],
            &[4583.0 / 161280.0, -108847.0 / 3991680.0],
            &[20648693.0 / 638668800.0],
        ]);
        let mut p = Self { e, lon0, easting, northing: 0.0, method: Method::TransverseMercator { k, xi0: 0.0, alpha, beta } };
        let at_origin = p.forward(lon0, lat0).map_or(0.0, |(_, y)| y);
        p.northing = northing;
        p.method = Method::TransverseMercator { k, xi0: at_origin / k, alpha, beta };
        p
    }

    /// Of the pole `lat` is on the side of: true to scale at that latitude, or at the pole itself
    /// with the given scale.
    pub fn polar_stereographic(on: Ellipsoid, lon0: f64, lat: f64, scale: f64, easting: f64, northing: f64) -> Self {
        let e = (on.f * (2.0 - on.f)).sqrt();
        let k = if lat.abs() > 89.999_999 {
            2.0 * on.a * scale / ((1.0 + e).powf(1.0 + e) * (1.0 - e).powf(1.0 - e)).sqrt()
        } else {
            let (s, c) = lat.abs().to_radians().sin_cos();
            on.a * scale * c / (1.0 - (e * s).powi(2)).sqrt() / half_colatitude(conformal(s / c, e))
        };
        Self { e, lon0, easting, northing, method: Method::PolarStereographic { south: lat < 0.0, k } }
    }

    /// Easting and northing, or none so far from the projection's centre that no map has it there.
    #[inline]
    pub fn forward(&self, lon: f64, lat: f64) -> Option<(f64, f64)> {
        let turn = turn(lon, self.lon0);
        let (sin, cos) = turn.to_radians().sin_cos();
        match &self.method {
            Method::TransverseMercator { k, xi0, alpha, .. } => {
                if turn.abs() > 45.0 {
                    return None;
                }
                let taup = conformal(lat.to_radians().tan(), self.e);
                let (xi, eta) = (taup.atan2(cos), (sin / taup.hypot(cos)).asinh());
                let (dxi, deta) = waves(alpha, xi, eta);
                Some((self.easting + k * (eta + deta), self.northing + k * (xi + dxi - xi0)))
            }
            Method::PolarStereographic { south, k } => {
                let toward = if *south { -lat } else { lat };
                if toward < -45.0 {
                    return None;
                }
                let r = k * half_colatitude(conformal(toward.to_radians().tan(), self.e));
                Some((self.easting + r * sin, self.northing + if *south { r * cos } else { -r * cos }))
            }
        }
    }

    /// Longitude, not brought within -180..180, and latitude.
    pub fn inverse(&self, x: f64, y: f64) -> (f64, f64) {
        let (x, y) = (x - self.easting, y - self.northing);
        match &self.method {
            Method::TransverseMercator { k, xi0, beta, .. } => {
                let (xi, eta) = (y / k + xi0, x / k);
                let (dxi, deta) = waves(beta, xi, eta);
                let (xi, eta) = (xi - dxi, eta - deta);
                let (s, c) = (eta.sinh(), xi.cos());
                let taup = xi.sin() / s.hypot(c);
                (self.lon0 + s.atan2(c).to_degrees(), geodetic(taup, self.e).atan().to_degrees())
            }
            Method::PolarStereographic { south, k } => {
                let t = x.hypot(y) / k;
                let lat = if t == 0.0 { 90.0 } else { geodetic((1.0 / t - t) / 2.0, self.e).atan().to_degrees() };
                let lon = if t == 0.0 { 0.0 } else { x.atan2(if *south { y } else { -y }).to_degrees() };
                (self.lon0 + lon, if *south { -lat } else { lat })
            }
        }
    }

    /// The box in degrees around a raster of this projection. East of 180 or west of -180 where the
    /// raster crosses that meridian.
    pub fn bounds(&self, tf: &GeoTransform, width: usize, height: usize) -> LonLatBounds {
        const STEPS: usize = 64;
        let (w, h) = (width as f64, height as f64);
        let at = |c: f64, r: f64| self.inverse(tf.origin_lon + c * tf.pixel_lon, tf.origin_lat + r * tf.pixel_lat);
        let (mid, _) = at(w / 2.0, h / 2.0);
        let mut b = LonLatBounds { west: f64::INFINITY, south: f64::INFINITY, east: f64::NEG_INFINITY, north: f64::NEG_INFINITY };
        let mut add = |(lon, lat): (f64, f64)| {
            let lon = mid + turn(lon, mid);
            b = LonLatBounds { west: b.west.min(lon), south: b.south.min(lat), east: b.east.max(lon), north: b.north.max(lat) };
        };
        for i in 0..=STEPS {
            let t = i as f64 / STEPS as f64;
            [(t * w, 0.0), (t * w, h), (0.0, t * h), (w, t * h)].into_iter().for_each(|(c, r)| add(at(c, r)));
        }
        if let Method::PolarStereographic { south, .. } = self.method {
            let (c, r) = ((self.easting - tf.origin_lon) / tf.pixel_lon, (self.northing - tf.origin_lat) / tf.pixel_lat);
            if (0.0..=w).contains(&c) && (0.0..=h).contains(&r) {
                // Every meridian ends at the pole.
                (b.west, b.east) = (-180.0, 180.0);
                if south { b.south = -90.0 } else { b.north = 90.0 }
            }
        }
        // The sides bend between the steps.
        let pad = ((b.east - b.west).max(b.north - b.south) / STEPS as f64).min(0.1);
        let whole = b.east - b.west >= 360.0;
        LonLatBounds {
            west: if whole { b.west } else { b.west - pad },
            east: if whole { b.east } else { b.east + pad },
            south: (b.south - pad).max(-90.0),
            north: (b.north + pad).min(90.0),
        }
    }

    /// The projection of an EPSG code, if it is one of those known here.
    pub fn from_epsg(code: u16) -> Option<Self> {
        let utm = |on, zone: u16, south: bool| Self::utm(on, zone, south);
        let tm = Self::transverse_mercator;
        Some(match code {
            32601..=32660 => utm(WGS84, code - 32600, false),
            32701..=32760 => utm(WGS84, code - 32700, true),
            // NAD83, NAD83(2011).
            26901..=26923 => utm(GRS80, code - 26900, false),
            6328 | 6329 => utm(GRS80, code - 6269, false),
            6330..=6348 => utm(GRS80, code - 6329, false),
            // ETRS89, SIRGAS 2000, GDA94, GDA2020.
            25828..=25838 => utm(GRS80, code - 25800, false),
            31965..=31976 => utm(GRS80, code - 31954, false),
            31977..=31985 => utm(GRS80, code - 31960, true),
            28348..=28358 => utm(GRS80, code - 28300, true),
            7846..=7859 => utm(GRS80, code - 7800, true),
            // JGD2000, JGD2011: UTM and the plane rectangular systems I to XIX.
            3097..=3101 => utm(GRS80, code - 3046, false),
            6688..=6692 => utm(GRS80, code - 6637, false),
            2443..=2461 => Self::japan(code - 2443),
            6669..=6687 => Self::japan(code - 6669),
            // Korea 2000.
            5185..=5188 => tm(GRS80, 125.0 + 2.0 * f64::from(code - 5185), 38.0, 1.0, 200_000.0, 600_000.0),
            5179 => tm(GRS80, 127.5, 38.0, 0.9996, 1_000_000.0, 2_000_000.0),
            // New Zealand Transverse Mercator 2000.
            2193 => tm(GRS80, 173.0, 0.0, 0.9996, 1_600_000.0, 10_000_000.0),
            3031 => Self::polar_stereographic(WGS84, 0.0, -71.0, 1.0, 0.0, 0.0),
            3976 => Self::polar_stereographic(WGS84, 0.0, -70.0, 1.0, 0.0, 0.0),
            3413 => Self::polar_stereographic(WGS84, -45.0, 70.0, 1.0, 0.0, 0.0),
            3995 => Self::polar_stereographic(WGS84, 0.0, 71.0, 1.0, 0.0, 0.0),
            _ => return None,
        })
    }

    fn utm(on: Ellipsoid, zone: u16, south: bool) -> Self {
        Self::transverse_mercator(on, f64::from(zone) * 6.0 - 183.0, 0.0, 0.9996, 500_000.0, if south { 10_000_000.0 } else { 0.0 })
    }

    fn japan(zone: u16) -> Self {
        // Degrees and minutes: latitude and longitude of the origins.
        const ORIGINS: [[i16; 4]; 19] = [
            [33, 0, 129, 30],
            [33, 0, 131, 0],
            [36, 0, 132, 10],
            [33, 0, 133, 30],
            [36, 0, 134, 20],
            [36, 0, 136, 0],
            [36, 0, 137, 10],
            [36, 0, 138, 30],
            [36, 0, 139, 50],
            [40, 0, 140, 50],
            [44, 0, 140, 15],
            [44, 0, 142, 15],
            [44, 0, 144, 15],
            [26, 0, 142, 0],
            [26, 0, 127, 30],
            [26, 0, 124, 0],
            [26, 0, 131, 0],
            [20, 0, 136, 0],
            [26, 0, 154, 0],
        ];
        let [lat, lat_min, lon, lon_min] = ORIGINS[usize::from(zone)].map(f64::from);
        Self::transverse_mercator(GRS80, lon + lon_min / 60.0, lat + lat_min / 60.0, 0.9999, 0.0, 0.0)
    }

    /// The projection a file describes by its parameters instead of a code.
    pub fn from_keys(k: &Keys) -> Result<Self> {
        ensure!(matches!(k.angular_unit, None | Some(9102)), "projection parameters in unit {:?} are not supported", k.angular_unit);
        let on = match (k.semi_major, k.inverse_flattening) {
            (Some(a), Some(i)) if (6_300_000.0..6_450_000.0).contains(&a) => {
                // An older ellipsoid of the Earth goes with an older datum.
                ensure!((a - WGS84.a).abs() < 0.01 && (i - 298.257).abs() < 0.001, "its datum (semi-major axis {a}, flattening 1/{i}) is not near WGS84");
                Ellipsoid { a, f: 1.0 / i }
            }
            (Some(a), i) if !(6_300_000.0..6_450_000.0).contains(&a) => Ellipsoid { a, f: i.filter(|&i| i > 0.0).map_or(0.0, |i| 1.0 / i) },
            _ => match k.geographic {
                Some(4326) => WGS84,
                Some(4167 | 4171 | 4258 | 4269 | 4283 | 4612 | 4674 | 4737 | 6318 | 6668 | 7844) => GRS80,
                g => bail!("its datum ({}) is not known to be near WGS84", g.map_or("not given".into(), |g| format!("EPSG:{g}"))),
            },
        };
        if let Some(utm @ (16001..=16060 | 16101..=16160)) = k.projection {
            return Ok(Self::utm(on, utm % 100, utm > 16100));
        }
        let (scale, x, y) = (k.scale.unwrap_or(1.0), k.easting, k.northing);
        ensure!(scale > 0.0, "a scale of {scale}");
        match k.method {
            Some(1) => Ok(Self::transverse_mercator(on, k.origin_lon, k.origin_lat, scale, x, y)),
            Some(15) => {
                ensure!(k.origin_lat != 0.0, "a polar projection without its latitude");
                Ok(Self::polar_stereographic(on, k.pole_lon.unwrap_or(k.origin_lon), k.origin_lat, scale, x, y))
            }
            Some(m) => bail!("coordinate transform code {m}"),
            None => bail!("no coordinate transform given"),
        }
    }
}

/// A projection's GeoKeys, in degrees and metres.
#[derive(Debug, Clone, Default)]
pub struct Keys {
    pub geographic: Option<u16>,
    pub projection: Option<u16>,
    pub method: Option<u16>,
    pub angular_unit: Option<u16>,
    pub semi_major: Option<f64>,
    pub inverse_flattening: Option<f64>,
    pub origin_lon: f64,
    pub origin_lat: f64,
    pub pole_lon: Option<f64>,
    pub scale: Option<f64>,
    pub easting: f64,
    pub northing: f64,
}

/// The tangent of half the angle from the pole to a latitude of tangent `taup`.
fn half_colatitude(taup: f64) -> f64 {
    let h = taup.hypot(1.0);
    if taup > 0.0 { 1.0 / (h + taup) } else { h - taup }
}

/// The sums of Krüger's series.
fn waves(c: &[f64; 6], xi: f64, eta: f64) -> (f64, f64) {
    let (mut x, mut e) = (0.0, 0.0);
    for (j, c) in c.iter().enumerate() {
        let m = 2.0 * (j + 1) as f64;
        let (s, cos) = (m * xi).sin_cos();
        x += c * s * (m * eta).cosh();
        e += c * cos * (m * eta).sinh();
    }
    (x, e)
}
