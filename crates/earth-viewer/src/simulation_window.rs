//! Validation of the advancing window before the globe acknowledges live data.
use bevy::math::{DMat4, DVec2, DVec3};
use veoveo_mcp_sim::api::live::{GeographicAnchor, NEXUS_FRAME, ObservationState, RunObservations};

use crate::{View, camera::Pose, geo};

// Sim's observation resource retains at most two seconds at 60 ticks per second.
const SIM_WINDOW_FRAMES: usize = 120;
const MIN_CLEAR_SIDE_PX: f64 = 48.0;

#[derive(Debug, PartialEq)]
pub(crate) enum SurfaceGap {
    MissingGeometry,
    MissingTile,
    Measured(f64),
}

/// Both heights are above the WGS84 ellipsoid. An absent tile hit must
/// propagate as unavailable rather than assuming the ellipsoid is terrain.
pub(crate) fn loaded_tile_gap(
    point_m: Option<[f32; 3]>,
    ecef_from_local: DMat4,
    tile_height: impl FnOnce(f64, f64) -> Option<f64>,
) -> SurfaceGap {
    let Some(point) = point_m else {
        return SurfaceGap::MissingGeometry;
    };
    let ecef = ecef_from_local.transform_point3(DVec3::from_array(point.map(f64::from)));
    if !ecef.is_finite() {
        return SurfaceGap::MissingTile;
    }
    let (lat, lon, height) = geo::geodetic(ecef);
    if let Some(surface) = tile_height(lat, lon)
        && let gap = height - surface
        && gap.is_finite()
    {
        SurfaceGap::Measured(gap)
    } else {
        SurfaceGap::MissingTile
    }
}

/// Bounds expressed in either anchor metres or the current camera's axes.
pub(crate) struct VehicleBounds {
    minimum: DVec3,
    maximum: DVec3,
}

impl VehicleBounds {
    pub(crate) fn new() -> Self {
        Self {
            minimum: DVec3::splat(f64::INFINITY),
            maximum: DVec3::splat(f64::NEG_INFINITY),
        }
    }

    pub(crate) fn include(&mut self, point: DVec3, radius: f64) {
        self.minimum = self.minimum.min(point - DVec3::splat(radius));
        self.maximum = self.maximum.max(point + DVec3::splat(radius));
    }

    pub(crate) fn include_nearby_destination(&mut self, position: DVec3, [x, z]: [f32; 2]) {
        let ahead = DVec3::new(f64::from(x), position.y, f64::from(z)) - position;
        self.include(position + ahead.clamp_length_max(3.0), 0.0);
    }

    pub(crate) fn opening_view(&self, anchor: &GeographicAnchor, aspect: f64) -> View {
        let centre = (self.minimum + self.maximum) * 0.5;
        let origin = geo::ecef(anchor.latitude, anchor.longitude, anchor.ellipsoid_height_m);
        let target = origin + geo::anchor_to_ecef(anchor.latitude, anchor.longitude) * centre;
        let (lat, lon, height) = geo::geodetic(target);
        let range = ((self.maximum - self.minimum).length() * 1.55 + 2.0).max(5.0)
            / aspect.clamp(0.35, 1.0);
        View {
            lat,
            lon,
            alt: Some(height),
            range,
            heading: 0.0,
            pitch: -42.0,
        }
    }

    /// Translate just enough to contain the bounds in the unobscured viewport.
    /// Leave the orientation and distance alone wherever a pan suffices.
    pub(crate) fn adjusted_eye(
        &self,
        pose: Pose,
        viewport: DVec2,
        clear: DVec2,
        fov: f64,
        near: f64,
        manually_positioned: bool,
    ) -> Option<DVec3> {
        if manually_positioned
            || !self.minimum.is_finite()
            || !clear.is_finite()
            || clear.min_element() < MIN_CLEAR_SIDE_PX
        {
            return None;
        }
        let pad = (0.08 * clear.min_element()).min(30.0);
        let tan_y = (fov * 0.5).tan();
        let tan = DVec2::new(tan_y * viewport.x / viewport.y, tan_y);
        let min_ray = DVec2::new(
            2.0 * pad / viewport.x - 1.0,
            1.0 - 2.0 * (clear.y - pad) / viewport.y,
        ) * tan;
        let max_ray = DVec2::new(
            2.0 * (clear.x - pad) / viewport.x - 1.0,
            1.0 - 2.0 * pad / viewport.y,
        ) * tan;

        // At each edge the nearer or farther plane is limiting, depending on
        // which side of the lens axis the edge lies.
        let closest = -self.maximum.z;
        let furthest = -self.minimum.z;
        let min_shift = self.maximum.truncate()
            - (max_ray.max(DVec2::ZERO) * closest + max_ray.min(DVec2::ZERO) * furthest);
        let max_shift = self.minimum.truncate()
            - (min_ray.max(DVec2::ZERO) * furthest + min_ray.min(DVec2::ZERO) * closest);
        let back = ((min_shift - max_shift) / (max_ray - min_ray))
            .max_element()
            .max(near + 0.05 - closest)
            .max(0.0);
        let pan = DVec2::ZERO
            .max(min_shift - max_ray * back)
            .min(max_shift - min_ray * back);
        let offset = pan.extend(back);
        (offset.length_squared() > 1e-6).then(|| pose.pos + pose.rot * offset)
    }
}

