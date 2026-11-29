//! Heading, pitch and roll, as a scene's poses and its cameras' scripts write them, and the
//! rotations they stand for. An entity's own axes are glTF's: +X its left, +Y its top, +Z
//! its front. Heading turns the front from north toward east about the local vertical,
//! pitch then raises it above the horizon, roll then turns the entity about its front,
//! right side down, all in degrees. A camera is the same with its front where it looks,
//! along its own −Z, as Bevy's cameras look.
use bevy::math::{DMat3, DQuat, DVec3};

use crate::{camera::Pose, geo};

/// From an entity's axes to the frame its turns are measured in, `x` east or left, `y`
/// north or top, `z` up or front: the turns themselves, before the axes are named.
fn turns(heading: f64, pitch: f64, roll: f64) -> DMat3 {
    DMat3::from_rotation_z(-heading.to_radians())
        * DMat3::from_cols(DVec3::NEG_X, DVec3::Z, DVec3::Y)
        * DMat3::from_rotation_x(-pitch.to_radians())
        * DMat3::from_rotation_z(roll.to_radians())
}

/// From an entity's axes to ECEF, for an entity at the Earth's level at `lat`, `lon`.
pub fn body_to_ecef(lat: f64, lon: f64, heading: f64, pitch: f64, roll: f64) -> DQuat {
    let (east, north, up) = geo::enu(lat, lon);
    let enu = DMat3::from_cols(east, north, up);
    DQuat::from_mat3(&(enu * turns(heading, pitch, roll))).normalize()
}

/// From a child's axes to its parent's: heading turns its front toward the parent's right
/// about the parent's top, then pitch and roll as at the Earth's level.
pub fn child_to_parent(heading: f64, pitch: f64, roll: f64) -> DQuat {
    let rotation = DMat3::from_rotation_y(-heading.to_radians())
        * DMat3::from_rotation_x(-pitch.to_radians())
        * DMat3::from_rotation_z(roll.to_radians());
    DQuat::from_mat3(&rotation).normalize()
}

/// A camera's axes from an entity's: it looks along −Z where the entity's front is +Z,
/// with the same top.
pub const CAMERA_FROM_BODY: DQuat = DQuat::from_xyzw(0.0, 1.0, 0.0, 0.0);

/// The camera at `lat`, `lon`, `alt`, looking `heading`, `pitch` above the horizon, with
/// `roll`.
pub fn camera(lat: f64, lon: f64, alt: f64, heading: f64, pitch: f64, roll: f64) -> Pose {
    Pose {
        pos: geo::ecef(lat, lon, alt),
        rot: (body_to_ecef(lat, lon, heading, pitch, roll) * CAMERA_FROM_BODY).normalize(),
    }
}

/// Heading, pitch and roll of the axes `rot` turns into ECEF at `pos`, for an entity
/// whose front is its +Z. Straight up or down the heading is the top's.
pub fn of_body(pos: DVec3, rot: DQuat) -> (f64, f64, f64) {
    let (lat, lon, _) = geo::geodetic(pos);
    let (east, north, up) = geo::enu(lat, lon);
    let front = rot * DVec3::Z;
    let top = rot * DVec3::Y;
    let left = rot * DVec3::X;
    let rise = front.dot(up).clamp(-1.0, 1.0);
    let heading = if rise.abs() < 0.9999 {
        front.dot(east).atan2(front.dot(north))
    } else {
        // Straight up or down, the top points where the front would.
        let toward = top * -rise.signum();
        toward.dot(east).atan2(toward.dot(north))
    };
    let roll = if rise.abs() < 0.9999 {
        left.dot(up).atan2(top.dot(up)).to_degrees()
    } else {
        0.0
    };
    (
        heading.to_degrees().rem_euclid(360.0),
        rise.asin().to_degrees(),
        roll,
    )
}

