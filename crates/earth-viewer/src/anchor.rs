//! Places on the Earth in the world the GPU draws: the floating origin, and geographic
//! anchors, entities standing in the east-north-up frame at a place. Earth places every anchor
//! against the origin each frame, after the camera, so an anchor's children, in local metres,
//! stay where they are on the Earth however far the origin moves.
use bevy::{
    math::{DMat3, DMat4, DQuat, DVec3},
    prelude::*,
};

use crate::geo;

/// The world the GPU draws: ECEF composed against the floating origin, as the camera placed it
/// this frame.
#[derive(Resource, Clone, Copy, Debug, PartialEq)]
pub struct WorldFrame {
    pub world_from_ecef: DMat4,
    /// The ECEF point the origin stands on.
    pub origin: DVec3,
}

impl WorldFrame {
    /// Where a position of the world is: ECEF metres.
    pub fn ecef(&self, world: DVec3) -> DVec3 {
        self.world_from_ecef.inverse().transform_point3(world)
    }

    /// Where an ECEF position is in the world.
    pub fn world(&self, ecef: DVec3) -> DVec3 {
        self.world_from_ecef.transform_point3(ecef)
    }

    /// The rotation from ECEF's axes to the world's.
    pub fn rotation(&self) -> DQuat {
        DQuat::from_mat3(&DMat3::from_mat4(self.world_from_ecef))
    }
}

/// The east-north-up frame at a place: Bevy's axes there, x east, y up and −z north, in
/// metres, with `height` metres above the WGS84 ellipsoid. Earth sets the entity's `Transform`
/// in `EarthSet::Anchors` every frame, keeping its scale; its children are the host's.
#[derive(Component, Clone, Copy, Debug, PartialEq)]
#[require(Transform, Visibility)]
pub struct GeoAnchor {
    pub lat: f64,
    pub lon: f64,
    pub height: f64,
}

/// Every anchor against this frame's origin. Runs after the camera is placed.
pub(crate) fn place(frame: Res<WorldFrame>, mut anchors: Query<(&GeoAnchor, &mut Transform)>) {
    let rotation = frame.rotation();
    for (anchor, mut transform) in &mut anchors {
        let placed = Transform {
            translation: frame
                .world(geo::ecef(anchor.lat, anchor.lon, anchor.height))
                .as_vec3(),
            rotation: (rotation * geo::anchor_to_ecef(anchor.lat, anchor.lon))
                .as_quat()
                .normalize(),
            scale: transform.scale,
        };
        transform.set_if_neq(placed);
    }
}
