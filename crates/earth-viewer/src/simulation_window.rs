//! Admission of Sim observation windows and framing of the displayed vehicles.
use std::ops::RangeInclusive;

use bevy::math::{DMat4, DQuat, DVec2, DVec3, URect, UVec2};
use veoveo_mcp_sim::api::{
    assembly::{PartGeometry, PartLayout, PartTransform},
    ground::GroundGrid,
    live::{GeographicAnchor, ObservationState, RunObservations},
};

use crate::{View, camera::Pose, geo};

const MIN_CLEAR_SIDE_PX: f64 = 48.0;

/// Only focus from the automatic overview seeds an orbit from the chassis.
pub(crate) fn focus_heading(current: f64, overview_chassis: Option<([f32; 4], bool)>) -> f64 {
    let Some((rotation, articulated)) = overview_chassis else {
        return current;
    };
    // The articulated chassis is in the URDF root frame. The simple chassis
    // faces local north before the recorded rotation is applied.
    let forward_axis = if articulated { DVec3::X } else { DVec3::NEG_Z };
    let forward = DQuat::from_array(rotation.map(f64::from)) * forward_axis;
    let east_north = DVec2::new(forward.x, -forward.z);
    if !east_north.is_finite() || east_north.length_squared() < 1e-8 {
        return current;
    }
    // Orbit's heading faces the target, opposite the bearing of the eye.
    let front = east_north.x.atan2(east_north.y).to_degrees();
    (front + 180.0 + 45.0).rem_euclid(360.0)
}

#[derive(Debug, PartialEq)]
pub(crate) enum SurfaceGap {
    MissingGeometry,
    OutsideGround,
    MissingTile,
    Measured(f64),
}

