//! WGS84 in `f64`: geodetic and ECEF positions, the east-north-up frame and an anchor's
//! frame in Bevy's axes, the ellipsoid's normal, and where a ray meets the ellipsoid or a
//! sphere about the Earth's centre.
use bevy::math::{DMat3, DQuat, DVec3};

/// The semi-major axis `a`, metres.
pub const A: f64 = 6_378_137.0;
/// The flattening `f`.
pub const F: f64 = 1.0 / 298.257_223_563;
/// The semi-minor axis `b`, metres.
pub const B: f64 = A * (1.0 - F);
/// The first eccentricity squared, `f(2 − f)`.
pub const E2: f64 = F * (2.0 - F);

/// Geodetic degrees and ellipsoidal metres to ECEF.
pub fn ecef(lat: f64, lon: f64, height: f64) -> DVec3 {
    let (sin_lat, cos_lat) = lat.to_radians().sin_cos();
    let (sin_lon, cos_lon) = lon.to_radians().sin_cos();
    let n = A / (1.0 - E2 * sin_lat * sin_lat).sqrt();
    DVec3::new(
        (n + height) * cos_lat * cos_lon,
        (n + height) * cos_lat * sin_lon,
        (n * (1.0 - E2) + height) * sin_lat,
    )
}

/// ECEF to geodetic degrees and ellipsoidal metres: Bowring's formula, then a few
/// fixed-point steps on the latitude, which converge to well under a millimetre from the
/// surface to beyond geostationary height.
pub fn geodetic(p: DVec3) -> (f64, f64, f64) {
    let ep2 = (A * A - B * B) / (B * B);
    let horizontal = (p.x * p.x + p.y * p.y).sqrt();
    let lon = p.y.atan2(p.x);
    let theta = (p.z * A).atan2(horizontal * B);
    let (sin_t, cos_t) = theta.sin_cos();
    let mut lat = (p.z + ep2 * B * sin_t.powi(3)).atan2(horizontal - E2 * A * cos_t.powi(3));
    let height_at = |lat: f64| {
        let (sin_lat, cos_lat) = lat.sin_cos();
        let n = A / (1.0 - E2 * sin_lat * sin_lat).sqrt();
        // Project on the ellipsoid normal instead of dividing by cos(latitude).
        // Near a pole the quotient loses precision even for positions metres away.
        let height = horizontal * cos_lat + p.z * sin_lat - n * (1.0 - E2 * sin_lat * sin_lat);
        (n, height)
    };
    for _ in 0..4 {
        let (n, height) = height_at(lat);
        lat = p.z.atan2(horizontal * (1.0 - E2 * n / (n + height)));
    }
    let (_, height) = height_at(lat);
    (lat.to_degrees(), lon.to_degrees(), height)
}

/// The east, north and up unit vectors at geodetic degrees.
pub fn enu(lat: f64, lon: f64) -> (DVec3, DVec3, DVec3) {
    let (sin_lat, cos_lat) = lat.to_radians().sin_cos();
    let (sin_lon, cos_lon) = lon.to_radians().sin_cos();
    (
        DVec3::new(-sin_lon, cos_lon, 0.0),
        DVec3::new(-sin_lat * cos_lon, -sin_lat * sin_lon, cos_lat),
        DVec3::new(cos_lat * cos_lon, cos_lat * sin_lon, sin_lat),
    )
}

/// The rotation from an anchor's axes at geodetic degrees to ECEF: Bevy's axes laid on the
/// east-north-up frame, x east, y up and −z north, as the tiles' world frame is at its origin.
pub fn anchor_to_ecef(lat: f64, lon: f64) -> DQuat {
    let (east, north, up) = enu(lat, lon);
    DQuat::from_mat3(&DMat3::from_cols(east, up, -north))
}

/// Local up at `p`: the ellipsoid's outward normal along which `p` stands, at any height.
pub fn up(p: DVec3) -> DVec3 {
    let (lat, lon, _) = geodetic(p);
    enu(lat, lon).2
}