/// Heading, pitch and roll of a camera's pose, as a script writes a camera.
pub fn of_camera(pose: &Pose) -> (f64, f64, f64) {
    of_body(pose.pos, pose.rot * CAMERA_FROM_BODY.inverse())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(a: DVec3, b: DVec3) -> bool {
        (a - b).length() < 1e-9
    }

    #[test]
    fn heading_turns_the_front_from_north_to_east() {
        let (lat, lon) = (59.3, 18.0);
        let (east, north, up) = geo::enu(lat, lon);
        let at = |heading| body_to_ecef(lat, lon, heading, 0.0, 0.0);
        assert!(close(at(0.0) * DVec3::Z, north));
        assert!(close(at(90.0) * DVec3::Z, east));
        assert!(close(at(180.0) * DVec3::Z, -north));
        for heading in [0.0, 90.0, 233.0] {
            assert!(close(at(heading) * DVec3::Y, up), "the top stays up");
        }
        // Facing north, the left side is west.
        assert!(close(at(0.0) * DVec3::X, -east));
    }

    #[test]
    fn pitch_raises_the_front_and_roll_drops_the_right_side() {
        let (lat, lon) = (0.0, 0.0);
        let (_, _, up) = geo::enu(lat, lon);
        let climbing = body_to_ecef(lat, lon, 30.0, 20.0, 0.0);
        assert!(((climbing * DVec3::Z).dot(up) - 20f64.to_radians().sin()).abs() < 1e-12);
        let banked = body_to_ecef(lat, lon, 30.0, 0.0, 25.0);
        // The right side is −X: it goes down; the left goes up.
        assert!((banked * DVec3::NEG_X).dot(up) < -0.4);
        assert!(
            (banked * DVec3::Z).dot(up).abs() < 1e-12,
            "a bank keeps the front level"
        );
    }

    #[test]
    fn attitude_reads_back_from_its_rotation() {
        for (lat, lon, heading, pitch, roll) in [
            (59.3, 18.0, 92.5, 3.1, -25.0),
            (-33.9, 151.2, 271.0, -40.0, 10.0),
            (0.0, -120.0, 0.5, 85.0, 170.0),
        ] {
            let rot = body_to_ecef(lat, lon, heading, pitch, roll);
            let (h, p, r) = of_body(geo::ecef(lat, lon, 100.0), rot);
            assert!(
                ((h - heading + 540.0).rem_euclid(360.0) - 180.0).abs() < 1e-6,
                "{h}"
            );
            assert!((p - pitch).abs() < 1e-6, "{p}");
            assert!((r - roll).abs() < 1e-6, "{r}");
        }
    }

    #[test]
    fn a_camera_looks_where_its_heading_and_pitch_say() {
        let pose = camera(48.85, 2.29, 300.0, 120.0, -30.0, 0.0);
        let (east, north, up) = geo::enu(48.85, 2.29);
        let (sin_h, cos_h) = 120f64.to_radians().sin_cos();
        let (sin_p, cos_p) = (-30f64).to_radians().sin_cos();
        let looking = (north * cos_h + east * sin_h) * cos_p + up * sin_p;
        assert!(close(pose.forward(), looking));
        let (h, p, r) = of_camera(&pose);
        assert!((h - 120.0).abs() < 1e-6 && (p + 30.0).abs() < 1e-6 && r.abs() < 1e-6);
        // The globe's own look-at with that heading and pitch gives the same view, within
        // the turn of the vertical between the camera and the point 500 m away it measures
        // them at.
        let target = pose.pos + pose.forward() * 500.0;
        let look = Pose::look_at(&crate::camera::Look {
            target,
            range: 500.0,
            heading: 120.0,
            pitch: -30.0,
        });
        assert!(look.forward().angle_between(pose.forward()) < 1e-4);
        assert!((look.pos - pose.pos).length() < 0.1);
    }

    #[test]
    fn a_child_turns_within_its_parent() {
        assert!(
            close(child_to_parent(90.0, 0.0, 0.0) * DVec3::Z, DVec3::NEG_X),
            "toward the right"
        );
        assert!(
            close(child_to_parent(0.0, -90.0, 0.0) * DVec3::Z, DVec3::NEG_Y),
            "straight down"
        );
    }
}
