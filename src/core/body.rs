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

    /// The square of the first eccentricity, $e^2 = 1 - b^2/a^2$ (0 for a sphere).
    fn eccentricity_sq(&self) -> f64 {
        let r = self.semi_minor_axis() / self.semi_major_axis();
        1.0 - r * r
    }

    /// The authalic radius $R_q = a\sqrt{q_p/2}$: the radius of the sphere of the same area.
    fn authalic_radius(&self) -> f64 {
        let e2 = self.eccentricity_sq();
        if e2 <= 0.0 {
            return self.semi_major_axis();
        }
        self.semi_major_axis() * (authalic_q(1.0, e2) / 2.0).sqrt()
    }

    /// Geodetic (planetodetic) latitude to authalic latitude, in degrees: the latitude on the sphere
    /// of the same area at which as much of the surface lies between it and the equator (Snyder,
    /// Map Projections: A Working Manual, 3-11 and 3-12). EqualTiles cut tiles by it.
    fn geodetic_to_authalic_lat(&self, lat_deg: f64) -> f64 {
        let e2 = self.eccentricity_sq();
        if e2 <= 0.0 {
            return lat_deg;
        }
        let q = authalic_q(lat_deg.to_radians().sin(), e2);
        (q / authalic_q(1.0, e2)).clamp(-1.0, 1.0).asin().to_degrees()
    }

    /// Authalic latitude back to geodetic latitude, in degrees: Snyder's series (3-18), then Newton
    /// steps on 3-16 to the precision of a double.
    fn authalic_to_geodetic_lat(&self, beta_deg: f64) -> f64 {
        let e2 = self.eccentricity_sq();
        if e2 <= 0.0 {
            return beta_deg;
        }
        if beta_deg.abs() >= 90.0 {
            return beta_deg.clamp(-90.0, 90.0);
        }
        let beta = beta_deg.to_radians();
        let (e4, e6) = (e2 * e2, e2 * e2 * e2);
        let mut phi = beta
            + (e2 / 3.0 + 31.0 * e4 / 180.0 + 517.0 * e6 / 5040.0) * (2.0 * beta).sin()
            + (23.0 * e4 / 360.0 + 251.0 * e6 / 3780.0) * (4.0 * beta).sin()
            + (761.0 * e6 / 45360.0) * (6.0 * beta).sin();
        let e = e2.sqrt();
        let q = authalic_q(1.0, e2) * beta.sin();
        for _ in 0..8 {
            let (s, c) = phi.sin_cos();
            if c.abs() < 1e-12 {
                break;
            }
            let w = 1.0 - e2 * s * s;
            let step = w * w / (2.0 * c) * (q / (1.0 - e2) - s / w - (e * s).atanh() / e);
            phi += step;
            if step.abs() < 1e-16 {
                break;
            }
        }
        phi.to_degrees()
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

/// The GRS 80 ellipsoid (IUGG 1979; $a = 6\,378\,137\text{ m}$, $1/f = 298.257222101$): that of
/// JGD2011 (the Japanese Survey Act's order, article 3), ETRS89, NAD83 and GDA2020. Its polar
/// radius is about 0.1 mm longer than WGS84's.
#[derive(Debug, Clone, Copy, Default)]
pub struct Grs80;

impl ReferenceBody for Grs80 {
    fn name(&self) -> &str {
        "grs80"
    }
    fn semi_major_axis(&self) -> f64 {
        6_378_137.0
    }
    fn semi_minor_axis(&self) -> f64 {
        6_378_137.0 * (1.0 - 1.0 / 298.257_222_101)
    }
}

/// Snyder's $q$ (3-12) for $\sin\varphi$ and $e^2$: $(1-e^2)\,[\sin\varphi/(1-e^2\sin^2\varphi) +
/// \operatorname{artanh}(e\sin\varphi)/e]$.
fn authalic_q(sin_phi: f64, e2: f64) -> f64 {
    let e = e2.sqrt();
    (1.0 - e2) * (sin_phi / (1.0 - e2 * sin_phi * sin_phi) + (e * sin_phi).atanh() / e)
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

/// Mercury's sphere of mean radius (IAU 2015, $R = 2\,439\,400\text{ m}$), as the EqualTiles SPEC has it.
#[derive(Debug, Clone, Copy, Default)]
pub struct Mercury;

impl ReferenceBody for Mercury {
    fn name(&self) -> &str {
        "mercury"
    }
    fn semi_major_axis(&self) -> f64 {
        2_439_400.0
    }
    fn semi_minor_axis(&self) -> f64 {
        2_439_400.0
    }
}

/// Venus IAU 2015 reference sphere ($R = 6\,051\,800\text{ m}$).
#[derive(Debug, Clone, Copy, Default)]
pub struct Venus;

impl ReferenceBody for Venus {
    fn name(&self) -> &str {
        "venus"
    }
    fn semi_major_axis(&self) -> f64 {
        6_051_800.0
    }
    fn semi_minor_axis(&self) -> f64 {
        6_051_800.0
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

static BUILTIN_BODIES: [&'static dyn ReferenceBody; 6] = [&Wgs84, &Grs80, &Moon, &Mercury, &Venus, &Mars];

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
        "grs80" | "grs 80" | "grs1980" => Some(&Grs80),
        "moon" | "luna" => Some(&Moon),
        "mercury" => Some(&Mercury),
        "venus" => Some(&Venus),
        "mars" => Some(&Mars),
        _ => None,
    }
}

/// The built-in body with this equatorial radius in metres, within 0.3%: maps of a body are made on
/// slightly different radii. The Earth is `"wgs84"`.
pub fn by_semi_major_axis(a: f64) -> Option<&'static dyn ReferenceBody> {
    all().iter().copied().find(|b| (a / b.semi_major_axis() - 1.0).abs() < 0.003)
}