/// The nearest distance along a unit ray at which it meets the ellipsoid, if it does.
pub fn ray_ellipsoid(origin: DVec3, dir: DVec3) -> Option<f64> {
    let scale = DVec3::new(1.0 / A, 1.0 / A, 1.0 / B);
    nearest_unit_sphere(origin * scale, dir * scale)
}

/// The nearest distance along a unit ray at which it meets the sphere of `radius` about
/// the Earth's centre, if it does.
pub fn ray_sphere(origin: DVec3, dir: DVec3, radius: f64) -> Option<f64> {
    nearest_unit_sphere(origin / radius, dir / radius)
}

/// The smallest nonnegative `t` with `|o + t·d| = 1`; with `d` scaled, `t` keeps the
/// unscaled ray's length.
fn nearest_unit_sphere(o: DVec3, d: DVec3) -> Option<f64> {
    let a = d.length_squared();
    let b = 2.0 * o.dot(d);
    let c = o.length_squared() - 1.0;
    let discriminant = b * b - 4.0 * a * c;
    if discriminant < 0.0 || a == 0.0 {
        return None;
    }
    let root = discriminant.sqrt();
    let near = (-b - root) / (2.0 * a);
    let far = (-b + root) / (2.0 * a);
    if near >= 0.0 {
        Some(near)
    } else if far >= 0.0 {
        Some(far)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn geodetic_and_ecef_round_trip_from_the_ground_to_orbit() {
        for (lat, lon, height) in [
            (59.3293, 18.0686, 25.0),
            (-33.8568, 151.2153, 3.0),
            (89.9999, -45.0, 1_000.0),
            (89.99999999, -179.99999999, 1.0),
            (-89.99999999, 45.0, 40_000_000.0),
            (0.0, 0.0, 20_000_000.0),
            (4.711, -74.0721, 2_600.0),
        ] {
            let (back_lat, back_lon, back_height) = geodetic(ecef(lat, lon, height));
            assert!((back_lat - lat).abs() < 1e-9, "{lat} {back_lat}");
            assert!((back_lon - lon).abs() < 1e-9, "{lon} {back_lon}");
            assert!(
                (back_height - height).abs() < 1e-3,
                "{height} {back_height}"
            );
        }
    }

    #[test]
    fn enu_is_right_handed_and_up_is_the_normal() {
        let (east, north, up_vector) = enu(59.3, 18.0);
        assert!((east.cross(north) - up_vector).length() < 1e-12);
        assert!((up(ecef(59.3, 18.0, 100.0)) - up_vector).length() < 1e-12);
    }

    #[test]
    fn an_anchor_s_axes_are_east_up_and_south_and_its_plane_leaves_the_ground_by_d2_over_2r() {
        let (lat, lon) = (59.3275, 18.0543);
        let rotation = anchor_to_ecef(lat, lon);
        let (east, north, up_vector) = enu(lat, lon);
        assert!((rotation * DVec3::X - east).length() < 1e-12);
        assert!((rotation * DVec3::Y - up_vector).length() < 1e-12);
        assert!((rotation * DVec3::NEG_Z - north).length() < 1e-12);
        // A point along the anchor's plane, east of it, stands above the ground by d²/2R,
        // as the design says: 8 cm at 1 km, 7.8 m at 10 km.
        let anchor = ecef(lat, lon, 0.0);
        for (d, above) in [(1_000.0, 0.08), (10_000.0, 7.8)] {
            let (_, _, height) = geodetic(anchor + rotation * DVec3::new(d, 0.0, 0.0));
            assert!((height - above).abs() < 0.05 * above, "{d} m: {height}");
        }
    }

    #[test]
    fn a_ray_down_meets_the_ellipsoid_at_its_height() {
        let above = ecef(59.3, 18.0, 500.0);
        let t = ray_ellipsoid(above, -up(above)).expect("a hit");
        assert!((t - 500.0).abs() < 1e-3, "{t}");
        assert!(ray_ellipsoid(above, up(above)).is_none());
        let t = ray_sphere(DVec3::new(2.0 * A, 0.0, 0.0), DVec3::NEG_X, A).unwrap();
        assert!((t - A).abs() < 1e-6);
    }
}
