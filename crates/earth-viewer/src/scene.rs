//! The scene's entities drawn: what [`SceneInput`] brings, from the page's WebSocket or a
//! host in memory, goes through the scene's state (`entities`), and here becomes models and
//! shapes. Earth knows only entities: a model or a shape, a pose relative to the Earth or to
//! another entity, a label and props it passes to scripts unread. A shape is drawn by
//! `shapes` and has no pose: its point is its first position, on the surface the globe finds
//! beneath it when it is on the ground.
//!
//! Every entity's pose is resolved to ECEF in `f64` each frame before the camera's script
//! runs, and its model placed against the floating origin after the camera is, so a camera
//! that rides an entity and the entity's model agree. A model's glTF cameras are its mounts;
//! the globe keeps their place and field of view and removes the cameras. A tinted entity's
//! model meshes take copies of their materials, the base colour multiplied by the tint. The
//! light the scene adds reaches only
//! models and a host's meshes: Google's tiles are unlit.
use std::collections::HashMap;

use bevy::{
    gltf::GltfAssetLabel,
    light::{DirectionalLight, GlobalAmbientLight, NotShadowReceiver},
    math::DQuat,
    prelude::*,
    world_serialization::WorldAssetRoot,
};
use bevy_3d_tiles::Tiles3dCamera;
use earth_scene::EntityId;

use crate::{
    anchor::WorldFrame,
    cameras::Mount,
    entities::{Applied, Scene, SceneClock, SceneInput},
    geo,
    globe::{EarthSet, MODELS},
    shapes::ShapeAssets,
    simulation_shadows::SimulationShadows,
    timing::page_now,
};

/// The sun the models see: degrees above the horizon, and from where, clockwise from north.
const SUN_ELEVATION_DEG: f64 = 50.0;
const SUN_AZIMUTH_DEG: f64 = 135.0;

/// The model root of an entity.
#[derive(Component)]
pub struct ModelOf(EntityId);

/// The light the models see.
#[derive(Component)]
pub struct Sun;

pub struct ScenePlugin;

impl Plugin for ScenePlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<Scene>()
            .init_resource::<SceneClock>()
            .add_message::<SceneInput>()
            .insert_resource(GlobalAmbientLight {
                color: Color::WHITE,
                brightness: 600.0,
                ..default()
            })
            .add_systems(Startup, spawn_sun)
            .add_systems(
                Update,
                (receive, resolve_poses).chain().in_set(EarthSet::Scene),
            )
            .add_systems(Update, place.in_set(EarthSet::Anchors))
            // A model's scene is spawned after `Update`: its cameras go and its materials are
            // tinted before anything renders.
            .init_resource::<TintedMaterials>()
            .add_systems(PostUpdate, (mounts, model_materials));
    }
}

fn spawn_sun(mut commands: Commands) {
    commands.spawn((
        DirectionalLight {
            illuminance: 9_000.0,
            shadow_maps_enabled: false,
            ..default()
        },
        Transform::default(),
        Sun,
    ));
}

/// The scene's input this frame, in the order it was written: what left or changed is
/// despawned, and an entity whose description changed is drawn with what it lacks.
fn receive(
    mut inputs: MessageReader<SceneInput>,
    mut scene: ResMut<Scene>,
    mut clock: ResMut<SceneClock>,
    mut commands: Commands,
    assets: Res<AssetServer>,
    mut shapes: ShapeAssets,
    time: Res<Time<Real>>,
) {
    let now = page_now(&time);
    let mut applied = Applied::default();
    let mut at = *clock;
    for input in inputs.read() {
        scene.take(input.clone(), now, &mut at, &mut applied);
    }
    clock.set_if_neq(at);
    for gone in applied.despawn {
        commands.entity(gone).despawn();
    }
    for warning in applied.warnings {
        warn!("{warning}");
    }
    for id in applied.describe {
        let Some(tracked) = scene.entities.get_mut(&id) else {
            continue;
        };
        if tracked.drawn.is_none()
            && let Some(shape) = &tracked.described.shape
        {
            match crate::shapes::spawn(&mut commands, &mut shapes, shape, tracked.described.tint) {
                Ok((root, point)) => {
                    tracked.drawn = Some(crate::entities::Drawn {
                        root,
                        point,
                        surface: None,
                    });
                }
                Err(error) => warn!("the shape of `{id}` is not drawn: {error:?}"),
            }
        }
        if tracked.model.is_none()
            && let Some(model) = &tracked.described.model
        {
            let path = format!("{MODELS}://{}", model.origin_path().trim_start_matches('/'));
            let root = commands
                .spawn((
                    WorldAssetRoot(assets.load(GltfAssetLabel::Scene(0).from_asset(path))),
                    Transform::default(),
                    Visibility::Hidden,
                    ModelOf(id.clone()),
                ))
                .id();
            tracked.model = Some(root);
        }
    }
}

/// Every entity's pose this frame, resolved to ECEF: before the camera's script runs, which
/// reads it.
fn resolve_poses(mut scene: ResMut<Scene>, clock: Res<SceneClock>, time: Res<Time<Real>>) {
    scene.resolve(page_now(&time), *clock);
}

/// The entity whose model `node` is part of.
fn owner(
    mut node: Entity,
    parents: &Query<&ChildOf>,
    models: &Query<&ModelOf>,
) -> Option<EntityId> {
    loop {
        if let Ok(model) = models.get(node) {
            return Some(model.0.clone());
        }
        node = parents.get(node).ok()?.parent();
    }
}

