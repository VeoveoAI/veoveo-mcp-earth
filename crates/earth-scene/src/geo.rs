//! Measures along the Earth for scripts: on a sphere of the Earth's mean radius, which is
//! within half a percent of the ellipsoid, in degrees and metres. Bearings are clockwise
//! from north.

/// The Earth's mean radius, metres (IUGG).
pub const MEAN_RADIUS_M: f64 = 6_371_008.8;

/// The point `metres` from `lat`, `lon` along the great circle that leaves it at `bearing`.
pub fn destination(lat: f64, lon: f64, bearing: f64, metres: f64) -> (f64, f64) {
    let (phi, lambda) = (lat.to_radians(), lon.to_radians());
    let theta = bearing.to_radians();
    let delta = metres / MEAN_RADIUS_M;
    let sin_phi = phi.sin() * delta.cos() + phi.cos() * delta.sin() * theta.cos();
    let phi2 = sin_phi.clamp(-1.0, 1.0).asin();
    let lambda2 =
        lambda + (theta.sin() * delta.sin() * phi.cos()).atan2(delta.cos() - phi.sin() * sin_phi);
    (phi2.to_degrees(), wrap_lon(lambda2.to_degrees()))
}

/// The bearing that leaves the first point toward the second along their great circle,
/// 0 to 360.
pub fn bearing(lat: f64, lon: f64, to_lat: f64, to_lon: f64) -> f64 {
    let (phi1, phi2) = (lat.to_radians(), to_lat.to_radians());
    let d_lambda = (to_lon - lon).to_radians();
    let y = d_lambda.sin() * phi2.cos();
    let x = phi1.cos() * phi2.sin() - phi1.sin() * phi2.cos() * d_lambda.cos();
    y.atan2(x).to_degrees().rem_euclid(360.0)
}

/// The great-circle distance between two points, metres.
pub fn distance(lat: f64, lon: f64, to_lat: f64, to_lon: f64) -> f64 {
    let (phi1, phi2) = (lat.to_radians(), to_lat.to_radians());
    let d_phi = phi2 - phi1;
    let d_lambda = (to_lon - lon).to_radians();
    let h = (d_phi / 2.0).sin().powi(2) + phi1.cos() * phi2.cos() * (d_lambda / 2.0).sin().powi(2);
    2.0 * MEAN_RADIUS_M * h.sqrt().min(1.0).asin()
}

/// A longitude in −180 to 180.
fn wrap_lon(lon: f64) -> f64 {
    (lon + 180.0).rem_euclid(360.0) - 180.0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_degree_of_latitude_is_a_ninetieth_of_a_quarter_meridian() {
        let (lat, lon) = destination(0.0, 0.0, 0.0, MEAN_RADIUS_M.to_radians());
        assert!((lat - 1.0).abs() < 1e-9 && lon.abs() < 1e-9, "{lat} {lon}");
        assert!((distance(0.0, 0.0, 1.0, 0.0) - 111_195.08).abs() < 0.1);
    }

    #[test]
    fn a_destination_lies_at_its_bearing_and_distance() {
        let (lat, lon) = destination(59.3278, 18.0552, 135.0, 1_500.0);
        assert!((distance(59.3278, 18.0552, lat, lon) - 1_500.0).abs() < 1e-6);
        assert!((bearing(59.3278, 18.0552, lat, lon) - 135.0).abs() < 1e-6);
        assert_eq!(bearing(0.0, 0.0, 0.0, 1.0), 90.0);
        let (_, east) = destination(0.0, 179.99, 90.0, 10_000.0);
        assert!(east < -179.9, "the antimeridian wraps: {east}");
    }
}
