//! Route decoration in simulation-anchor metres.
use bevy::prelude::{Quat, Transform, Vec2, Vec3};
use std::f32::consts::FRAC_PI_2;

pub(crate) fn show_by_default(assemblies: impl IntoIterator<Item = bool>) -> bool {
    !assemblies.into_iter().any(|articulated| articulated)
}

#[derive(Clone, Copy)]
pub(crate) enum RouteGuide {
    Line(f32),
    Ring(f32),
}

impl RouteGuide {
    pub(crate) fn for_vehicle([x, _, z]: [f32; 3]) -> Option<[Self; 2]> {
        let radius = (0.5 * x.min(z)).min(0.24);
        (x.is_finite() && z.is_finite() && radius > 0.0)
            .then_some([Self::Line(radius), Self::Ring(radius)])
    }

    pub(crate) fn transform(self, route: Option<([f32; 2], [f32; 2])>) -> Option<Transform> {
        let (start, end) = route?;
        let start = Vec2::from_array(start);
        let end = Vec2::from_array(end);
        if !start.is_finite() || !end.is_finite() {
            return None;
        }
        match self {
            Self::Line(radius) => {
                let ahead = end - start;
                let distance = ahead.length();
                let length = distance - radius;
                let width = radius * 0.12;
                if !length.is_finite() || length <= width {
                    return None;
                }
                let middle = start + ahead * (0.5 * length / distance);
                Some(
                    Transform::from_xyz(middle.x, width * 0.25, middle.y)
                        .with_rotation(Quat::from_rotation_y(-ahead.y.atan2(ahead.x)))
                        .with_scale(Vec3::new(length, width * 0.20, width)),
                )
            }
            Self::Ring(radius) => Some(
                Transform::from_xyz(end.x, radius * 0.05, end.y)
                    .with_rotation(Quat::from_rotation_x(-FRAC_PI_2))
                    .with_scale(Vec3::new(radius, radius, 1.0)),
            ),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy::math::Vec3Swizzles;

    #[test]
    fn route_defaults_to_vehicle_subject_when_any_vehicle_is_articulated() {
        assert!(show_by_default([false, false]));
        assert!(!show_by_default([true]));
        assert!(!show_by_default([false, true]));
    }

    #[test]
    fn slim_line_stops_at_open_ring_and_tracks_the_selected_route() {
        let [line, ring] = RouteGuide::for_vehicle([0.39, 0.18, 0.30]).unwrap();
        let start = [1.0, -2.0];
        for destination in [[9.0, -2.0], [1.0, 6.0]] {
            let route = Some((start, destination));
            let line = line.transform(route).unwrap();
            let ring = ring.transform(route).unwrap();
            let ahead = line.rotation * Vec3::X * (line.scale.x * 0.5);
            let line_start = (line.translation - ahead).xz();
            let line_end = (line.translation + ahead).xz();
            let ring_center = ring.translation.xz();
            assert!(line_start.abs_diff_eq(Vec2::from_array(start), 1e-5));
            assert!(ring_center.abs_diff_eq(Vec2::from_array(destination), 1e-5));
            assert!(((line_end - ring_center).length() - ring.scale.x).abs() < 1e-5);
            assert!(line.scale.z < 0.02);
            assert!(line.translation.y + line.scale.y * 0.5 < 0.01);
            assert!(ring.translation.y < 0.01);
            assert!((ring.rotation * Vec3::Z).abs_diff_eq(Vec3::Y, 1e-5));
        }
    }

    #[test]
    fn tiny_vehicles_keep_small_rings_without_invalid_or_degenerate_lines() {
        let [line, ring] = RouteGuide::for_vehicle([0.02, 0.01, 0.01]).unwrap();
        let at = [3.0, 2.0];
        for destination in [at, [3.001, 2.0]] {
            let route = Some((at, destination));
            assert!(line.transform(route).is_none());
            let transform = ring.transform(route).unwrap();
            assert!(transform.scale.x > 0.0 && transform.scale.x < 0.01);
        }
        for guide in [line, ring] {
            assert!(guide.transform(None).is_none());
            assert!(guide.transform(Some((at, [f32::NAN, 2.0]))).is_none());
        }
        assert!(RouteGuide::for_vehicle([0.0, 0.1, 0.2]).is_none());
        assert!(RouteGuide::for_vehicle([0.2, 0.1, f32::NAN]).is_none());
    }
}
