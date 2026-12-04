//! The scene the page's query names: entities a driver feeds through the app origin's
//! WebSocket (`/scenes/{name}`, which the page opens and queues in `window.earthScene`),
//! drawn where their poses put them. Earth knows only entities: a model or a shape, a pose
//! relative to the Earth or to another entity, a label and props it passes to scripts
//! unread. A shape is drawn by `shapes` and has no pose: its point is its first position, on
//! the surface the globe finds beneath it when it is on the ground.
//!
//! Each entity is shown behind the newest pose it holds, between the two around that
//! moment, on the page's real clock, by as much as its poses lately arrive late (see
//! `timing`). Every entity's pose is resolved to ECEF in `f64` each frame before the
//! camera's script runs, and its model placed against the floating origin after the
//! camera is, so a camera that rides an entity and the entity's model agree. A model's glTF
//! cameras are its mounts; the globe keeps their place and field of view and removes the
//! cameras. A model's meshes take copies of their materials that stay out of the depth
//! prepass, the base colour multiplied by the tint when the entity has one. The light the
//! scene adds reaches only models: Google's tiles are unlit.
use std::collections::{BTreeMap, HashMap, VecDeque};

use bevy::{
    gltf::GltfAssetLabel,
    light::{DirectionalLight, GlobalAmbientLight},
    math::{DMat4, DQuat, DVec3},
    pbr::{ExtendedMaterial, MaterialExtension},
    prelude::*,
    render::render_resource::AsBindGroup,
    world_serialization::WorldAssetRoot,
};
use bevy_3d_tiles::Tiles3dCamera;
use earth_scene::{Entity as Described, EntityId, Message, Place};
use wasm_bindgen::JsCast as _;

use crate::{
    attitude,
    cameras::{Mount, Seen},
    geo,
    shape_mesh::ShapePoint,
    shapes::ShapeAssets,
    timing::Timing,
};

/// The most poses an entity keeps, and the oldest, seconds behind its newest.
const KEPT_POSES: usize = 64;
const KEPT_S: f64 = 5.0;
/// The sun the models see: degrees above the horizon, and from where, clockwise from north.
const SUN_ELEVATION_DEG: f64 = 50.0;
const SUN_AZIMUTH_DEG: f64 = 135.0;

/// The world the GPU draws: ECEF composed against the floating origin, as the camera
/// placed it this frame.
#[derive(Resource, Clone, Copy)]
pub struct WorldFrame {
    pub world_from_ecef: DMat4,
    /// The ECEF point the origin stands on.
    pub origin: DVec3,
}

/// One pose as kept: at the Earth's level, in ECEF, the rotation from the entity's axes to
/// ECEF; for a child, in its parent's frame.
#[derive(Clone, Copy)]
struct Sample {
    t: f64,
    pos: DVec3,
    rot: DQuat,
}

/// A shape's drawing: its root, and its point, whose height on the ground the globe finds.
pub struct Drawn {
    pub root: Entity,
    pub point: ShapePoint,
    /// The surface's height found under a ground shape's point, metres above the ellipsoid.
    pub surface: Option<f64>,
}

impl Drawn {
    /// Its point's pose: ECEF, facing north and level.
    fn pose(&self) -> (DVec3, DQuat) {
        let ShapePoint { lat, lon, alt } = self.point;
        let alt = alt.or(self.surface).unwrap_or(0.0);
        (
            geo::ecef(lat, lon, alt),
            attitude::body_to_ecef(lat, lon, 0.0, 0.0, 0.0),
        )
    }
}

/// An entity as the page holds it.
pub struct Tracked {
    pub described: Described,
    samples: VecDeque<Sample>,
    /// When the page shows it, on the driver's clock.
    timing: Timing,
    /// This frame's pose: ECEF, and the rotation from its axes to ECEF.
    pub world: Option<(DVec3, DQuat)>,
    pub mounts: BTreeMap<String, Mount>,
    model: Option<Entity>,
    /// A shape's drawing, for an entity with a shape.
    pub drawn: Option<Drawn>,
}

impl Tracked {
    /// Despawn what draws it.
    fn despawn(&self, commands: &mut Commands) {
        if let Some(model) = self.model {
            commands.entity(model).despawn();
        }
        if let Some(drawn) = &self.drawn {
            commands.entity(drawn.root).despawn();
        }
    }
}

/// The scene: its entities, the selected one, and camera scripts it offered since the
/// camera host last took them.
#[derive(Resource, Default)]
pub struct Scene {
    pub name: Option<String>,
    pub entities: BTreeMap<EntityId, Tracked>,
    pub selected: Option<EntityId>,
    /// The entity under the pointer, which a click there would select.
    pub hovered: Option<EntityId>,
    /// Whether every label that fits shows, not only the selected and hovered entities'.
    pub labels: bool,
    pub offered: Vec<(String, String)>,
}

