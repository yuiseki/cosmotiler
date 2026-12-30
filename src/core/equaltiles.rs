//! The words of the EqualTiles SPEC (<https://github.com/kenjiyoshidahome2026-bit/equaltiles>), by
//! revision. The SPEC is a draft that changes from week to week: everything it names that a bundle
//! says of itself is a field of [`Spec`], and nothing else in the code spells it out.
//!
//! When the SPEC changes, add a row to [`REVISIONS`] (`..` the one before it, with what changed).
//! The last row is the default; older ones stay for readers that have not moved on.

use crate::core::bundle::TileKind;

/// What one revision of the SPEC calls things.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Spec {
    /// Its date, which is also its name on the command line.
    pub revision: &'static str,
    /// `kind` of images and of elevation. Vector tiles are known by having none.
    pub imagery_kind: &'static str,
    pub dem_kind: &'static str,
    /// The key of the width of a raster tile in pixels.
    pub width_key: &'static str,
    /// The ellipsoids tiles may be cut on by authalic latitude: the name of the
    /// [`ReferenceBody`](crate::core::body::ReferenceBody), and the SPEC's.
    pub ellipsoids: &'static [(&'static str, &'static str)],
    /// Whether tiles cut by geodetic latitude are EqualTiles too.
    pub allows_geodetic: bool,
}

/// As Cosmotiler wrote bundles until 2026-12-30: it followed e20f792, which named neither the kinds
/// nor other bodies than the Earth. The kinds and `tileSize` are Cosmotiler's own.
const R2026_12_20: Spec = Spec {
    revision: "2026-12-20",
    imagery_kind: "imagery",
    dem_kind: "dem",
    width_key: "tileSize",
    ellipsoids: &[("wgs84", "WGS84"), ("grs80", "GRS80")],
    allows_geodetic: true,
};

/// 229c529: kinds, the Moon and the planets; geodetic latitude is no longer EqualTiles.
const R2026_12_28: Spec = Spec {
    revision: "2026-12-28",
    imagery_kind: "raster",
    dem_kind: "raster-dem",
    width_key: "width",
    ellipsoids: &[
        ("wgs84", "WGS84"),
        ("grs80", "GRS80"),
        ("moon", "MOON"),
        ("mercury", "MERCURY"),
        ("venus", "VENUS"),
        ("mars", "MARS"),
    ],
    allows_geodetic: false,
};

/// The revisions that can be written, from old to new.
pub static REVISIONS: [Spec; 2] = [R2026_12_20, R2026_12_28];

/// The newest revision, which is written unless another is asked for.
pub fn latest() -> &'static Spec {
    &REVISIONS[REVISIONS.len() - 1]
}

/// A revision by its date, or `latest`.
pub fn by_name(name: &str) -> Option<&'static Spec> {
    if name == "latest" { Some(latest()) } else { REVISIONS.iter().find(|s| s.revision == name) }
}

impl Spec {
    /// The `kind` of a bundle of such tiles; none for vector tiles.
    pub fn kind(&self, tiles: &TileKind) -> Option<&'static str> {
        match tiles {
            TileKind::VectorMlt { .. } => None,
            TileKind::Imagery { .. } => Some(self.imagery_kind),
            TileKind::Dem { .. } | TileKind::Hpxd { .. } => Some(self.dem_kind),
        }
    }
    /// The SPEC's name of a reference body's ellipsoid, if it has one.
    pub fn ellipsoid(&self, body: &str) -> Option<&'static str> {
        self.ellipsoids.iter().find(|(b, _)| *b == body).map(|(_, name)| *name)
    }
}
