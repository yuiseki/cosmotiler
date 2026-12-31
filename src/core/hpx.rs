//! Longitude/latitude to EqualTiles face coordinates and back (SPEC.md sections 1-3).
//!
//! Latitude is used as the spherical latitude: z = sin(lat). Face coordinates are the HEALPix
//! (dx, dy) inside the base cell of depth 0, from cdshealpix: x towards the east corner,
//! y towards the west corner, both in [0, 1).

/// A point in face coordinates.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FaceXY {
    pub face: u8,
    pub x: f64,
    pub y: f64,
}

/// Face and face coordinates of a point given in degrees.
pub fn to_face(lon: f64, lat: f64) -> FaceXY {
    let lat = lat.clamp(-90.0, 90.0);
    let (face, x, y) = cdshealpix::nested::hash_with_dxdy(0, lon.to_radians(), lat.to_radians());
    // cdshealpix can return -inf on the face's edge near a pole (seen at lon 0, lat -89.999).
    FaceXY { face: face as u8, x: unit(x), y: unit(y) }
}

fn unit(v: f64) -> f64 {
    if v.is_finite() {
        v.clamp(0.0, 1.0)
    } else if v > 0.0 {
        1.0
    } else {
        0.0
    }
}

/// Longitude in [-180, 180) and latitude, in degrees, of a point of a face.
/// x and y may lie a little outside [0, 1].
pub fn to_lon_lat(face: u8, x: f64, y: f64) -> (f64, f64) {
    let within = |v: f64| (0.0..1.0).contains(&v);
    let (lon, lat) = if within(x) && within(y) { cdshealpix::nested::sph_coo(0, face as u64, x, y) } else { on_edge(face, x, y) };
    let mut lon = lon.to_degrees();
    if lon >= 180.0 {
        lon -= 360.0;
    }
    (lon, lat.to_degrees())
}

/// The longitude, from 0 to 2π, and the latitude, in radians, of a point on a face's edge or a
/// little beyond, which cdshealpix does not take (LeanGeodesy, `faceLon_eq` and `faceZ_eq`).
fn on_edge(face: u8, x: f64, y: f64) -> (f64, f64) {
    use std::f64::consts::{FRAC_PI_4, TAU};
    /// Twice the longitude of the middle of each face, in quarters of π.
    const COL: [f64; 12] = [1.0, 3.0, 5.0, 7.0, 0.0, 2.0, 4.0, 6.0, 1.0, 3.0, 5.0, 7.0];
    // The distance from the north pole, in edges of a face; from 0 to 1 and from 3 to 4 in the caps.
    let ring = (2.0 + f64::from(face / 4) - x - y).clamp(0.0, 4.0);
    // How wide a face's part of the parallel is.
    let width = ring.min(4.0 - ring).min(1.0);
    let z = if width < 1.0 { (1.0 - width * width / 3.0).copysign(2.0 - ring) } else { (2.0 - ring) * 2.0 / 3.0 };
    // At a pole all longitudes are one: that of the face's middle.
    let along = if width > 0.0 { (x - y) / width } else { 0.0 };
    // In a cap a point beyond the edge is held to it.
    let along = if width < 1.0 { along.clamp(-1.0, 1.0) } else { along };
    ((FRAC_PI_4 * (COL[usize::from(face)] + along)).rem_euclid(TAU), z.asin())
}