impl Scene {
    /// The entities placed this frame, as camera scripts see them.
    pub fn seen(&self) -> Vec<Seen> {
        self.entities
            .iter()
            .filter_map(|(id, tracked)| {
                let (pos, rot) = tracked.world?;
                Some(Seen {
                    id: id.as_str().to_owned(),
                    pos,
                    rot,
                    parent: tracked
                        .described
                        .parent
                        .as_ref()
                        .map(|parent| parent.as_str().to_owned()),
                    label: tracked.described.label.clone(),
                    props: tracked.described.props.clone(),
                    mounts: tracked.mounts.clone(),
                })
            })
            .collect()
    }
}

/// The model root of an entity.
#[derive(Component)]
pub struct ModelOf(EntityId);

/// The light the models see.
#[derive(Component)]
pub struct Sun;

pub struct ScenePlugin;

impl Plugin for ScenePlugin {
    fn build(&self, app: &mut App) {
        app.insert_resource(Scene {
            name: scene_name(),
            labels: crate::page::query("labels").as_deref() == Some("1"),
            ..default()
        })
        .insert_resource(GlobalAmbientLight {
            color: Color::WHITE,
            brightness: 600.0,
            ..default()
        })
        .add_systems(Startup, spawn_sun)
        .add_systems(Update, receive.before(resolve_poses))
        // A model's scene is spawned after `Update`: its cameras go and its materials are
        // tinted before anything renders.
        .init_resource::<ModelMaterials>()
        .add_plugins(MaterialPlugin::<ModelMaterial>::default())
        .add_systems(PostUpdate, (mounts, model_materials));
    }
}

