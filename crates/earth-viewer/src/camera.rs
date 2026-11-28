//! The camera in ECEF, in `f64`, and CesiumJS's moves for a 3D globe: spin the globe
//! under the pointer, zoom toward a point, tilt and turn around a point, look around
//! from where the camera is. The camera looks along its −Z with +Y up, as Bevy's does.
use bevy::math::{DMat3, DQuat, DVec3};

use crate::geo;

/// How close a zoom gets to the point it zooms toward, metres.
pub const NEAREST_M: f64 = 2.0;
/// The highest the camera goes, metres above the ellipsoid.
pub const HIGHEST_M: f64 = 40_000_000.0;
/// The lowest a tilt takes the camera above the horizon of the point it turns around,
/// and how close to straight down it goes, radians.
const TILT_LOWEST: f64 = 0.02;
const TILT_HIGHEST: f64 = std::f64::consts::FRAC_PI_2 - 0.005;
/// How close to straight up or down a look gets, radians.
const LOOK_LIMIT: f64 = 0.01;

/// Where the camera is and how it is turned.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Pose {
    /// ECEF metres.
    pub pos: DVec3,
    /// From the camera's axes to ECEF.
    pub rot: DQuat,
}

/// A view: geodetic degrees, ellipsoidal metres, heading and pitch in degrees.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct View {
    pub lat: f64,
    pub lon: f64,
    pub height: f64,
    pub heading: f64,
    pub pitch: f64,
}

impl View {
    /// The whole Earth, when the page names no view.
    pub const WHOLE_EARTH: Self = Self {
        lat: 20.0,
        lon: 0.0,
        height: 20_000_000.0,
        heading: 0.0,
        pitch: -90.0,
    };

    /// The globe's query, as the server's `View::query` writes it.
    pub fn query(&self) -> String {
        format!(
            "lat={:.6}&lon={:.6}&height={:.1}&heading={:.1}&pitch={:.1}",
            self.lat, self.lon, self.height, self.heading, self.pitch
        )
    }
}

impl Pose {
    /// The camera at a view: over `lat`, `lon` at `height`, facing `heading` clockwise
    /// from north and `pitch` below the horizon.
    pub fn from_view(view: View) -> Self {
        let (east, north, up) = geo::enu(view.lat, view.lon);
        let (sin_h, cos_h) = view.heading.to_radians().sin_cos();
        let (sin_p, cos_p) = view.pitch.to_radians().sin_cos();
        let level = north * cos_h + east * sin_h;
        let forward = level * cos_p + up * sin_p;
        let right = east * cos_h - north * sin_h;
        let camera_up = right.cross(forward);
        Self {
            pos: geo::ecef(view.lat, view.lon, view.height),
            rot: DQuat::from_mat3(&DMat3::from_cols(right, camera_up, -forward)).normalize(),
        }
    }

    pub fn forward(&self) -> DVec3 {
        self.rot * DVec3::NEG_Z
    }

    pub fn right(&self) -> DVec3 {
        self.rot * DVec3::X
    }

    /// The view the camera has: pitch kept within −90 to 0 and heading within 0 to 360.
    pub fn view(&self) -> View {
        let (lat, lon, height) = geo::geodetic(self.pos);
        let (east, north, up) = geo::enu(lat, lon);
        let right = self.right();
        let heading = (-right.dot(north))
            .atan2(right.dot(east))
            .to_degrees()
            .rem_euclid(360.0);
        // Rounding just below north wraps to 360, which the view writes as 0.
        let heading = if heading >= 360.0 - 1e-9 {
            0.0
        } else {
            heading
        };
        let pitch = self.forward().dot(up).clamp(-1.0, 1.0).asin().to_degrees();
        View {
            lat,
            lon,
            height,
            heading,
            pitch: pitch.clamp(-90.0, 0.0),
        }
    }

    /// Height above the ellipsoid, metres.
    pub fn height(&self) -> f64 {
        geo::geodetic(self.pos).2
    }

    /// Turn the camera with the globe about its centre so that `grabbed`, the point that
    /// was under the pointer, is where `under_pointer` is now: the globe follows the hand.
    pub fn spin(&mut self, grabbed: DVec3, under_pointer: DVec3) {
        let (Some(from), Some(to)) = (under_pointer.try_normalize(), grabbed.try_normalize())
        else {
            return;
        };
        let turn = DQuat::from_rotation_arc(from, to);
        self.pos = turn * self.pos;
        self.rot = (turn * self.rot).normalize();
    }