/// The tinted materials made so far: one per material of a file and tint, so instances of
/// one file and tint share theirs.
#[derive(Resource, Default)]
struct TintedMaterials(HashMap<(AssetId<StandardMaterial>, [u8; 3]), Handle<StandardMaterial>>);

/// A model's mesh that has its entity's tint, or has none to take.
#[derive(Component)]
struct Tinted;

/// Each mesh of a tinted entity's model takes a copy of its material, the base colour
/// multiplied by the tint in linear light; a mesh without one keeps its own.
#[allow(clippy::type_complexity)]
fn model_materials(
    added: Query<(Entity, &MeshMaterial3d<StandardMaterial>), Without<Tinted>>,
    (parents, models): (Query<&ChildOf>, Query<&ModelOf>),
    scene: Res<Scene>,
    simulation: Option<Res<SimulationShadows>>,
    mut made: ResMut<TintedMaterials>,
    mut materials: ResMut<Assets<StandardMaterial>>,
    mut commands: Commands,
) {
    for (mesh, material) in &added {
        let Some(id) = owner(mesh, &parents, &models) else {
            continue;
        };
        if simulation.is_some() {
            commands.entity(mesh).insert(NotShadowReceiver);
        }
        let Some(tint) = scene
            .entities
            .get(&id)
            .and_then(|tracked| tracked.described.tint)
        else {
            commands.entity(mesh).insert(Tinted);
            continue;
        };
        let key = (material.0.id(), tint.rgb());
        let handle = match made.0.get(&key) {
            Some(handle) => handle.clone(),
            None => {
                let Some(mut base) = materials.get(&material.0).cloned() else {
                    continue;
                };
                let [r, g, b] = tint.rgb();
                let by = Color::srgb_u8(r, g, b).to_linear();
                let colour = base.base_color.to_linear();
                base.base_color = Color::LinearRgba(LinearRgba::new(
                    colour.red * by.red,
                    colour.green * by.green,
                    colour.blue * by.blue,
                    colour.alpha,
                ));
                let handle = materials.add(base);
                made.0.insert(key, handle.clone());
                handle
            }
        };
        commands
            .entity(mesh)
            .insert((MeshMaterial3d(handle), Tinted));
    }
}

/// A model's glTF cameras are its mounts: keep each one's place in the model and its field
/// of view, and take its camera away so that only the globe's renders.
#[allow(clippy::type_complexity)]
fn mounts(
    added: Query<(Entity, &Name, &Projection), (Added<Camera>, Without<Tiles3dCamera>)>,
    parents: Query<&ChildOf>,
    transforms: Query<&Transform>,
    models: Query<&ModelOf>,
    mut scene: ResMut<Scene>,
    mut commands: Commands,
) {
    for (camera, name, projection) in &added {
        // The camera's place in the model: its transforms up to the model's root.
        let mut affine = transforms
            .get(camera)
            .map(|t| t.compute_affine())
            .unwrap_or_default();
        let mut node = camera;
        let owner = loop {
            let Ok(child_of) = parents.get(node) else {
                break None;
            };
            node = child_of.parent();
            if let Ok(model) = models.get(node) {
                break Some(model.0.clone());
            }
            if let Ok(transform) = transforms.get(node) {
                affine = transform.compute_affine() * affine;
            }
        };
        // A camera outside every model, such as a host's own, is left alone.
        let Some(owner) = owner else {
            continue;
        };
        commands
            .entity(camera)
            .remove::<(Camera3d, Camera, Projection)>();
        let (_, rotation, translation) = affine.to_scale_rotation_translation();
        let fov_deg = match projection {
            Projection::Perspective(perspective) => f64::from(perspective.fov.to_degrees()),
            _ => 60.0,
        };
        if let Some(tracked) = scene.entities.get_mut(&owner) {
            tracked.mounts.insert(
                name.as_str().to_owned(),
                Mount {
                    offset: translation.as_dvec3(),
                    rot: rotation.as_dquat(),
                    fov_deg,
                },
            );
        }
    }
}

/// Every model placed at its entity's pose this frame against the floating origin, and the
/// sun turned for the origin's sky. Runs after the camera is placed.
pub(crate) fn place(
    scene: Res<Scene>,
    frame: Res<WorldFrame>,
    mut models: Query<(&mut Transform, &mut Visibility), With<ModelOf>>,
    mut sun: Single<&mut Transform, (With<Sun>, Without<ModelOf>)>,
) {
    let world_rotation = DQuat::from_mat4(&frame.world_from_ecef);
    for tracked in scene.entities.values() {
        let (Some(model), Some((pos, rot))) = (tracked.model, tracked.world) else {
            continue;
        };
        if let Ok((mut transform, mut visibility)) = models.get_mut(model) {
            transform.translation = frame.world_from_ecef.transform_point3(pos).as_vec3();
            transform.rotation = (world_rotation * rot).as_quat().normalize();
            *visibility = Visibility::Inherited;
        }
    }
    let (lat, lon, _) = geo::geodetic(frame.origin);
    let (east, north, up) = geo::enu(lat, lon);
    let (sin_az, cos_az) = SUN_AZIMUTH_DEG.to_radians().sin_cos();
    let (sin_el, cos_el) = SUN_ELEVATION_DEG.to_radians().sin_cos();
    let toward_sun = (east * sin_az + north * cos_az) * cos_el + up * sin_el;
    let toward = (world_rotation * toward_sun).as_vec3();
    sun.rotation = Transform::IDENTITY.looking_to(-toward, Vec3::Y).rotation;
}
