//! Validation of the advancing window before the globe acknowledges live data.
use veoveo_mcp_sim::api::live::{NEXUS_FRAME, ObservationState, RunObservations};

// Sim's observation resource retains at most two seconds at 60 ticks per second.
const SIM_WINDOW_FRAMES: usize = 120;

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
}