    /// Move toward `target` by `share` of the distance to it, stopping [`NEAREST_M`]
    /// short; a negative share moves away, up to [`HIGHEST_M`].
    pub fn zoom_toward(&mut self, target: DVec3, share: f64) {
        let offset = target - self.pos;
        let distance = offset.length();
        let Some(dir) = offset.try_normalize() else {
            return;
        };
        let step = (distance * share).min(distance - NEAREST_M);
        self.move_by(dir * step);
    }

    /// Move along `dir` by `distance`, as a zoom toward the sky does.
    pub fn zoom_along(&mut self, dir: DVec3, distance: f64) {
        self.move_by(dir * distance);
    }

    fn move_by(&mut self, step: DVec3) {
        let moved = self.pos + step;
        let height = geo::geodetic(moved).2;
        if (NEAREST_M..=HIGHEST_M).contains(&height) {
            self.pos = moved;
        }
    }

    /// Turn about the up of `pivot` by `yaw` and tilt about the camera's right through
    /// `pivot` by `pitch`, radians, keeping the camera above the pivot's horizon.
    pub fn tilt(&mut self, pivot: DVec3, yaw: f64, pitch: f64) {
        let up = geo::up(pivot);
        let turn = DQuat::from_axis_angle(up, yaw);
        let mut offset = turn * (self.pos - pivot);
        let mut rot = turn * self.rot;
        let tilt = DQuat::from_axis_angle(rot * DVec3::X, pitch);
        let tilted = tilt * offset;
        let elevation = tilted.normalize().dot(up).clamp(-1.0, 1.0).asin();
        if (TILT_LOWEST..=TILT_HIGHEST).contains(&elevation) {
            offset = tilted;
            rot = tilt * rot;
        }
        self.pos = pivot + offset;
        self.rot = rot.normalize();
    }

    /// Look around from where the camera is: turn about local up by `yaw` and about the
    /// camera's right by `pitch`, radians, short of straight up or down.
    pub fn look(&mut self, yaw: f64, pitch: f64) {
        let up = geo::up(self.pos);
        let mut rot = DQuat::from_axis_angle(up, yaw) * self.rot;
        let tilted = DQuat::from_axis_angle(rot * DVec3::X, pitch) * rot;
        let angle = (tilted * DVec3::NEG_Z).dot(up).clamp(-1.0, 1.0).acos();
        if (LOOK_LIMIT..=std::f64::consts::PI - LOOK_LIMIT).contains(&angle) {
            rot = tilted;
        }
        self.rot = rot.normalize();
    }