pub(crate) fn decode_live(data: &str, max_vehicles: usize) -> Option<RunObservations> {
    let observations = serde_json::from_str(data).ok()?;
    valid_live_window(&observations, max_vehicles).then_some(observations)
}

pub(crate) fn valid_live_window(observations: &RunObservations, max_vehicles: usize) -> bool {
    let (Some(first), Some(last)) = (observations.first_tick, observations.last_tick) else {
        return false;
    };
    let vehicles = &observations.vehicles;
    let frames = &observations.frames;
    if observations.state != ObservationState::Advancing
        || observations.frame != NEXUS_FRAME
        || observations.ticks_per_second != 60
        || !(1..=max_vehicles).contains(&vehicles.len())
        || !(1..=SIM_WINDOW_FRAMES).contains(&frames.len())
        || first.checked_add(frames.len() as u32 - 1) != Some(last)
    {
        return false;
    }
    let unique = vehicles
        .iter()
        .map(|vehicle| vehicle.entity.as_str())
        .collect::<std::collections::BTreeSet<_>>();
    unique.len() == vehicles.len()
        && observations.part_frames_are_valid()
        && frames.iter().enumerate().all(|(offset, frame)| {
            frame.tick == first + offset as u32
                && frame.poses.len() == vehicles.len()
                && frame.poses.iter().zip(vehicles).all(|(pose, vehicle)| {
                    let norm: f32 = pose.rotation_xyzw.iter().map(|part| part * part).sum();
                    pose.entity == vehicle.entity
                        && (0.999..=1.001).contains(&norm)
                        && pose
                            .translation_m
                            .into_iter()
                            .chain(pose.velocity_mps)
                            .all(f32::is_finite)
                })
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn each_low_point_gets_its_own_geographic_tile_hit_and_signed_gap() {
        let frame = DMat4::from_rotation_translation(
            geo::anchor_to_ecef(0.0, 0.0),
            geo::ecef(0.0, 0.0, 25.0),
        );
        let collider = loaded_tile_gap(Some([5.0, 0.2, -2.0]), frame, |lat, lon| {
            assert!(lat > 0.0 && lon > 0.0);
            Some(25.0)
        });
        assert!(matches!(collider, SurfaceGap::Measured(gap) if (gap - 0.2).abs() < 1e-5));
        let visual = loaded_tile_gap(Some([-5.0, 0.1, 3.0]), frame, |lat, lon| {
            assert!(lat < 0.0 && lon < 0.0);
            Some(25.15)
        });
        assert!(matches!(visual, SurfaceGap::Measured(gap) if (gap + 0.05).abs() < 1e-5));
        assert_eq!(
            loaded_tile_gap(Some([5.0, 0.2, -2.0]), frame, |_, _| None),
            SurfaceGap::MissingTile
        );
        assert_eq!(
            loaded_tile_gap(None, frame, |_, _| panic!("no geometry to sample")),
            SurfaceGap::MissingGeometry
        );
    }

    fn window() -> RunObservations {
        let poses = ["rover", "cart"].map(|entity| {
            json!({
                "entity": entity,
                "translationM": [1.25, 0.4, 3.5],
                "rotationXyzw": [0.0, 0.0, 0.0, 1.0],
                "velocityMps": [0.1, 0.0, 0.2]
            })
        });
        let frames = (12..=14)
            .map(|tick| json!({ "tick": tick, "poses": poses }))
            .collect::<Vec<_>>();
        let vehicles = ["rover", "cart"].map(|entity| {
            json!({
                "entity": entity, "halfExtentsM": [0.24, 0.12, 0.43],
                "startXzM": [0.0, 0.0], "destinationXzM": [5.0, 0.0], "deliveredTick": null,
            })
        });
        serde_json::from_value(json!({
            "run": "01234567-89ab-cdef-0123-456789abcdef",
            "frame": NEXUS_FRAME,
            "state": "advancing",
            "ticksPerSecond": 60,
            "geographicAnchor": {"latitude": 59.3, "longitude": 18.1, "ellipsoidHeightM": 40.0},
            "vehicles": vehicles,
            "firstTick": 12, "lastTick": 14, "frames": frames,
        }))
        .unwrap()
    }

    #[test]
    fn requires_every_finite_root_pose_in_vehicle_identity_order() {
        let correct = window();
        assert!(valid_live_window(&correct, 4));
        let mut missing = correct.clone();
        missing.frames[1].poses.pop();
        assert!(!valid_live_window(&missing, 4));
        let mut reordered = correct.clone();
        reordered.frames[0].poses.swap(0, 1);
        assert!(!valid_live_window(&reordered, 4));
        let mut malformed = correct;
        malformed.frames[2].poses[1].rotation_xyzw[0] = f32::NAN;
        assert!(!valid_live_window(&malformed, 4));
    }

    #[test]
    fn enforces_contiguous_endpoints_and_a_bounded_window() {
        let correct = window();
        let mut wrong_start = correct.clone();
        wrong_start.first_tick = Some(11);
        assert!(!valid_live_window(&wrong_start, 4));
        let mut gap = correct.clone();
        gap.frames[1].tick = 14;
        assert!(!valid_live_window(&gap, 4));
        let mut oversized = correct.clone();
        oversized.frames = (0..SIM_WINDOW_FRAMES + 1)
            .map(|tick| {
                let mut frame = correct.frames[0].clone();
                frame.tick = tick as u32;
                frame
            })
            .collect();
        oversized.first_tick = Some(0);
        oversized.last_tick = Some(SIM_WINDOW_FRAMES as u32);
        assert!(!valid_live_window(&oversized, 4));
        oversized.frames.pop();
        oversized.last_tick = Some(SIM_WINDOW_FRAMES as u32 - 1);
        assert!(valid_live_window(&oversized, 4));
    }

    #[test]
    fn first_invalid_window_does_not_prevent_accepting_a_later_snapshot() {
        let mut first = window();
        first.frames[2].poses.pop();
        let first = serde_json::to_string(&first).unwrap();
        assert!(decode_live(&first, 4).is_none());

        let mut following = window();
        following.frames.rotate_left(1);
        following.frames[2].tick = 15;
        following.first_tick = Some(13);
        following.last_tick = Some(15);
        let following = serde_json::to_string(&following).unwrap();
        assert_eq!(decode_live(&following, 4).unwrap().last_tick, Some(15));
    }

    #[test]
    fn local_window_requires_the_same_valid_advancing_samples() {
        let mut local = window();
        local.geographic_anchor = None;
        let wire = serde_json::to_string(&local).unwrap();
        assert!(wire.contains("\"geographicAnchor\":null"));
        assert!(decode_live(&wire, 4).unwrap().geographic_anchor.is_none());

        let mut waiting = local.clone();
        waiting.state = ObservationState::Waiting;
        assert!(decode_live(&serde_json::to_string(&waiting).unwrap(), 4).is_none());
        local.frames[0].poses.clear();
        assert!(decode_live(&serde_json::to_string(&local).unwrap(), 4).is_none());
    }

    #[test]
    fn opening_camera_centers_the_measured_vehicles_instead_of_the_route_origin() {
        let anchor = window().geographic_anchor.unwrap();
        let cars = [
            (DVec3::new(8.0, 0.4, 1.5), [8.0, 1.5]),
            (DVec3::new(7.0, 0.4, -1.5), [100.0, -1.5]),
        ];
        let mut bounds = VehicleBounds::new();
        for (position, destination) in cars {
            bounds.include(position, DVec3::new(0.5, 0.2, 0.4).length());
            bounds.include_nearby_destination(position, destination);
        }
        bounds.include(DVec3::new(8.3, 0.2, 1.8), 0.35);
        let view = bounds.opening_view(&anchor, 1.5);
        let origin = geo::ecef(anchor.latitude, anchor.longitude, anchor.ellipsoid_height_m);
        let target = geo::ecef(view.lat, view.lon, view.alt.unwrap());
        let local =
            geo::anchor_to_ecef(anchor.latitude, anchor.longitude).inverse() * (target - origin);
        assert!((7.0..10.0).contains(&local.x), "{local:?}");
        assert!(local.z.abs() < 0.5, "{local:?}");
        assert!((5.0..14.0).contains(&view.range), "{view:?}");
        let portrait = bounds.opening_view(&anchor, 0.5);
        assert_eq!(portrait.range, 2.0 * view.range);
    }

    #[test]
    fn fits_advancing_and_sought_vehicles_then_keeps_a_stable_shot() {
        let fov = std::f64::consts::FRAC_PI_3;
        let near = 0.5;
        for (viewport, clear) in [
            (DVec2::new(1400.0, 740.0), DVec2::new(1348.0, 570.0)),
            (DVec2::new(500.0, 647.0), DVec2::new(448.0, 462.0)),
        ] {
            let mut pose = street_camera();
            for x in [0.0, 0.2, 0.4, 8.25, 0.0, 8.25] {
                let cars = [DVec3::new(x, 0.4, -1.5), DVec3::new(x - 0.3, 0.4, 1.5)];
                let bounds = camera_bounds(pose, cars);
                if let Some(pos) = bounds.adjusted_eye(pose, viewport, clear, fov, near, false) {
                    assert!((pose.rot.inverse() * (pos - pose.pos)).z >= -1e-9);
                    pose.pos = pos;
                }
                assert_in_view(pose, cars, viewport, clear, fov, near);
                assert!(
                    camera_bounds(pose, cars)
                        .adjusted_eye(pose, viewport, clear, fov, near, false)
                        .is_none()
                );
            }
        }
    }

    #[test]
    fn narrow_resize_refits_an_automatic_view_without_overriding_a_manual_camera() {
        let mut pose = street_camera();
        let cars = [DVec3::new(0.0, 0.4, -1.5), DVec3::new(8.25, 0.4, 1.5)];
        let fov = std::f64::consts::FRAC_PI_3;
        let near = 0.5;
        let wide = DVec2::new(1400.0, 740.0);
        let wide_clear = DVec2::new(1348.0, 570.0);
        if let Some(pos) =
            camera_bounds(pose, cars).adjusted_eye(pose, wide, wide_clear, fov, near, false)
        {
            pose.pos = pos;
        }
        assert_in_view(pose, cars, wide, wide_clear, fov, near);

        let narrow = DVec2::new(360.0, 690.0);
        let narrow_clear = DVec2::new(308.0, 290.0);
        let bounds = camera_bounds(pose, cars);
        assert!(
            bounds
                .adjusted_eye(pose, narrow, narrow_clear, fov, near, true)
                .is_none()
        );
        assert!(
            bounds
                .adjusted_eye(pose, narrow, DVec2::new(308.0, 12.0), fov, near, false)
                .is_none()
        );
        let pos = bounds
            .adjusted_eye(pose, narrow, narrow_clear, fov, near, false)
            .unwrap();
        assert!((pose.rot.inverse() * (pos - pose.pos)).z > 0.0);
        pose.pos = pos;
        assert_in_view(pose, cars, narrow, narrow_clear, fov, near);
    }

    fn street_camera() -> Pose {
        Pose {
            pos: DVec3::new(0.0, 7.0, 9.0),
            rot: bevy::math::DQuat::from_rotation_x((-42.0_f64).to_radians()),
        }
    }

    fn camera_bounds(pose: Pose, cars: [DVec3; 2]) -> VehicleBounds {
        let mut bounds = VehicleBounds::new();
        for car in cars {
            bounds.include(pose.rot.inverse() * (car - pose.pos), 0.65);
        }
        bounds
    }

    fn assert_in_view(
        pose: Pose,
        cars: [DVec3; 2],
        viewport: DVec2,
        clear: DVec2,
        fov: f64,
        near: f64,
    ) {
        let tan_y = (fov * 0.5).tan();
        let tan_x = tan_y * viewport.x / viewport.y;
        for car in cars {
            let center = pose.rot.inverse() * (car - pose.pos);
            for dx in [-0.65, 0.65] {
                for dy in [-0.65, 0.65] {
                    for dz in [-0.65, 0.65] {
                        let corner = center + DVec3::new(dx, dy, dz);
                        let depth = -corner.z;
                        let x = (1.0 + corner.x / (depth * tan_x)) * viewport.x * 0.5;
                        let y = (1.0 - corner.y / (depth * tan_y)) * viewport.y * 0.5;
                        assert!(
                            depth > near && x > 0.0 && x < clear.x && y > 0.0 && y < clear.y,
                            "{corner:?} projects to {x}, {y} in {clear:?}"
                        );
                    }
                }
            }
        }
    }
}
