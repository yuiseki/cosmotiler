//! Reference body / ellipsoid abstraction for planetary coordinate and metric calculations.
//!
//! Cosmotiler does not treat Earth (WGS84) as a hardcoded primitive: any celestial body or custom
//! ellipsoid implements [`ReferenceBody`], on the same footing as [`TileProjection`] and
//! [`Schema`](crate::vector::schema::Schema).

use crate::vector::geom::{Pt, spherical_area_m2_with_radius};

/// Reference ellipsoid or sphere of a celestial body (Earth, Moon, Mars, or any custom body).
pub trait ReferenceBody: Send + Sync {
    /// Short lowercase identifier (e.g. `"wgs84"`, `"moon"`, `"mars"`).
    fn name(&self) -> &str;
    /// Equatorial radius (semi-major axis $a$) in metres.
    fn semi_major_axis(&self) -> f64;
    /// Polar radius (semi-minor axis $b$) in metres.
    fn semi_minor_axis(&self) -> f64;

    /// Flattening $f = (a - b) / a$ (0 for a sphere).
    fn flattening(&self) -> f64 {
        let a = self.semi_major_axis();
        (a - self.semi_minor_axis()) / a
    }

    /// Mean radius $(2a + b) / 3$ in metres (IUGG definition).
    fn mean_radius(&self) -> f64 {
        (2.0 * self.semi_major_axis() + self.semi_minor_axis()) / 3.0
    }

    /// Convert planetodetic (geodetic) latitude to planetocentric latitude, in degrees.
    fn planetodetic_to_planetocentric_lat(&self, lat_deg: f64) -> f64 {
        let b_over_a = self.semi_minor_axis() / self.semi_major_axis();
        (b_over_a * b_over_a * lat_deg.to_radians().tan()).atan().to_degrees()
    }

    /// Convert planetocentric latitude to planetodetic (geodetic) latitude, in degrees.
    fn planetocentric_to_planetodetic_lat(&self, lat_deg: f64) -> f64 {
        let a_over_b = self.semi_major_axis() / self.semi_minor_axis();
        (a_over_b * a_over_b * lat_deg.to_radians().tan()).atan().to_degrees()
    }

    /// Inverse Equidistant Cylindrical (Equirectangular) projection from metres `(x, y)` to
    /// `(lon, lat)` in degrees, using `semi_major_axis()` as the projection sphere radius (as in
    /// GeoTIFF `CT_Equirectangular` / PROJ `+proj=eqc`).
    fn equirectangular_to_lon_lat(
        &self,
        x: f64,
        y: f64,
        std_parallel_1_deg: f64,
        center_lon_deg: f64,
        false_easting: f64,
        false_northing: f64,
    ) -> (f64, f64) {
        let r = self.semi_major_axis();
        let cos_phi1 = std_parallel_1_deg.to_radians().cos();
        let rad_to_deg = 180.0 / std::f64::consts::PI;
        let lon = center_lon_deg + (x - false_easting) * rad_to_deg / (r * cos_phi1);
        let lat = (y - false_northing) * rad_to_deg / r;
        (lon, lat)
    }

    /// Forward Equidistant Cylindrical (Equirectangular) projection from `(lon, lat)` in degrees
    /// to metres `(x, y)`.
    fn lon_lat_to_equirectangular(
        &self,
        lon_deg: f64,
        lat_deg: f64,
        std_parallel_1_deg: f64,
        center_lon_deg: f64,
        false_easting: f64,
        false_northing: f64,
    ) -> (f64, f64) {
        let r = self.semi_major_axis();
        let cos_phi1 = std_parallel_1_deg.to_radians().cos();
        let deg_to_rad = std::f64::consts::PI / 180.0;
        let x = false_easting + (lon_deg - center_lon_deg) * deg_to_rad * r * cos_phi1;
        let y = false_northing + lat_deg * deg_to_rad * r;
        (x, y)
    }

    /// Surface area of a polygon in m^2 on this body (spherical approximation with `mean_radius()`).
    fn polygon_area_m2(&self, outer: &[Pt], holes: &[Vec<Pt>]) -> f64 {
        spherical_area_m2_with_radius(outer, holes, self.mean_radius())
    }
}

/// Earth WGS84 reference ellipsoid ($a = 6\,378\,137\text{ m}$, $1/f = 298.257223563$).
#[derive(Debug, Clone, Copy, Default)]
pub struct Wgs84;

impl ReferenceBody for Wgs84 {
    fn name(&self) -> &str {
        "wgs84"
    }
    fn semi_major_axis(&self) -> f64 {
        6_378_137.0
    }
    fn semi_minor_axis(&self) -> f64 {
        6_356_752.314_245_179
    }
}

/// Earth's Moon IAU 2015 / LRO reference sphere ($R = 1\,737\,400\text{ m}$).
#[derive(Debug, Clone, Copy, Default)]
pub struct Moon;

impl ReferenceBody for Moon {
    fn name(&self) -> &str {
        "moon"
    }
    fn semi_major_axis(&self) -> f64 {
        1_737_400.0
    }
    fn semi_minor_axis(&self) -> f64 {
        1_737_400.0
    }
}

/// Mars IAU 2015 reference ellipsoid ($a = 3\,396\,190\text{ m}$, $b = 3\,376\,200\text{ m}$).
#[derive(Debug, Clone, Copy, Default)]
pub struct Mars;

impl ReferenceBody for Mars {
    fn name(&self) -> &str {
        "mars"
    }
    fn semi_major_axis(&self) -> f64 {
        3_396_190.0
    }
    fn semi_minor_axis(&self) -> f64 {
        3_376_200.0
    }
}

/// Arbitrary user- or GeoTIFF-defined reference body.
#[derive(Debug, Clone)]
pub struct CustomBody {
    pub name: String,
    pub semi_major: f64,
    pub semi_minor: f64,
}

impl CustomBody {
    pub fn sphere(name: impl Into<String>, radius: f64) -> Self {
        Self { name: name.into(), semi_major: radius, semi_minor: radius }
    }

    pub fn from_inv_flattening(name: impl Into<String>, semi_major: f64, inv_flattening: f64) -> Self {
        let semi_minor = if inv_flattening > 0.0 && inv_flattening.is_finite() {
            semi_major * (1.0 - 1.0 / inv_flattening)
        } else {
            semi_major
        };
        Self { name: name.into(), semi_major, semi_minor }
    }
}

impl ReferenceBody for CustomBody {
    fn name(&self) -> &str {
        &self.name
    }
    fn semi_major_axis(&self) -> f64 {
        self.semi_major
    }
    fn semi_minor_axis(&self) -> f64 {
        self.semi_minor
    }
}

static BUILTIN_BODIES: [&'static dyn ReferenceBody; 3] = [&Wgs84, &Moon, &Mars];

/// All built-in reference bodies.
pub fn all() -> &'static [&'static dyn ReferenceBody] {
    &BUILTIN_BODIES
}

/// Default reference body when none is embedded in the input or given on the command line.
pub fn default_body() -> &'static dyn ReferenceBody {
    &Wgs84
}

/// Look up a built-in reference body by name (case-insensitive; `"earth"` aliases `"wgs84"`).
pub fn by_name(name: &str) -> Option<&'static dyn ReferenceBody> {
    match name.to_ascii_lowercase().as_str() {
        "wgs84" | "earth" => Some(&Wgs84),
        "moon" | "luna" => Some(&Moon),
        "mars" => Some(&Mars),
        _ => None,
    }
}