/// Sim's exact ground surface at the same local lowest point used for the tile reading.
pub(crate) fn sim_ground_gap(point_m: Option<[f32; 3]>, ground: Option<&GroundGrid>) -> SurfaceGap {
    let Some([x, y, z]) = point_m.filter(|point| point.iter().all(|value| value.is_finite()))
    else {
        return SurfaceGap::MissingGeometry;
    };
    match ground {
        Some(ground) => ground
            .height_at([x, z])
            .map_or(SurfaceGap::OutsideGround, |height| {
                SurfaceGap::Measured(f64::from(y - height))
            }),
        None => SurfaceGap::Measured(f64::from(y)),
    }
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

    pub(crate) fn focus_part(&mut self, part: &PartLayout, pose: &PartTransform) {
        let metres = |value: [f32; 3]| DVec3::from_array(value.map(f64::from));
        let radius = match part.geometry {
            PartGeometry::Cuboid { half_extents_m } => metres(half_extents_m).length(),
            PartGeometry::Cylinder {
                radius_m,
                half_length_m,
            } => f64::from(radius_m.hypot(half_length_m)),
        };
        // Account for both admitted origins without making the framing move as a wheel spins.
        let offset = metres(part.collider_pose.translation_m).length().max(
            part.visual
                .as_ref()
                .map_or(0.0, |visual| metres(visual.origin.translation_m).length()),
        );
        self.include(metres(pose.translation_m), radius + offset);
    }

    pub(crate) fn centre(&self, anchor: &GeographicAnchor) -> DVec3 {
        let local = (self.minimum + self.maximum) * 0.5;
        let origin = geo::ecef(anchor.latitude, anchor.longitude, anchor.ellipsoid_height_m);
        origin + geo::anchor_to_ecef(anchor.latitude, anchor.longitude) * local
    }

    pub(crate) fn opening_view(&self, anchor: &GeographicAnchor, aspect: f64) -> View {
        let (lat, lon, height) = geo::geodetic(self.centre(anchor));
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
        viewport: SimulationViewport,
        fov: f64,
        near: f64,
        manually_positioned: bool,
    ) -> Option<DVec3> {
        let SimulationViewport { size, clear, .. } = viewport;
        if manually_positioned
            || !self.minimum.is_finite()
            || !clear.is_finite()
            || clear.min_element() < MIN_CLEAR_SIDE_PX
        {
            return None;
        }
        let pad = (0.08 * clear.min_element()).min(30.0);
        let tan = viewport.half_tangents(fov);
        let min_ray = DVec2::new(
            2.0 * pad / size.x - 1.0,
            1.0 - 2.0 * (clear.y - pad) / size.y,
        ) * tan;
        let max_ray = DVec2::new(
            2.0 * (clear.x - pad) / size.x - 1.0,
            1.0 - 2.0 * pad / size.y,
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

/// A nonempty rectangle in the page's CSS client coordinates.
#[derive(Clone, Copy)]
pub(crate) struct CssRect {
    origin: DVec2,
    size: DVec2,
}

impl CssRect {
    pub(crate) fn new(origin: DVec2, size: DVec2) -> Option<Self> {
        (origin.is_finite()
            && size.min_element() > 0.0
            && size.is_finite()
            && (origin + size).is_finite())
        .then_some(Self { origin, size })
    }

    pub(crate) fn aspect(self) -> f64 {
        self.size.x / self.size.y
    }

    fn intersects(self, other: Self) -> bool {
        self.origin.cmplt(other.origin + other.size).all()
            && other.origin.cmplt(self.origin + self.size).all()
    }
}

/// The camera viewport and its unobscured area in CSS pixels.
#[derive(Clone, Copy)]
pub(crate) struct SimulationViewport {
    pub(crate) size: DVec2,
    clear: DVec2,
    projection_aspect: f64,
}

impl SimulationViewport {
    pub(crate) fn from_canvas(
        canvas: CssRect,
        target: UVec2,
        viewport: URect,
        controls: Option<CssRect>,
        panel: Option<CssRect>,
    ) -> Option<Self> {
        if viewport.min.cmpge(viewport.max).any() || viewport.max.cmpgt(target).any() {
            return None;
        }
        // Bevy can still be rendering to the old backing size after a CSS resize.
        // The physical viewport's fractions locate it within the displayed canvas.
        let target = target.as_dvec2();
        let physical = viewport.size().as_dvec2();
        let view = CssRect::new(
            canvas.origin + canvas.size * (viewport.min.as_dvec2() / target),
            canvas.size * (physical / target),
        )?;
        let clear_width = controls
            .filter(|controls| view.intersects(*controls))
            .map_or(view.size.x, |controls| controls.origin.x - view.origin.x);
        let clear_height = panel
            .filter(|panel| view.intersects(*panel))
            .map_or(view.size.y, |panel| panel.origin.y - view.origin.y);
        Some(Self {
            size: view.size,
            clear: DVec2::new(clear_width, clear_height).clamp(DVec2::ZERO, view.size),
            projection_aspect: physical.x / physical.y,
        })
    }

    fn half_tangents(self, fov: f64) -> DVec2 {
        DVec2::new(self.projection_aspect, 1.0) * (fov * 0.5).tan()
    }

    fn usable(self) -> DVec2 {
        self.clear
            .max(DVec2::splat(MIN_CLEAR_SIDE_PX))
            .min(self.size)
    }

    pub(crate) fn focus_range(
        self,
        bounds: &VehicleBounds,
        fov: f64,
    ) -> (f64, RangeInclusive<f64>) {
        let radius = (bounds.maximum - bounds.minimum).length() * 0.5;
        let tangent = (self.half_tangents(fov) * self.usable() / self.size).min_element();
        let minimum = (0.7 * radius).max(0.65);
        let range = (1.12 * radius / tangent.atan().sin()).max(minimum);
        (range, minimum..=range * 16.0)
    }

    pub(crate) fn centre_focus(self, pose: &mut Pose, target: DVec3, fov: f64) {
        let range = pose.pos.distance(target);
        let inset = (DVec2::ONE - self.usable() / self.size) * self.half_tangents(fov) * range;
        pose.pos += pose.rot * DVec3::new(inset.x, -inset.y, 0.0);
    }
}

/// Select the next actual observed tick still present in the displayed range.
/// After the last event, return to the first available one.
pub(crate) fn next_event_tick(
    events: impl Iterator<Item = u32>,
    shown: u32,
    available: RangeInclusive<u32>,
) -> Option<u32> {
    let mut earliest = None;
    let mut next = None;
    for tick in events.filter(|tick| available.contains(tick)) {
        earliest = Some(earliest.map_or(tick, |previous: u32| previous.min(tick)));
        if tick > shown {
            next = Some(next.map_or(tick, |previous: u32| previous.min(tick)));
        }
    }
    next.or(earliest)
}
/// Display only cues whose measured ticks are at or before the selected pose.
/// The world supplies the event label even for an empty history.
pub(crate) fn event_status<'a>(
    label: &str,
    events: impl Iterator<Item = (&'a str, u32)>,
    shown: u32,
) -> String {
    let texts = events
        .filter(|(_, tick)| *tick <= shown)
        .map(|(entity, tick)| format!("{label} · {entity} · tick {tick}"))
        .collect::<Vec<_>>();
    if texts.is_empty() {
        format!(" · {label} · No qualifying events")
    } else {
        format!(" · {}", texts.join(" · "))
    }
}

pub(crate) fn decode_live(data: &str, run: &str, max_vehicles: usize) -> Option<RunObservations> {
    let observations: RunObservations = serde_json::from_str(data).ok()?;
    (observations.run.to_string() == run
        && observations.vehicles.len() <= max_vehicles
        && (observations.frames.is_empty() || observations.meaning.is_some())
        && observations.valid_window(observations.run))
    .then_some(observations)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum FinalWindow {
    Recorded,
    Observed,
    Empty,
    Local,
    Refused,
}

/// Admit the same terminal input whether the globe already has a live view or
/// is opening directly on the stopped run. Only the latter needs a new view.
pub(crate) fn finish_live(
    data: &str,
    run: &str,
    max_vehicles: usize,
    current: Option<&mut RunObservations>,
) -> (FinalWindow, Option<RunObservations>) {
    use FinalWindow::*;
    let Some(next) =
        decode_live(data, run, max_vehicles).filter(|next| next.state == ObservationState::Stopped)
    else {
        return (Refused, None);
    };
    let measured = !next.frames.is_empty();
    if let Some(current) = current {
        if !current.update_window(next) {
            return (Refused, None);
        }
        return (
            if current.geographic_anchor.is_none() {
                Local
            } else if measured {
                Recorded
            } else {
                Observed
            },
            None,
        );
    }
    if !measured {
        (Empty, None)
    } else if next.geographic_anchor.is_none() {
        (Local, None)
    } else {
        (Recorded, Some(next))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use veoveo_mcp_sim::api::{
        live::{LIVE_WINDOW_FRAMES, LiveCursor, NEXUS_FRAME},
        replay::{RECORDING_FORMAT, Replay},
    };

    #[test]
    fn overview_focus_starts_in_the_measured_front_quarter() {
        let identity = [0.0, 0.0, 0.0, 1.0];
        // The articulated root faces east and the simple root faces north.
        assert_eq!(focus_heading(0.0, Some((identity, true))), 315.0);
        assert_eq!(focus_heading(0.0, Some((identity, false))), 225.0);
        let turned = DQuat::from_rotation_y(std::f64::consts::FRAC_PI_2)
            .to_array()
            .map(|value| value as f32);
        assert!((focus_heading(0.0, Some((turned, true))) - 225.0).abs() < 1e-5);
    }

    #[test]
    fn focus_leaves_an_existing_heading_and_handles_a_vertical_chassis() {
        let chosen = 263.0;
        assert_eq!(focus_heading(chosen, None), chosen);
        let vertical = DQuat::from_rotation_z(std::f64::consts::FRAC_PI_2)
            .to_array()
            .map(|value| value as f32);
        assert_eq!(focus_heading(chosen, Some((vertical, true))), chosen);
    }

    const RUN: &str = "01234567-89ab-cdef-0123-456789abcdef";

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

    fn meaning(kind: &str, label: &str) -> serde_json::Value {
        json!({"eventType":format!("https://veoveo.ai/vocab/{kind}"),"label":label,"definition":format!("sha384:{}","a".repeat(96)),"interpretation":format!("sha384:{}","b".repeat(96))})
    }
    #[test]
    fn labels_and_navigation_follow_only_selected_world_events() {
        for (kind, label) in [
            ("Delivery", "Delivery"),
            ("StationInspection", "Station inspection"),
        ] {
            let mut window = window();
            window.meaning = Some(serde_json::from_value(meaning(kind, label)).unwrap());
            window.vehicles[0].observed_tick = Some(13);
            window.vehicles[1].observed_tick = Some(14);
            let events = || {
                window.vehicles.iter().filter_map(|vehicle| {
                    vehicle
                        .observed_tick
                        .map(|tick| (vehicle.entity.as_str(), tick))
                })
            };
            assert_eq!(
                event_status(label, events(), 12),
                format!(" · {label} · No qualifying events")
            );
            assert_eq!(
                event_status(label, events(), 13),
                format!(" · {label} · rover · tick 13")
            );
            assert_eq!(
                next_event_tick(events().map(|(_, tick)| tick), 13, 12..=14),
                Some(14)
            );
            assert_eq!(
                next_event_tick(events().map(|(_, tick)| tick), 14, 14..=14),
                Some(14)
            );
            assert_eq!(
                next_event_tick(events().map(|(_, tick)| tick), 15, 15..=16),
                None
            );
            assert_eq!(
                decode_live(&serde_json::to_string(&window).unwrap(), RUN, 4)
                    .unwrap()
                    .meaning,
                window.meaning
            );
            window.meaning = None;
            assert!(decode_live(&serde_json::to_string(&window).unwrap(), RUN, 4).is_none());
        }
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
                "startXzM": [0.0, 0.0], "destinationXzM": [5.0, 0.0], "observedTick": null,
            })
        });
        serde_json::from_value(json!({
            "run": RUN,
            "frame": NEXUS_FRAME,
            "state": "advancing",
            "ticksPerSecond": 60,
            "meaning":meaning("Delivery","Delivery"),
            "geographicAnchor": {"latitude": 59.3, "longitude": 18.1, "ellipsoidHeightM": 40.0},
            "vehicles": vehicles,
            "firstTick": 12, "lastTick": 14, "frames": frames,
        }))
        .unwrap()
    }

    fn crown() -> GroundGrid {
        GroundGrid {
            origin_xz_m: [0.25, 2.5],
            spacing_m: 1.0,
            columns: 3,
            rows: 3,
            heights_m: vec![0.0, 0.0, 0.0, 0.0, 0.0625, 0.0, 0.0, 0.0, 0.0],
        }
    }

    #[test]
    fn sim_clearance_uses_local_flat_height_or_authored_triangle_at_each_low_point() {
        let ground = crown();
        let collider = Some([0.75, 0.0078125, 3.25]);
        let mesh = Some([1.25, 0.125, 3.5]);
        assert_eq!(
            sim_ground_gap(collider, None),
            SurfaceGap::Measured(0.0078125)
        );
        assert_eq!(
            sim_ground_gap(collider, Some(&ground)),
            SurfaceGap::Measured(-0.0078125)
        );
        assert_eq!(
            sim_ground_gap(mesh, Some(&ground)),
            SurfaceGap::Measured(0.0625)
        );
        assert_eq!(
            sim_ground_gap(Some([100.0, 0.25, 3.5]), Some(&ground)),
            SurfaceGap::Measured(0.25)
        );
    }

    #[test]
    fn sim_clearance_distinguishes_missing_geometry_and_outside_ground() {
        let ground = crown();
        assert_eq!(
            sim_ground_gap(None, Some(&ground)),
            SurfaceGap::MissingGeometry
        );
        assert_eq!(
            sim_ground_gap(Some([0.0, f32::NAN, 0.0]), None),
            SurfaceGap::MissingGeometry
        );
        assert_eq!(
            sim_ground_gap(Some([106.0, 1.0, 3.5]), Some(&ground)),
            SurfaceGap::OutsideGround
        );
    }

    #[test]
    fn reconnecting_with_authored_ground_keeps_held_y_and_uses_measured_advancing_y() {
        let mut live = window();
        live.ground = Some(crown());
        let wire = serde_json::to_string(&live).unwrap();
        let mut live = decode_live(&wire, RUN, 4).unwrap();
        let held = LiveCursor::Held(13);
        let original = held.select(&live).unwrap().frame.clone();

        let mut next = live.clone();
        next.frames.rotate_left(1);
        next.frames[2].tick = 15;
        next.frames[2].poses[0].translation_m[1] = 0.5625;
        next.first_tick = Some(13);
        next.last_tick = Some(15);
        let mut altered = next.clone();
        altered.ground.as_mut().unwrap().heights_m[4] = 0.125;
        let mut mismeasured = next.clone();
        mismeasured.frames[0].poses[0].translation_m[1] = 0.5;
        for update in [altered, mismeasured] {
            let decoded = decode_live(&serde_json::to_string(&update).unwrap(), RUN, 4).unwrap();
            assert!(!live.update_window(decoded));
            assert_eq!(live.last_tick, Some(14));
            assert_eq!(held.select(&live).unwrap().frame, &original);
        }

        let decoded = decode_live(&serde_json::to_string(&next).unwrap(), RUN, 4).unwrap();
        assert!(live.update_window(decoded));
        assert_eq!(held.select(&live).unwrap().frame, &original);
        let advancing = LiveCursor::Following.select(&live).unwrap().frame;
        assert_eq!(advancing.tick, 15);
        assert_eq!(advancing.poses[0].translation_m[1], 0.5625);
    }

    #[test]
    fn a_retained_crown_does_not_supply_a_missing_tile_height() {
        let window = window();
        let mut frame = window.frames[0].clone();
        frame.tick = 0;
        let translated = frame.poses[0].translation_m;
        let ground = crown();
        let [x, _, z] = translated;
        assert_eq!(ground.height_at([x, z]), Some(0.0625));
        let bytes = serde_json::to_vec(&json!({
            "format": RECORDING_FORMAT, "frame": NEXUS_FRAME,
            "invocation": RUN, "ticksPerSecond": 60,"inputDigests":{"world":window.meaning},
            "ground": ground, "geographicAnchor": window.geographic_anchor,
            "vehicles": window.vehicles, "frames": [frame],
            "observations": [], "reroutes": [],
        }))
        .unwrap();
        let replay = Replay::read(&bytes).unwrap();
        assert_eq!(replay.ground, Some(ground));
        let anchor = replay.geographic_anchor.as_ref().unwrap();
        let anchor_frame = DMat4::from_rotation_translation(
            geo::anchor_to_ecef(anchor.latitude, anchor.longitude),
            geo::ecef(anchor.latitude, anchor.longitude, anchor.ellipsoid_height_m),
        );
        let point = replay.frame(0).poses[0].translation_m;
        assert_eq!(point, translated);
        assert_eq!(
            sim_ground_gap(Some(point), replay.ground.as_ref()),
            SurfaceGap::Measured(f64::from(point[1] - 0.0625))
        );
        assert_eq!(
            loaded_tile_gap(Some(point), anchor_frame, |_, _| None),
            SurfaceGap::MissingTile
        );
    }

    #[test]
    fn requires_every_finite_root_pose_in_vehicle_identity_order() {
        let correct = window();
        assert!(correct.valid_window(correct.run));
        let mut missing = correct.clone();
        missing.frames[1].poses.pop();
        assert!(!missing.valid_window(missing.run));
        let mut reordered = correct.clone();
        reordered.frames[0].poses.swap(0, 1);
        assert!(!reordered.valid_window(reordered.run));
        let mut malformed = correct;
        malformed.frames[2].poses[1].rotation_xyzw[0] = f32::NAN;
        assert!(!malformed.valid_window(malformed.run));
    }

    #[test]
    fn enforces_contiguous_endpoints_and_a_bounded_window() {
        let correct = window();
        let mut wrong_start = correct.clone();
        wrong_start.first_tick = Some(11);
        assert!(!wrong_start.valid_window(wrong_start.run));
        let mut gap = correct.clone();
        gap.frames[1].tick = 14;
        assert!(!gap.valid_window(gap.run));
        let mut oversized = correct.clone();
        oversized.frames = (0..LIVE_WINDOW_FRAMES + 1)
            .map(|tick| {
                let mut frame = correct.frames[0].clone();
                frame.tick = tick as u32;
                frame
            })
            .collect();
        oversized.first_tick = Some(0);
        oversized.last_tick = Some(LIVE_WINDOW_FRAMES as u32);
        assert!(!oversized.valid_window(oversized.run));
        oversized.frames.pop();
        oversized.last_tick = Some(LIVE_WINDOW_FRAMES as u32 - 1);
        assert!(oversized.valid_window(oversized.run));
    }

    #[test]
    fn first_invalid_window_does_not_prevent_accepting_a_later_snapshot() {
        let mut first = window();
        first.frames[2].poses.pop();
        let first = serde_json::to_string(&first).unwrap();
        assert!(decode_live(&first, RUN, 4).is_none());

        let mut following = window();
        following.frames.rotate_left(1);
        following.frames[2].tick = 15;
        following.first_tick = Some(13);
        following.last_tick = Some(15);
        let following = serde_json::to_string(&following).unwrap();
        assert_eq!(decode_live(&following, RUN, 4).unwrap().last_tick, Some(15));
    }

    #[test]
    fn local_window_requires_the_same_valid_advancing_samples() {
        let mut local = window();
        local.geographic_anchor = None;
        let wire = serde_json::to_string(&local).unwrap();
        assert!(wire.contains("\"geographicAnchor\":null"));
        assert!(
            decode_live(&wire, RUN, 4)
                .unwrap()
                .geographic_anchor
                .is_none()
        );

        let mut waiting = local.clone();
        waiting.state = ObservationState::Waiting;
        assert!(decode_live(&serde_json::to_string(&waiting).unwrap(), RUN, 4).is_none());
        local.frames[0].poses.clear();
        assert!(decode_live(&serde_json::to_string(&local).unwrap(), RUN, 4).is_none());
    }

    #[test]
    fn a_final_window_opens_at_an_observation_and_preserves_a_held_pose_when_replacing_live() {
        let mut live = window();
        live.ground = Some(crown());
        let mut terminal = live.clone();
        terminal.state = ObservationState::Stopped;
        terminal.last_tick = Some(15);
        terminal.vehicles[0].observed_tick = Some(15);
        let mut last = terminal.frames[2].clone();
        last.tick = 15;
        last.poses[0].translation_m = [2.5, 0.5625, 3.5];
        terminal.frames.push(last);
        let wire = serde_json::to_string(&terminal).unwrap();
        let (outcome, opened) = finish_live(&wire, RUN, 4, None);
        assert_eq!(outcome, FinalWindow::Recorded);
        let opened = opened.unwrap();
        assert_eq!(opened.ground, live.ground);
        assert_eq!(opened.vehicles[0].observed_tick, Some(15));
        assert_eq!(
            LiveCursor::Following.select(&opened).unwrap().frame.tick,
            15
        );
        assert!(finish_live(&wire, RUN, 1, None).1.is_none());

        let mut held = LiveCursor::Held(13);
        let pose = held.select(&live).unwrap().frame.clone();
        assert_eq!(
            finish_live(&wire, RUN, 4, Some(&mut live)).0,
            FinalWindow::Recorded
        );
        assert_eq!(held.select(&live).unwrap().frame, &pose);
        held.toggle(&live);
        let final_frame = held.select(&live).unwrap().frame;
        assert_eq!(final_frame.tick, 15);
        assert_eq!(final_frame.poses[0].translation_m[1], 0.5625);

        let mut empty = terminal.clone();
        empty.geographic_anchor = None;
        empty.ground = None;
        empty.frames.clear();
        empty.vehicles.clear();
        empty.first_tick = None;
        empty.last_tick = None;
        let empty = serde_json::to_string(&empty).unwrap();
        assert_eq!(finish_live(&empty, RUN, 4, None).0, FinalWindow::Empty);
        let mut prior = window();
        assert_eq!(
            finish_live(&empty, RUN, 4, Some(&mut prior)).0,
            FinalWindow::Observed
        );
        assert_eq!(prior.last_tick, Some(14));
        assert_eq!(prior.vehicles[0].observed_tick, None);
    }

    #[test]
    fn a_stopped_update_cannot_change_geography_layout_or_previous_measurements() {
        let live = window();
        let mut tail = live.clone();
        tail.state = ObservationState::Stopped;
        let mut moved_anchor = tail.clone();
        moved_anchor.geographic_anchor.as_mut().unwrap().latitude = 59.4;
        let mut changed_pose = tail.clone();
        changed_pose.frames[0].poses[0].translation_m[0] = 3.;
        let mut changed_meaning = tail.clone();
        changed_meaning.meaning = Some(
            serde_json::from_value(meaning("StationInspection", "Station inspection")).unwrap(),
        );
        let mut changed_layout = tail.clone();
        changed_layout.vehicles[0].half_extents_m[0] = 2.;
        let mut stale = tail.clone();
        stale.last_tick = Some(13);
        stale.frames.pop();
        let mut wrong_run = tail.clone();
        wrong_run.run =
            serde_json::from_value(json!("01234567-89ab-cdef-0123-456789abcdee")).unwrap();
        let mut local = tail;
        local.geographic_anchor = None;
        let wire = serde_json::to_string(&local).unwrap();
        assert_eq!(finish_live(&wire, RUN, 4, None).0, FinalWindow::Local);
        for refused in [
            moved_anchor,
            changed_pose,
            changed_layout,
            changed_meaning,
            stale,
            wrong_run,
            local,
        ] {
            let wire = serde_json::to_string(&refused).unwrap();
            let mut current = live.clone();
            assert_eq!(
                finish_live(&wire, RUN, 4, Some(&mut current)).0,
                FinalWindow::Refused
            );
            assert_eq!(current.state, ObservationState::Advancing);
            assert_eq!(current.frames, live.frames);
        }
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
    fn backing_scale_does_not_move_the_camera_in_the_same_css_view() {
        let canvas = CssRect::new(DVec2::ZERO, DVec2::new(390.0, 820.0)).unwrap();
        let controls = CssRect::new(DVec2::new(338.0, 12.0), DVec2::new(40.0, 100.0));
        let panel = CssRect::new(DVec2::new(12.0, 332.0), DVec2::new(366.0, 476.0));
        let viewport = |target: UVec2| {
            SimulationViewport::from_canvas(
                canvas,
                target,
                URect {
                    min: UVec2::ZERO,
                    max: target,
                },
                controls,
                panel,
            )
            .unwrap()
        };
        let one = viewport(UVec2::new(390, 820));
        // This is also the stale backing when the page has changed from 2x to 1x.
        let two = viewport(UVec2::new(780, 1640));
        let fov = std::f64::consts::FRAC_PI_3;
        let pose = street_camera();
        let target = DVec3::new(4.5, 0.4, 1.5);
        let cars = [target, DVec3::new(3.0, 0.4, -1.5)];
        let bounds = camera_bounds(pose, cars);
        assert_eq!(one.size, DVec2::new(390.0, 820.0));
        assert_eq!(one.clear, DVec2::new(338.0, 332.0));
        assert_eq!(one.size, two.size);
        assert_eq!(one.clear, two.clear);
        assert_eq!(one.focus_range(&bounds, fov), two.focus_range(&bounds, fov));
        let overview = bounds.adjusted_eye(pose, one, fov, 0.5, false).unwrap();
        assert_eq!(
            Some(overview),
            bounds.adjusted_eye(pose, two, fov, 0.5, false)
        );
        assert_in_view(
            Pose {
                pos: overview,
                ..pose
            },
            cars,
            two,
            fov,
            0.5,
        );

        let mut first = pose;
        let mut second = pose;
        one.centre_focus(&mut first, target, fov);
        two.centre_focus(&mut second, target, fov);
        assert_eq!(first.pos, second.pos);
        assert_eq!(first.rot, pose.rot);
        assert_eq!(second.rot, pose.rot);
    }

    #[test]
    fn offset_viewport_uses_client_rects_and_the_physical_projection() {
        let canvas = CssRect::new(DVec2::new(30.0, 50.0), DVec2::new(400.0, 600.0)).unwrap();
        let controls = CssRect::new(DVec2::new(300.0, 200.0), DVec2::new(50.0, 140.0));
        let panel = CssRect::new(DVec2::new(150.0, 430.0), DVec2::new(250.0, 100.0));
        let physical = URect::new(250, 500, 750, 1500);
        let target = UVec2::new(1000, 2000);
        let viewport =
            SimulationViewport::from_canvas(canvas, target, physical, controls, panel).unwrap();
        assert_eq!(
            (canvas.aspect(), viewport.projection_aspect),
            (2.0 / 3.0, 0.5)
        );
        assert_eq!(viewport.size, DVec2::new(200.0, 300.0));
        assert_eq!(viewport.clear, DVec2::new(170.0, 230.0));

        let far_from_viewport = CssRect::new(DVec2::new(30.0, 50.0), DVec2::new(100.0, 100.0));
        let unobscured =
            SimulationViewport::from_canvas(canvas, target, physical, far_from_viewport, None)
                .unwrap();
        assert_eq!(unobscured.clear, viewport.size);

        // While the old backing is stretched, the projection still uses its physical aspect.
        let fov = std::f64::consts::FRAC_PI_3;
        let mut shot = Pose {
            pos: DVec3::new(0.0, 0.0, 5.0),
            rot: DQuat::IDENTITY,
        };
        viewport.centre_focus(&mut shot, DVec3::ZERO, fov);
        let relative = -shot.pos;
        let tan_y = (fov * 0.5).tan();
        let x = relative.x / (-relative.z * tan_y * 0.5);
        let y = relative.y / (-relative.z * tan_y);
        let drawn = DVec2::new(1.0 + x, 1.0 - y) * viewport.size * 0.5;
        assert!((drawn - viewport.clear * 0.5).length() < 1e-9);
    }

    #[test]
    fn rejects_invalid_canvas_and_physical_viewport_sizes() {
        for size in [
            DVec2::new(0.0, 820.0),
            DVec2::new(390.0, -1.0),
            DVec2::new(f64::NAN, 820.0),
            DVec2::splat(f64::INFINITY),
        ] {
            assert!(CssRect::new(DVec2::ZERO, size).is_none());
        }
        let size = DVec2::new(390.0, 820.0);
        assert!(CssRect::new(DVec2::new(f64::NAN, 10.0), size).is_none());
        let canvas = CssRect::new(DVec2::ZERO, size).unwrap();
        let target = UVec2::new(780, 1640);
        for (target, viewport) in [
            (UVec2::ZERO, URect::new(0, 0, 390, 820)),
            (target, URect::new(1, 0, 1, 1640)),
            (target, URect::new(1, 0, 781, 1640)),
        ] {
            assert!(
                SimulationViewport::from_canvas(canvas, target, viewport, None, None).is_none()
            );
        }
    }

    #[test]
    fn close_orbit_uses_measured_bounds_and_keeps_the_vehicle_above_the_controls() {
        let anchor = window().geographic_anchor.unwrap();
        let fov = std::f64::consts::FRAC_PI_3;
        let wide = test_viewport(DVec2::new(1400.0, 740.0), DVec2::new(1348.0, 570.0));
        let narrow = test_viewport(DVec2::new(500.0, 647.0), DVec2::new(448.0, 332.0));
        let wheel = PartLayout {
            link: "wheel".to_owned(),
            geometry: PartGeometry::Cylinder {
                radius_m: 0.17,
                half_length_m: 0.06,
            },
            collider_pose: PartTransform {
                translation_m: [0.02, 0.0, 0.0],
                rotation_xyzw: [0.0, 0.0, 0.0, 1.0],
            },
            visual: None,
        };
        let pose = PartTransform {
            translation_m: [8.2, 0.16, -1.8],
            rotation_xyzw: [0.0, 0.0, 0.0, 1.0],
        };
        let bounds = |pose: &PartTransform| {
            let mut bounds = VehicleBounds::new();
            bounds.include(DVec3::new(8.0, 0.4, -1.5), 0.55);
            bounds.focus_part(&wheel, pose);
            bounds
        };
        let first = bounds(&pose);
        let spun = bounds(&PartTransform {
            rotation_xyzw: [0.0, 0.0, 1.0, 0.0],
            ..pose
        });
        assert_eq!(first.centre(&anchor), spun.centre(&anchor));
        assert_eq!(wide.focus_range(&first, fov), wide.focus_range(&spun, fov));
        let (desktop_range, limits) = wide.focus_range(&first, fov);
        assert!(desktop_range < 5.0);
        assert!(*limits.start() < desktop_range);
        let (range, narrow_limits) = narrow.focus_range(&first, fov);
        assert!(range > desktop_range);
        assert_eq!(narrow_limits.start(), limits.start());

        let target = first.centre(&anchor);
        let mut shot = Pose::look_at(&crate::camera::Look {
            target,
            range,
            heading: 0.0,
            pitch: -32.0,
        });
        narrow.centre_focus(&mut shot, target, fov);
        let relative = shot.rot.inverse() * (target - shot.pos);
        let tangent = (fov * 0.5).tan();
        let x = relative.x / (-relative.z * tangent * narrow.size.x / narrow.size.y);
        let y = relative.y / (-relative.z * tangent);
        assert!(((1.0 + x) * narrow.size.x - narrow.clear.x).abs() < 1e-5);
        assert!(((1.0 - y) * narrow.size.y - narrow.clear.y).abs() < 1e-5);

        let mut both = first;
        both.include(DVec3::new(7.0, 0.4, 1.5), 0.55);
        let overview = both.opening_view(&anchor, narrow.size.x / narrow.size.y);
        assert!(overview.range > range);
        assert!(overview.target(0.0).distance(target) > 1.0);
    }

    #[test]
    fn fits_advancing_and_sought_vehicles_then_keeps_a_stable_shot() {
        let fov = std::f64::consts::FRAC_PI_3;
        let near = 0.5;
        for (viewport, clear) in [
            (DVec2::new(1400.0, 740.0), DVec2::new(1348.0, 570.0)),
            (DVec2::new(500.0, 647.0), DVec2::new(448.0, 462.0)),
        ] {
            let viewport = test_viewport(viewport, clear);
            let mut pose = street_camera();
            for x in [0.0, 0.2, 0.4, 8.25, 0.0, 8.25] {
                let cars = [DVec3::new(x, 0.4, -1.5), DVec3::new(x - 0.3, 0.4, 1.5)];
                let bounds = camera_bounds(pose, cars);
                if let Some(pos) = bounds.adjusted_eye(pose, viewport, fov, near, false) {
                    assert!((pose.rot.inverse() * (pos - pose.pos)).z >= -1e-9);
                    pose.pos = pos;
                }
                assert_in_view(pose, cars, viewport, fov, near);
                assert!(
                    camera_bounds(pose, cars)
                        .adjusted_eye(pose, viewport, fov, near, false)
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
        let wide = test_viewport(DVec2::new(1400.0, 740.0), DVec2::new(1348.0, 570.0));
        if let Some(pos) = camera_bounds(pose, cars).adjusted_eye(pose, wide, fov, near, false) {
            pose.pos = pos;
        }
        assert_in_view(pose, cars, wide, fov, near);

        let narrow = test_viewport(DVec2::new(360.0, 690.0), DVec2::new(308.0, 290.0));
        let bounds = camera_bounds(pose, cars);
        assert!(bounds.adjusted_eye(pose, narrow, fov, near, true).is_none());
        assert!(
            bounds
                .adjusted_eye(
                    pose,
                    test_viewport(narrow.size, DVec2::new(308.0, 12.0)),
                    fov,
                    near,
                    false,
                )
                .is_none()
        );
        let pos = bounds.adjusted_eye(pose, narrow, fov, near, false).unwrap();
        assert!((pose.rot.inverse() * (pos - pose.pos)).z > 0.0);
        pose.pos = pos;
        assert_in_view(pose, cars, narrow, fov, near);
    }

    fn test_viewport(size: DVec2, clear: DVec2) -> SimulationViewport {
        SimulationViewport {
            size,
            clear,
            projection_aspect: size.x / size.y,
        }
    }

    fn street_camera() -> Pose {
        Pose {
            pos: DVec3::new(0.0, 7.0, 9.0),
            rot: DQuat::from_rotation_x((-42.0_f64).to_radians()),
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
        viewport: SimulationViewport,
        fov: f64,
        near: f64,
    ) {
        let tangent = viewport.half_tangents(fov);
        let SimulationViewport { size, clear, .. } = viewport;
        for car in cars {
            let center = pose.rot.inverse() * (car - pose.pos);
            for dx in [-0.65, 0.65] {
                for dy in [-0.65, 0.65] {
                    for dz in [-0.65, 0.65] {
                        let corner = center + DVec3::new(dx, dy, dz);
                        let depth = -corner.z;
                        let x = (1.0 + corner.x / (depth * tangent.x)) * size.x * 0.5;
                        let y = (1.0 - corner.y / (depth * tangent.y)) * size.y * 0.5;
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