    /// Keep the horizon level: the camera's right stays horizontal where it stands. A
    /// camera looking straight up or down keeps its heading as it is.
    pub fn level(&mut self) {
        let up = geo::up(self.pos);
        let forward = self.forward();
        if forward.dot(up).abs() > 0.999 {
            return;
        }
        let right = forward.cross(up).normalize();
        let camera_up = right.cross(forward);
        self.rot = DQuat::from_mat3(&DMat3::from_cols(right, camera_up, -forward)).normalize();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(a: f64, b: f64, tolerance: f64) -> bool {
        (a - b).abs() <= tolerance
    }

    #[test]
    fn a_view_round_trips_through_the_pose() {
        for view in [
            View {
                lat: 59.3293,
                lon: 18.0686,
                height: 1_500.0,
                heading: 0.0,
                pitch: -45.0,
            },
            View {
                lat: 48.8584,
                lon: 2.2945,
                height: 600.0,
                heading: 300.0,
                pitch: -25.0,
            },
            View {
                lat: -33.86,
                lon: 151.21,
                height: 30_000.0,
                heading: 135.0,
                pitch: -90.0,
            },
            View::WHOLE_EARTH,
        ] {
            let back = Pose::from_view(view).view();
            assert!(close(back.lat, view.lat, 1e-9), "{view:?} {back:?}");
            assert!(close(back.lon, view.lon, 1e-9), "{view:?} {back:?}");
            assert!(close(back.height, view.height, 1e-3), "{view:?} {back:?}");
            assert!(close(back.heading, view.heading, 1e-6), "{view:?} {back:?}");
            assert!(close(back.pitch, view.pitch, 1e-6), "{view:?} {back:?}");
        }
    }

    #[test]
    fn the_query_matches_the_servers() {
        let view = View {
            lat: 48.8584,
            lon: 2.2945,
            height: 600.0,
            heading: 300.0,
            pitch: -25.0,
        };
        assert_eq!(
            view.query(),
            "lat=48.858400&lon=2.294500&height=600.0&heading=300.0&pitch=-25.0"
        );
    }

    #[test]
    fn a_spin_brings_the_grabbed_point_under_the_pointer() {
        let mut pose = Pose::from_view(View {
            lat: 10.0,
            lon: 10.0,
            height: 5_000_000.0,
            heading: 0.0,
            pitch: -90.0,
        });
        let grabbed = geo::ecef(10.0, 10.0, 0.0);
        // The controller meets the pointer's ray with the sphere through the grabbed point.
        let under_pointer = geo::ecef(12.0, 9.0, 0.0).normalize() * grabbed.length();
        let radius = pose.pos.length();
        // Seen from the camera, the direction to the pointer's point before the spin is
        // the direction to the grabbed point after it.
        let before = (under_pointer - pose.pos).normalize();
        let before_local = pose.rot.inverse() * before;
        pose.spin(grabbed, under_pointer);
        let after_local = pose.rot.inverse() * (grabbed - pose.pos).normalize();
        assert!((before_local - after_local).length() < 1e-9);
        assert!(
            close(pose.pos.length(), radius, 1e-6),
            "a spin about the centre keeps the distance to it"
        );
    }

    #[test]
    fn a_zoom_stops_short_of_its_target_and_below_the_ceiling() {
        let mut pose = Pose::from_view(View {
            lat: 0.0,
            lon: 0.0,
            height: 100.0,
            heading: 0.0,
            pitch: -90.0,
        });
        let target = geo::ecef(0.0, 0.0, 0.0);
        pose.zoom_toward(target, 0.5);
        assert!(close((target - pose.pos).length(), 50.0, 1e-6));
        pose.zoom_toward(target, 1.0);
        assert!(close((target - pose.pos).length(), NEAREST_M, 1e-6));
        let mut high = Pose::from_view(View {
            lat: 0.0,
            lon: 0.0,
            height: 39_000_000.0,
            heading: 0.0,
            pitch: -90.0,
        });
        let before = high.pos;
        high.zoom_toward(target, -0.5);
        assert_eq!(high.pos, before, "no zoom out past the ceiling");
    }

    #[test]
    fn a_tilt_keeps_the_distance_and_stays_above_the_horizon() {
        let pivot = geo::ecef(59.33, 18.07, 0.0);
        let mut pose = Pose::from_view(View {
            lat: 59.32,
            lon: 18.07,
            height: 1_000.0,
            heading: 0.0,
            pitch: -45.0,
        });
        let distance = (pose.pos - pivot).length();
        pose.tilt(pivot, 0.7, 0.2);
        assert!(close((pose.pos - pivot).length(), distance, 1e-6));
        for _ in 0..200 {
            pose.tilt(pivot, 0.0, 0.05);
        }
        let elevation = (pose.pos - pivot).normalize().dot(geo::up(pivot)).asin();
        assert!(elevation >= TILT_LOWEST - 1e-9, "{elevation}");
        for _ in 0..200 {
            pose.tilt(pivot, 0.0, -0.05);
        }
        let elevation = (pose.pos - pivot).normalize().dot(geo::up(pivot)).asin();
        assert!(elevation <= TILT_HIGHEST + 1e-9, "{elevation}");
    }

    #[test]
    fn a_look_turns_in_place_and_keeps_the_horizon_level() {
        let mut pose = Pose::from_view(View {
            lat: 59.33,
            lon: 18.07,
            height: 300.0,
            heading: 0.0,
            pitch: -30.0,
        });
        let at = pose.pos;
        pose.look(0.5, 0.1);
        pose.level();
        assert_eq!(pose.pos, at);
        let view = pose.view();
        assert!(
            close(view.heading, 360.0 - 0.5f64.to_degrees(), 1e-6),
            "{view:?}"
        );
        assert!(pose.right().dot(geo::up(pose.pos)).abs() < 1e-9);
    }
}
