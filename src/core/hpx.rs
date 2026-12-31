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
    let (lon, lat) = cdshealpix::nested::sph_coo(0, face as u64, x, y);
    let mut lon = lon.to_degrees();
    if lon >= 180.0 {
        lon -= 360.0;
    }
    (lon, lat.to_degrees())
}