/// The scene the page's query names, which the page joins.
fn scene_name() -> Option<String> {
    let search = web_sys::window()?.location().search().ok()?;
    let params = web_sys::UrlSearchParams::new_with_str(&search).ok()?;
    params
        .get("scene")
        .filter(|name| earth_scene::SceneName::parse(name.as_str()).is_ok())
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

/// The messages the page's WebSocket queued since the last frame, oldest first. `reset`
/// says the page joined again, and the scene starts over from what it hears next.
fn take_messages() -> Vec<String> {
    let Some(window) = web_sys::window() else {
        return Vec::new();
    };
    let Ok(queue) = js_sys::Reflect::get(&window, &"earthScene".into()) else {
        return Vec::new();
    };
    let Ok(queue) = queue.dyn_into::<js_sys::Array>() else {
        return Vec::new();
    };
    let messages = queue.iter().filter_map(|value| value.as_string()).collect();
    queue.set_length(0);
    messages
}

fn receive(
    mut scene: ResMut<Scene>,
    mut commands: Commands,
    assets: Res<AssetServer>,
    mut shapes: ShapeAssets,
    time: Res<Time<Real>>,
) {
    let now = time.elapsed_secs_f64();
    for text in take_messages() {
        if text == "reset" {
            for tracked in std::mem::take(&mut scene.entities).into_values() {
                tracked.despawn(&mut commands);
            }
            scene.selected = None;
            continue;
        }
        let message = match Message::parse(&text) {
            Ok(message) => message,
            Err(error) => {
                web_sys::console::warn_1(&format!("a scene message was not read: {error}").into());
                continue;
            }
        };
        match message {
            Message::Entity(described) => {
                describe(&mut scene, &mut commands, &assets, &mut shapes, described);
            }
            Message::Pose(pose) => {
                let Some(tracked) = scene.entities.get_mut(&pose.id) else {
                    continue;
                };
                let Ok(place) = pose.place() else {
                    continue;
                };
                let sample = match place {
                    Place::Earth { lat, lon, alt } => Sample {
                        t: pose.t,
                        pos: geo::ecef(lat, lon, alt),
                        rot: attitude::body_to_ecef(lat, lon, pose.heading, pose.pitch, pose.roll),
                    },
                    Place::Parent { x, y, z } => Sample {
                        t: pose.t,
                        pos: DVec3::new(x, y, z),
                        rot: attitude::child_to_parent(pose.heading, pose.pitch, pose.roll),
                    },
                };
                // A driver that joined again starts its clock over: start the entity over.
                if tracked.samples.back().is_some_and(|last| sample.t < last.t) {
                    tracked.samples.clear();
                    tracked.timing = Timing::default();
                }
                tracked.timing.arrived(sample.t, now);
                tracked.samples.push_back(sample);
                while tracked.samples.len() > KEPT_POSES
                    || tracked
                        .samples
                        .front()
                        .is_some_and(|first| sample.t - first.t > KEPT_S)
                {
                    tracked.samples.pop_front();
                }
            }
            Message::Remove(remove) => {
                let mut gone = vec![remove.id];
                let mut index = 0;
                while index < gone.len() {
                    let parent = gone[index].clone();
                    gone.extend(
                        scene
                            .entities
                            .iter()
                            .filter(|(_, tracked)| {
                                tracked.described.parent.as_ref() == Some(&parent)
                            })
                            .map(|(id, _)| id.clone()),
                    );
                    index += 1;
                }
                for id in gone {
                    if let Some(tracked) = scene.entities.remove(&id) {
                        tracked.despawn(&mut commands);
                    }
                    if scene.selected.as_ref() == Some(&id) {
                        scene.selected = None;
                    }
                }
            }
            Message::Camera(camera) => scene
                .offered
                .push((camera.name.as_str().to_owned(), camera.script)),
            Message::Error(refusal) => {
                web_sys::console::warn_1(&format!("the scene refused: {}", refusal.detail).into());
            }
        }
    }
}

/// An entity's description: a new model is loaded from the app origin's Lore route, and a
/// new shape or tint draws its shape again.
fn describe(
    scene: &mut Scene,
    commands: &mut Commands,
    assets: &AssetServer,
    shapes: &mut ShapeAssets,
    described: Described,
) {
    let id = described.id.clone();
    let tracked = scene.entities.entry(id.clone()).or_insert_with(|| Tracked {
        described: described.clone(),
        samples: VecDeque::new(),
        timing: Timing::default(),
        world: None,
        mounts: BTreeMap::new(),
        model: None,
        drawn: None,
    });
    let redraw = tracked.drawn.is_none()
        || tracked.described.shape != described.shape
        || tracked.described.tint != described.tint;
    if redraw {
        if let Some(drawn) = tracked.drawn.take() {
            commands.entity(drawn.root).despawn();
        }
        if let Some(shape) = &described.shape {
            match crate::shapes::spawn(commands, shapes, shape, described.tint) {
                Ok((root, point)) => {
                    tracked.drawn = Some(Drawn {
                        root,
                        point,
                        surface: None,
                    });
                }
                Err(error) => web_sys::console::warn_1(
                    &format!("the shape of `{id}` is not drawn: {error:?}").into(),
                ),
            }
        }
    }
    // A new tint takes a new instance, whose materials are tinted as they arrive.
    let changed = tracked.model.is_none()
        || tracked.described.model != described.model
        || tracked.described.tint != described.tint;
    if tracked.described.parent != described.parent {
        tracked.samples.clear();
        tracked.timing = Timing::default();
    }
    tracked.described = described;
    if !changed {
        return;
    }
    if let Some(model) = tracked.model.take() {
        commands.entity(model).despawn();
    }
    tracked.mounts.clear();
    if let Some(model) = &tracked.described.model {
        let path = format!("origin://{}", model.origin_path().trim_start_matches('/'));
        let root = commands
            .spawn((
                WorldAssetRoot(assets.load(GltfAssetLabel::Scene(0).from_asset(path))),
                Transform::default(),
                Visibility::Hidden,
                ModelOf(id),
            ))
            .id();
        tracked.model = Some(root);
    }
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

/// A model's material: its own, kept out of the depth prepass, so the shapes painted on the
/// ground read the tiles' surface alone and never paint a model.
pub type ModelMaterial = ExtendedMaterial<StandardMaterial, OutOfPrepass>;

/// The extension that keeps a material out of the depth prepass, and changes nothing else.
#[derive(Asset, AsBindGroup, TypePath, Clone, Default)]
pub struct OutOfPrepass {}

impl MaterialExtension for OutOfPrepass {
    fn enable_prepass() -> bool {
        false
    }
}

/// The model materials made so far: one per material of a file and tint, so instances of
/// one file and tint share theirs.
#[derive(Resource, Default)]
struct ModelMaterials(HashMap<MadeFrom, Handle<ModelMaterial>>);

/// What a model material is made from: a file's material and an entity's tint.
type MadeFrom = (AssetId<StandardMaterial>, Option<[u8; 3]>);

/// Each mesh of a model takes its model material: a copy of its own, the base colour
/// multiplied by its entity's tint in linear light when it has one.
#[allow(clippy::type_complexity)]
fn model_materials(
    added: Query<
        (Entity, &MeshMaterial3d<StandardMaterial>),
        Added<MeshMaterial3d<StandardMaterial>>,
    >,
    (parents, models): (Query<&ChildOf>, Query<&ModelOf>),
    scene: Res<Scene>,
    standard: Res<Assets<StandardMaterial>>,
    mut made: ResMut<ModelMaterials>,
    mut materials: ResMut<Assets<ModelMaterial>>,
    mut commands: Commands,
) {
    for (mesh, material) in &added {
        let Some(id) = owner(mesh, &parents, &models) else {
            continue;
        };
        let tint = scene
            .entities
            .get(&id)
            .and_then(|tracked| tracked.described.tint);
        let key = (material.0.id(), tint.map(earth_scene::Tint::rgb));
        let handle = match made.0.get(&key) {
            Some(handle) => handle.clone(),
            None => {
                let Some(mut base) = standard.get(&material.0).cloned() else {
                    continue;
                };
                if let Some(tint) = tint {
                    let [r, g, b] = tint.rgb();
                    let by = Color::srgb_u8(r, g, b).to_linear();
                    let colour = base.base_color.to_linear();
                    base.base_color = Color::LinearRgba(LinearRgba::new(
                        colour.red * by.red,
                        colour.green * by.green,
                        colour.blue * by.blue,
                        colour.alpha,
                    ));
                }
                let handle = materials.add(ModelMaterial {
                    base,
                    extension: OutOfPrepass {},
                });
                made.0.insert(key, handle.clone());
                handle
            }
        };
        commands
            .entity(mesh)
            .remove::<MeshMaterial3d<StandardMaterial>>()
            .insert(MeshMaterial3d(handle));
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
        commands
            .entity(camera)
            .remove::<(Camera3d, Camera, Projection)>();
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
        let Some(owner) = owner else {
            continue;
        };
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

/// Every entity's pose this frame, resolved to ECEF: before the camera's script runs, which
/// reads it.
pub fn resolve_poses(mut scene: ResMut<Scene>, time: Res<Time<Real>>) {
    let now = time.elapsed_secs_f64();
    // Each entity's own pose at its display time, in its parent's frame.
    let own: BTreeMap<EntityId, Option<(DVec3, DQuat)>> = scene
        .entities
        .iter_mut()
        .map(|(id, tracked)| {
            if let Some(drawn) = &tracked.drawn {
                return (id.clone(), Some(drawn.pose()));
            }
            let at = tracked.timing.shown(now);
            (id.clone(), at.and_then(|at| shown(tracked, at)))
        })
        .collect();
    let mut world: BTreeMap<EntityId, Option<(DVec3, DQuat)>> = BTreeMap::new();
    let ids: Vec<EntityId> = scene.entities.keys().cloned().collect();
    for id in &ids {
        resolve(id, &scene.entities, &own, &mut world, 0);
    }
    for (id, tracked) in scene.entities.iter_mut() {
        tracked.world = world.get(id).copied().flatten();
    }
}

/// Every model placed at its entity's pose this frame against the floating origin, and the
/// sun turned for the origin's sky. Runs after the camera is placed.
pub fn place(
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

/// An entity's pose at its display time, in its parent's frame: between the two poses
/// around it, or the nearest when none brackets it.
fn shown(tracked: &Tracked, at: f64) -> Option<(DVec3, DQuat)> {
    let samples = &tracked.samples;
    let after = samples.iter().position(|sample| sample.t >= at);
    let sample = match after {
        None => *samples.back()?,
        Some(0) => samples[0],
        Some(index) => {
            let (a, b) = (samples[index - 1], samples[index]);
            let s = ((at - a.t) / (b.t - a.t).max(1e-9)).clamp(0.0, 1.0);
            Sample {
                t: at,
                pos: a.pos.lerp(b.pos, s),
                rot: a.rot.slerp(b.rot, s),
            }
        }
    };
    Some((sample.pos, sample.rot))
}

/// An entity's ECEF pose: its own at the Earth's level, or its parent's composed with its
/// own. A chain deeper than the scene could hold resolves to nothing.
fn resolve(
    id: &EntityId,
    entities: &BTreeMap<EntityId, Tracked>,
    own: &BTreeMap<EntityId, Option<(DVec3, DQuat)>>,
    world: &mut BTreeMap<EntityId, Option<(DVec3, DQuat)>>,
    depth: usize,
) -> Option<(DVec3, DQuat)> {
    if let Some(known) = world.get(id) {
        return *known;
    }
    let pose = (|| {
        if depth > earth_scene::MAX_ENTITIES {
            return None;
        }
        let (pos, rot) = (*own.get(id)?)?;
        match &entities.get(id)?.described.parent {
            None => Some((pos, rot)),
            Some(parent) => {
                let (parent_pos, parent_rot) = resolve(parent, entities, own, world, depth + 1)?;
                Some((
                    parent_pos + parent_rot * pos,
                    (parent_rot * rot).normalize(),
                ))
            }
        }
    })();
    world.insert(id.clone(), pose);
    pose
}
