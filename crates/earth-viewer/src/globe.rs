//! The globe: Google's tileset through a forwarder, a camera in `f64` ECEF over a floating
//! origin, CesiumJS's mouse controls with keys and gliding zooms, a sky behind the tiles, and
//! the camera scripts. What a host configures and reads is here: [`EarthSources`],
//! [`EarthPlugin`], [`EarthSet`], [`EarthInput`], [`CameraRequest`], [`ActiveCamera`] and
//! [`EarthStatus`]. The page around Earth's own canvas is `shell`'s.
use std::time::Duration;

use bevy::{
    anti_alias::fxaa::Fxaa,
    asset::io::{AssetSourceBuilder, wasm::HttpWasmAssetReader},
    camera::{
        primitives::{Aabb, Frustum},
        visibility::RenderLayers,
    },
    core_pipeline::tonemapping::{DebandDither, Tonemapping},
    input::mouse::{MouseScrollUnit, MouseWheel},
    math::{DMat4, DVec3},
    prelude::*,
    render::view::Msaa,
    window::PrimaryWindow,
};
use bevy_3d_tiles::{
    EcefOrigin, P3dtParams, TilePickMesh, Tiles3dAttach, Tiles3dCamera, Tiles3dConfig,
    Tiles3dPlugin, Tiles3dSet, Tiles3dSets, geodesy,
};

use crate::{
    anchor::{self, WorldFrame},
    camera::{AddressView, Look, Pose, View, ease},
    cameras::{CameraHost, Choice, Input},
    entities::Scene,
    geo,
    input::{ControlCapture, EarthInput},
    scene::ScenePlugin,
    shapes::ShapesPlugin,
    simulation::{SimulationView, simulation_viewport},
    sky::{SkyPlugin, SkyView},
    surface::{self, SurfacePlugin},
};

/// The asset source models load from: `EarthSources::models`.
pub(crate) const MODELS: &str = "earth-models";
/// The camera's vertical field of view.
pub(crate) const FOV_DEG: f64 = 60.0;
/// How far the floating origin may lag the ground under the camera before it moves:
/// this, or a twentieth of the height, whichever is more.
const REBASE_M: f64 = 2_000.0;
/// One wheel notch zooms by this share of the distance to the point under the pointer.
const ZOOM_PER_NOTCH: f64 = 0.15;
/// Pixels of a vertical right drag per wheel notch.
const ZOOM_DRAG_PX: f64 = 60.0;
/// A wheel notch's zoom is spread over frames: the share left after `t` seconds is
/// `exp(-t / ZOOM_GLIDE_S)`.
const ZOOM_GLIDE_S: f64 = 0.07;
/// A double-click's zoom in notches: about half the distance to the point.
const DOUBLE_CLICK_NOTCHES: f64 = 4.6;
/// Two presses this close in time and place are a double-click.
const DOUBLE_CLICK_S: f64 = 0.35;
const DOUBLE_CLICK_PX: f32 = 6.0;
/// Keys: notches a second for + and −, radians a second for Q and E, and the ground
/// covered a second by the arrows, as a share of the camera's height.
const KEY_ZOOM_NOTCHES_PER_S: f64 = 5.0;
const KEY_TURN_PER_S: f64 = 1.0;
const KEY_PAN_HEIGHTS_PER_S: f64 = 0.9;
/// Radians per pixel of a tilt and of a look.
const TILT_PER_PX: f64 = 0.005;
const LOOK_PER_PX: f64 = 0.002;
/// How often the opening view's point and the points of shapes on the ground look for the
/// surface beneath them.
pub(crate) const SURFACE_EVERY_S: f32 = 0.25;
/// Where a vertical pick for the surface starts, metres above the ellipsoid.
const SURFACE_FROM_M: f64 = 12_000.0;
/// A tile refines while its geometric error covers more than this on screen, in CSS
/// pixels: CesiumJS's default.
const DETAIL_CSS_PX: f64 = 16.0;

pub(crate) type PickTiles<'w, 's> = Query<
    'w,
    's,
    (
        &'static TilePickMesh,
        &'static GlobalTransform,
        Option<&'static Aabb>,
        &'static InheritedVisibility,
    ),
>;

/// Where the globe's tiles and models come from: added before `DefaultPlugins`, whose asset
/// plugin needs the models' source registered before it.
#[derive(Resource, Clone, Debug, PartialEq, Eq)]
pub struct EarthSources {
    /// Where `v1/3dtiles/root.json` and the tileset's absolute paths resolve: a forwarder
    /// that adds the key, such as `https://earth.example/tiles`.
    pub tiles: String,
    /// Where `models/{url}/model.glb` resolves, such as `https://earth.example`.
    pub models: String,
}

impl EarthSources {
    pub fn new(tiles: impl Into<String>, models: impl Into<String>) -> Self {
        let trimmed = |url: String| url.trim_end_matches('/').to_owned();
        Self {
            tiles: trimmed(tiles.into()),
            models: trimmed(models.into()),
        }
    }

    /// The page's own origin: its `/tiles` forwarder and its `/models/` route.
    pub fn this_origin() -> Self {
        let origin = web_sys::window()
            .and_then(|window| window.location().origin().ok())
            .unwrap_or_default();
        Self::new(format!("{origin}/tiles"), origin)
    }
}

impl Plugin for EarthSources {
    fn build(&self, app: &mut App) {
        let models = self.models.clone();
        app.register_asset_source(
            MODELS,
            AssetSourceBuilder::new(move || Box::new(HttpWasmAssetReader::new(models.clone()))),
        )
        .insert_resource(self.clone());
    }
}

/// The globe in the host's app: added after `DefaultPlugins`, with the view it opens on.
pub struct EarthPlugin {
    pub view: View,
}

/// Earth's work in `Update`, in this order, before the tile crate's.
#[derive(SystemSet, Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum EarthSet {
    /// The free camera's controls.
    Controls,
    /// The scene's input taken and every entity's pose resolved for this frame.
    Scene,
    /// The camera script, and the camera placed over the floating origin.
    Camera,
    /// Anchors, models and shapes placed against this frame's origin.
    Anchors,
}

/// The globe's camera, which renders the window. Earth has a second `Camera3d`, the surface
/// view, which draws the tiles into a texture: a host finds the globe's camera by this.
#[derive(Component, Debug, Clone, Copy)]
pub struct EarthCamera;

/// A camera to start, or the free camera.
#[derive(Message, Debug, Clone, PartialEq, Eq)]
pub enum CameraRequest {
    Free,
    Start(Choice),
}

/// The camera script running, if any: none is the free camera.
#[derive(Resource, Debug, Clone, Default, PartialEq, Eq)]
pub struct ActiveCamera(pub Option<Choice>);

/// The globe's state: its tiles' root requested, its session opened, the first tiles on
/// screen, or the root not opened.
#[derive(Resource, Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum EarthStatus {
    #[default]
    Started,
    Opening,
    Streaming,
    Ready,
    Failed,
}

/// How long a tile that leaves the view keeps its decoded meshes and textures, in the
/// time the page draws: turning back within it costs neither a fetch nor a decode.
const TILE_GRACE: Duration = Duration::from_secs(300);

/// The most tiles the globe keeps; past it the least recently wanted go first.
const RESIDENT_TILES: usize = 1024;

/// The crate's streaming settings with the globe's tile cache.
fn tiles_config() -> Tiles3dConfig {
    Tiles3dConfig {
        grace: TILE_GRACE,
        max_resident_tiles: RESIDENT_TILES,
        ..Tiles3dConfig::default()
    }
}

impl Plugin for EarthPlugin {
    fn build(&self, app: &mut App) {
        assert!(
            app.world().contains_resource::<EarthSources>(),
            "add EarthSources before DefaultPlugins, and EarthPlugin after them"
        );
        let globe = Globe::new(self.view);
        let frame = WorldFrame {
            world_from_ecef: globe.world_from_ecef,
            origin: globe.origin,
        };
        app.insert_resource(tiles_config())
            .add_plugins((
                Tiles3dPlugin,
                SkyPlugin,
                SurfacePlugin,
                ScenePlugin,
                ShapesPlugin,
            ))
            .insert_resource(globe)
            .insert_resource(frame)
            .insert_resource(CameraHost::default())
            .init_resource::<EarthInput>()
            .init_resource::<ControlCapture>()
            .init_resource::<ActiveCamera>()
            .init_resource::<EarthStatus>()
            .add_message::<CameraRequest>()
            // The camera is placed before the crate places and selects tiles in the same
            // frame: see `place_camera`. The scene's entities are resolved for this frame
            // before the camera's script reads them, and placed against the same origin.
            .configure_sets(
                Update,
                (
                    EarthSet::Controls,
                    EarthSet::Scene,
                    EarthSet::Camera,
                    EarthSet::Anchors,
                )
                    .chain()
                    .before(Tiles3dSet::Receive),
            )
            .add_systems(Startup, setup)
            .add_systems(Update, control.in_set(EarthSet::Controls))
            .add_systems(
                Update,
                (
                    drive_camera,
                    settle_on_surface,
                    place_camera,
                    surface::follow,
                )
                    .chain()
                    .in_set(EarthSet::Camera),
            )
            .add_systems(
                Update,
                (anchor::place, crate::shapes::place).in_set(EarthSet::Anchors),
            )
            .add_systems(Update, track_status.after(Tiles3dSet::Drive));
    }
}

/// The camera's pose, the floating origin, the input in progress and the opening view.
#[derive(Resource)]
pub(crate) struct Globe {
    pub(crate) pose: Pose,
    /// Whether the person has taken over automatic framing for this page.
    pub(crate) manually_positioned: bool,
    pub(crate) world_from_ecef: DMat4,
    /// The ECEF point the origin stands on.
    pub(crate) origin: DVec3,
    drag: Option<Drag>,
    pointer: Option<Vec2>,
    /// The opening view until the person first moves: its point goes on the surface found
    /// beneath it.
    pub(crate) opening: Option<Opening>,
    /// A wheel or double-click zoom still gliding: where to, and the notches left.
    pub(crate) zoom: Option<(ZoomTarget, f64)>,
    /// A turn or a flight the page began.
    pub(crate) turn: Option<Turn>,
    /// The last left press, for double-clicks: seconds since start and where.
    last_press: Option<(f64, Vec2)>,
    since_surface: f32,
    /// The entity the tileset is attached to.
    tileset: Option<Entity>,
    /// The camera's vertical field of view, degrees: the free camera's, or a script's.
    pub(crate) fov_deg: f64,
}

pub(crate) struct Opening {
    pub(crate) view: View,
    pub(crate) roll: Option<f64>,
    /// The surface's height found under the point so far.
    found: Option<f64>,
}

impl Opening {
    pub(crate) fn new(view: View) -> Self {
        Self {
            view,
            roll: None,
            found: None,
        }
    }
}

#[derive(Clone, Copy)]
pub(crate) enum ZoomTarget {
    /// Toward a point of the surface.
    Point(DVec3),
    /// Along a ray that meets no surface, by a share of the height.
    Along(DVec3),
}

/// A turn the page's buttons began, or a flight to a place found.
pub(crate) struct Turn {
    pub(crate) from: Look,
    pub(crate) to: Look,
    pub(crate) elapsed: f32,
    pub(crate) seconds: f32,
    /// A flight's place: its point goes on the surface found beneath it on arrival.
    pub(crate) then: Option<View>,
}

#[derive(Clone, Copy)]
enum Drag {
    /// Left: the globe follows the hand; the grabbed point and its sphere's radius.
    Spin { grabbed: DVec3, radius: f64 },
    /// Right: zoom toward the point grabbed.
    Zoom { target: DVec3 },
    /// Middle or Ctrl + left: turn around the point at the centre of the screen.
    Tilt { pivot: DVec3 },
    /// Shift + left: look around from where the camera is.
    Look,
}

impl Globe {
    pub(crate) fn basemap_id(&self, sets: &Tiles3dSets) -> Option<u64> {
        sets.set_id_for_anchor(self.tileset?)
    }

    fn new(view: View) -> Self {
        let pose = Pose::from_view(view, 0.0);
        let (lat, lon, _) = geo::geodetic(pose.pos);
        Self {
            pose,
            manually_positioned: false,
            world_from_ecef: geodesy::world_from_ecef(lat, lon, 0.0),
            origin: geo::ecef(lat, lon, 0.0),
            drag: None,
            pointer: None,
            opening: Some(Opening::new(view)),
            zoom: None,
            turn: None,
            last_press: None,
            since_surface: SURFACE_EVERY_S,
            tileset: None,
            fov_deg: FOV_DEG,
        }
    }

    fn world_rotation(&self) -> bevy::math::DQuat {
        bevy::math::DQuat::from_mat3(&bevy::math::DMat3::from_mat4(self.world_from_ecef))
    }

    /// The ray through a point of the window, in ECEF.
    pub(crate) fn ray(&self, pointer: Vec2, size: Vec2) -> (DVec3, DVec3) {
        let half = (self.fov_deg.to_radians() / 2.0).tan();
        let aspect = f64::from(size.x / size.y.max(1.0));
        let x = (2.0 * f64::from(pointer.x / size.x.max(1.0)) - 1.0) * half * aspect;
        let y = (1.0 - 2.0 * f64::from(pointer.y / size.y.max(1.0))) * half;
        let dir = (self.pose.rot * DVec3::new(x, y, -1.0)).normalize();
        (self.pose.pos, dir)
    }

    /// Where an ECEF point falls in a window of `size` CSS pixels, if in front of the
    /// camera and on the camera's side of the Earth.
    pub(crate) fn project(&self, point: DVec3, size: Vec2) -> Option<(f32, f32)> {
        // Beyond the horizon: the camera is below the point's tangent plane.
        if (self.pose.pos - point).dot(geo::up(point)) < -1.0 {
            return None;
        }
        let local = self.pose.rot.inverse() * (point - self.pose.pos);
        if local.z >= -1e-6 {
            return None;
        }
        let half = (self.fov_deg.to_radians() / 2.0).tan();
        let aspect = f64::from(size.x / size.y.max(1.0));
        let x = local.x / -local.z / (half * aspect);
        let y = local.y / -local.z / half;
        let at = (
            ((x + 1.0) / 2.0 * f64::from(size.x)) as f32,
            ((1.0 - y) / 2.0 * f64::from(size.y)) as f32,
        );
        let margin = 200.0;
        ((-margin..size.x + margin).contains(&at.0) && (-margin..size.y + margin).contains(&at.1))
            .then_some(at)
    }

    /// The person moved: the opening view and any turn give way.
    pub(crate) fn interrupt(&mut self) {
        self.manually_positioned = true;
        self.opening = None;
        self.turn = None;
    }

    /// Explicitly return to the measured opening view and resume automatic framing.
    pub(crate) fn simulation_overview(&mut self, view: View) {
        self.interrupt();
        self.manually_positioned = false;
        self.drag = None;
        self.zoom = None;
        self.last_press = None;
        self.pose = Pose::from_view(view, 0.0);
        self.fov_deg = FOV_DEG;
    }

    /// Move the origin under the camera when it has strayed: the crate then places every
    /// tile again from its absolute position.
    fn rebase(&mut self) -> bool {
        let (lat, lon, height) = geo::geodetic(self.pose.pos);
        let ground = geo::ecef(lat, lon, 0.0);
        if (ground - self.origin).length() <= REBASE_M.max(height / 20.0) {
            return false;
        }
        self.origin = ground;
        self.world_from_ecef = geodesy::world_from_ecef(lat, lon, 0.0);
        true
    }
}

fn device_pixel_ratio() -> f64 {
    web_sys::window()
        .map(|window| window.device_pixel_ratio())
        .filter(|ratio| ratio.is_finite() && *ratio > 0.0)
        .unwrap_or(1.0)
}

fn setup(
    mut commands: Commands,
    mut globe: ResMut<Globe>,
    sources: Res<EarthSources>,
    mut attach: MessageWriter<Tiles3dAttach>,
) {
    commands.insert_resource(EcefOrigin {
        world_from_ecef: Some(globe.world_from_ecef),
    });
    commands.spawn((
        Camera3d::default(),
        // Google's tiles carry their own light; any tonemapping would shift their colors.
        Tonemapping::None,
        DebandDither::Disabled,
        Projection::Perspective(PerspectiveProjection {
            fov: (FOV_DEG as f32).to_radians(),
            near: 0.5,
            // The selector culls against the frustum, and Bevy's projection is reverse-Z
            // with an infinite far plane, so the whole Earth fits at no depth cost.
            far: 1.0e8,
            ..default()
        }),
        Transform::IDENTITY,
        Tiles3dCamera,
        EarthCamera,
        RenderLayers::default(),
        // Shapes on the ground read the surface view's depth, one sample a pixel: with MSAA
        // their edges break, so FXAA smooths edges.
        Msaa::Off,
        Fxaa::default(),
    ));
    let tileset = commands
        .spawn((Transform::IDENTITY, Visibility::default()))
        .id();
    attach.write(Tiles3dAttach {
        anchor: tileset,
        url: format!("{}/v1/3dtiles/root.json", sources.tiles),
        label: "earth".into(),
        // The crate measures screen-space error in physical pixels.
        sse_threshold_px: Some(DETAIL_CSS_PX * device_pixel_ratio()),
        // The forwarder adds the key; the tileset's absolute paths resolve under its mount.
        p3dt: Some(P3dtParams {
            api_key: None,
            base_url: Some(sources.tiles.clone()),
            daily_request_cap: 0,
        }),
        ..default()
    });
    globe.tileset = Some(tileset);
}

/// The nearest loaded tile a ray meets, in ECEF.
fn pick_tiles(
    globe: &Globe,
    tiles: &PickTiles<'_, '_>,
    origin: DVec3,
    dir: DVec3,
) -> Option<DVec3> {
    let (_, point) = pick_tile_hit(globe, tiles, origin, dir)?;
    Some(
        globe
            .world_from_ecef
            .inverse()
            .transform_point3(point.as_dvec3()),
    )
}

/// The closest tile hit's ray parameter and world-space point. The parameter lets
/// a camera link put the point back on the original f64 ray without f32 position loss.
fn pick_tile_hit(
    globe: &Globe,
    tiles: &PickTiles<'_, '_>,
    origin: DVec3,
    dir: DVec3,
) -> Option<(f64, Vec3)> {
    let world_rotation = globe.world_rotation();
    let world_origin = globe.world_from_ecef.transform_point3(origin).as_vec3();
    let world_dir = (world_rotation * dir).as_vec3();
    let mut nearest: Option<(f32, f32, Vec3)> = None;
    for (mesh, transform, aabb, visible) in tiles.iter() {
        if !visible.get() {
            continue;
        }
        let affine = transform.affine();
        let inverse = affine.inverse();
        let local_origin = inverse.transform_point3(world_origin);
        let local_dir = inverse.transform_vector3(world_dir);
        if let Some(aabb) = aabb {
            let (center, half) = (Vec3::from(aabb.center), Vec3::from(aabb.half_extents));
            let reciprocal = local_dir.recip();
            let t1 = (center - half - local_origin) * reciprocal;
            let t2 = (center + half - local_origin) * reciprocal;
            if t1.max(t2).min_element() < t1.min(t2).max_element().max(0.0) {
                continue;
            }
        }
        if let Some((t, _)) = mesh.raycast(local_origin, local_dir) {
            let hit = affine.transform_point3(local_origin + local_dir * t);
            let distance = hit.distance(world_origin);
            if nearest.is_none_or(|(best, _, _)| distance < best) {
                nearest = Some((distance, t, hit));
            }
        }
    }
    nearest.map(|(_, depth, hit)| (f64::from(depth), hit))
}

/// Address projection uses the true camera centre instead of a pixel-space ray.
pub(crate) fn address_view(globe: &Globe, tiles: &PickTiles<'_, '_>) -> Option<AddressView> {
    let pose = &globe.pose;
    let depth = pick_tile_hit(globe, tiles, pose.pos, pose.forward()).map(|(depth, _)| depth);
    pose.address_view(depth)
}

/// The surface under a ray: the nearest loaded tile it meets, else the ellipsoid.
fn pick(globe: &Globe, tiles: &PickTiles<'_, '_>, origin: DVec3, dir: DVec3) -> Option<DVec3> {
    pick_tiles(globe, tiles, origin, dir)
        .or_else(|| geo::ray_ellipsoid(origin, dir).map(|t| origin + dir * t))
}

/// The surface's height under a point, from the loaded tiles.
pub(crate) fn surface_under(
    globe: &Globe,
    tiles: &PickTiles<'_, '_>,
    lat: f64,
    lon: f64,
) -> Option<f64> {
    let above = geo::ecef(lat, lon, SURFACE_FROM_M);
    pick_tiles(globe, tiles, above, -geo::up(above)).map(|hit| geo::geodetic(hit).2)
}

/// The point at the centre of the screen: the surface there, or on the centre's ray as
/// far away as the camera is high.
pub(crate) fn centre_point(globe: &Globe, tiles: &PickTiles<'_, '_>, size: Vec2) -> (DVec3, bool) {
    let (origin, dir) = globe.ray(size / 2.0, size);
    match pick(globe, tiles, origin, dir) {
        Some(point) => (point, true),
        None => (origin + dir * globe.pose.height().max(1.0), false),
    }
}

/// The free camera's controls, while no script runs. With the host's input off, a drag
/// ends and the wheel and keys are ignored; a zoom or a turn already begun glides on.
#[allow(clippy::too_many_arguments)]
fn control(
    mut globe: ResMut<Globe>,
    window: Single<&Window, With<PrimaryWindow>>,
    buttons: Res<ButtonInput<MouseButton>>,
    keys: Res<ButtonInput<KeyCode>>,
    mut wheel: MessageReader<MouseWheel>,
    time: Res<Time>,
    tiles: PickTiles<'_, '_>,
    host: Res<CameraHost>,
    input: Res<EarthInput>,
    capture: Res<ControlCapture>,
) {
    let size = Vec2::new(window.width(), window.height());
    let dt = f64::from(time.delta_secs());
    let pointer_enabled = capture.allows_pointer(*input);
    let keyboard_enabled = capture.allows_keyboard(*input);
    let pointer = window.cursor_position().filter(|_| pointer_enabled);
    let moved = match (pointer, globe.pointer) {
        (Some(now), Some(before)) => now - before,
        _ => Vec2::ZERO,
    };
    globe.pointer = pointer;
    // While a script runs, the input is its own.
    if host.running() {
        globe.drag = None;
        globe.zoom = None;
        wheel.clear();
        return;
    }
    if !pointer_enabled {
        globe.drag = None;
        globe.last_press = None;
    }
    let key = |codes: &[KeyCode]| keyboard_enabled && keys.any_pressed(codes.iter().copied());
    let shift = key(&[KeyCode::ShiftLeft, KeyCode::ShiftRight]);
    let ctrl = key(&[KeyCode::ControlLeft, KeyCode::ControlRight]);

    let pressed = [MouseButton::Left, MouseButton::Right, MouseButton::Middle]
        .into_iter()
        .find(|button| buttons.just_pressed(*button));
    if let (Some(button), Some(at)) = (pressed, pointer) {
        globe.interrupt();
        globe.zoom = None;
        let (origin, dir) = globe.ray(at, size);
        let now = time.elapsed_secs_f64();
        let double = button == MouseButton::Left
            && !shift
            && !ctrl
            && globe.last_press.is_some_and(|(then, where_)| {
                now - then <= DOUBLE_CLICK_S && where_.distance(at) <= DOUBLE_CLICK_PX
            });
        globe.last_press = (button == MouseButton::Left && !double).then_some((now, at));
        globe.drag = if double {
            globe.zoom = pick(&globe, &tiles, origin, dir)
                .map(|point| (ZoomTarget::Point(point), DOUBLE_CLICK_NOTCHES));
            None
        } else {
            match button {
                MouseButton::Left if shift => Some(Drag::Look),
                MouseButton::Left if !ctrl => {
                    pick(&globe, &tiles, origin, dir).map(|grabbed| Drag::Spin {
                        grabbed,
                        radius: grabbed.length(),
                    })
                }
                MouseButton::Right => {
                    pick(&globe, &tiles, origin, dir).map(|target| Drag::Zoom { target })
                }
                _ => {
                    let (center_origin, center_dir) = globe.ray(size / 2.0, size);
                    pick(&globe, &tiles, center_origin, center_dir)
                        .map(|pivot| Drag::Tilt { pivot })
                }
            }
        };
    }
    if !buttons.any_pressed([MouseButton::Left, MouseButton::Right, MouseButton::Middle]) {
        globe.drag = None;
    }

    let drag = globe.drag;
    match (drag, pointer) {
        (Some(Drag::Spin { grabbed, radius }), Some(at)) => {
            let (origin, dir) = globe.ray(at, size);
            if let Some(t) = geo::ray_sphere(origin, dir, radius) {
                globe.pose.spin(grabbed, origin + dir * t);
            }
        }
        (Some(Drag::Zoom { target }), _) if moved.y != 0.0 => {
            let notches = f64::from(moved.y) / ZOOM_DRAG_PX;
            globe.pose.zoom_toward(target, ZOOM_PER_NOTCH * notches);
        }
        (Some(Drag::Tilt { pivot }), _) if moved != Vec2::ZERO => {
            globe.pose.tilt(
                pivot,
                -f64::from(moved.x) * TILT_PER_PX,
                -f64::from(moved.y) * TILT_PER_PX,
            );
        }
        (Some(Drag::Look), _) if moved != Vec2::ZERO => {
            globe.pose.look(
                -f64::from(moved.x) * LOOK_PER_PX,
                -f64::from(moved.y) * LOOK_PER_PX,
            );
        }
        _ => {}
    }

    // The wheel: notches toward the point under the pointer, glided over a few frames.
    let notches = wheel_notches(&mut wheel, pointer_enabled);
    if notches != 0.0 {
        globe.interrupt();
        let at = pointer.unwrap_or(size / 2.0);
        let (origin, dir) = globe.ray(at, size);
        let target = match pick(&globe, &tiles, origin, dir) {
            Some(point) => ZoomTarget::Point(point),
            None => ZoomTarget::Along(dir),
        };
        let left = globe.zoom.map_or(0.0, |(_, left)| left);
        globe.zoom = Some((target, left + notches));
    }

    // Keys: move over the ground, zoom toward and turn around the centre.
    let ahead = f64::from(i8::from(key(&[KeyCode::ArrowUp, KeyCode::KeyW])))
        - f64::from(i8::from(key(&[KeyCode::ArrowDown, KeyCode::KeyS])));
    let across = f64::from(i8::from(key(&[KeyCode::ArrowRight, KeyCode::KeyD])))
        - f64::from(i8::from(key(&[KeyCode::ArrowLeft, KeyCode::KeyA])));
    let closer = f64::from(i8::from(key(&[
        KeyCode::Equal,
        KeyCode::NumpadAdd,
        KeyCode::PageUp,
    ]))) - f64::from(i8::from(key(&[
        KeyCode::Minus,
        KeyCode::NumpadSubtract,
        KeyCode::PageDown,
    ])));
    let around =
        f64::from(i8::from(key(&[KeyCode::KeyE]))) - f64::from(i8::from(key(&[KeyCode::KeyQ])));
    if ahead != 0.0 || across != 0.0 || closer != 0.0 || around != 0.0 {
        globe.interrupt();
        let step = globe.pose.height().max(30.0) * KEY_PAN_HEIGHTS_PER_S * dt;
        if ahead != 0.0 || across != 0.0 {
            globe.pose.pan(ahead * step, across * step);
        }
        if closer != 0.0 || around != 0.0 {
            let (centre, _) = centre_point(&globe, &tiles, size);
            if closer != 0.0 {
                globe.pose.zoom_toward(
                    centre,
                    ZOOM_PER_NOTCH * KEY_ZOOM_NOTCHES_PER_S * closer * dt,
                );
            }
            if around != 0.0 {
                // E turns the view to the right: the heading grows.
                globe.pose.tilt(centre, -around * KEY_TURN_PER_S * dt, 0.0);
            }
        }
    }
    glide(&mut globe, dt, time.delta_secs());
}

fn wheel_notches(wheel: &mut MessageReader<MouseWheel>, pointer_enabled: bool) -> f64 {
    if !pointer_enabled {
        wheel.clear();
        return 0.0;
    }
    wheel
        .read()
        .map(|event| match event.unit {
            MouseScrollUnit::Line => f64::from(event.y),
            MouseScrollUnit::Pixel => f64::from(event.y) / 100.0,
        })
        .sum()
}

/// Glides: a zoom spreads its notches over frames, a turn eases to its look.
fn glide(globe: &mut Globe, dt: f64, delta_secs: f32) {
    if let Some((target, left)) = globe.zoom {
        let share = 1.0 - (-dt / ZOOM_GLIDE_S).exp();
        let step = if left.abs() < 0.01 {
            left
        } else {
            left * share
        };
        match target {
            ZoomTarget::Point(point) => globe.pose.zoom_toward(point, ZOOM_PER_NOTCH * step),
            ZoomTarget::Along(dir) => {
                let height = globe.pose.height();
                globe.pose.zoom_along(dir, height * ZOOM_PER_NOTCH * step);
            }
        }
        globe.zoom = (left - step != 0.0).then_some((target, left - step));
    }
    if let Some(mut turn) = globe.turn.take() {
        turn.elapsed += delta_secs;
        let s = ease(f64::from(turn.elapsed / turn.seconds));
        globe.pose = Pose::look_at(&turn.from.toward(&turn.to, s));
        if s < 1.0 {
            globe.turn = Some(turn);
        } else if let Some(view) = turn.then {
            globe.opening = Some(Opening::new(view));
        }
    }
    // A complete browser address can preserve a free camera's roll until input
    // hands the view back to the usual levelled controls.
    if !globe
        .opening
        .as_ref()
        .is_some_and(|opening| opening.roll.is_some())
    {
        globe.pose.level();
    }
}

/// The camera a script runs: the scene's offered scripts, the host's requests, a cut in the
/// scene, `Esc`, and the running script's frame. A script's end hands the camera back where
/// it is.
#[allow(clippy::too_many_arguments)]
fn drive_camera(
    mut globe: ResMut<Globe>,
    mut host: ResMut<CameraHost>,
    mut scene: ResMut<Scene>,
    mut requests: MessageReader<CameraRequest>,
    mut active: ResMut<ActiveCamera>,
    input: Res<EarthInput>,
    capture: Res<ControlCapture>,
    window: Single<&Window, With<PrimaryWindow>>,
    buttons: Res<ButtonInput<MouseButton>>,
    keys: Res<ButtonInput<KeyCode>>,
    mut wheel: MessageReader<MouseWheel>,
    time: Res<Time>,
    mut last_pointer: Local<Option<Vec2>>,
    simulation: Option<Res<SimulationView>>,
    camera: Single<&Camera, With<EarthCamera>>,
) {
    let pointer_enabled = capture.allows_pointer(*input);
    let keyboard_enabled = capture.allows_keyboard(*input);
    let pointer = window.cursor_position().filter(|_| pointer_enabled);
    let drag = match (pointer, *last_pointer) {
        (Some(now), Some(before)) if buttons.pressed(MouseButton::Left) => now - before,
        _ => Vec2::ZERO,
    };
    *last_pointer = pointer;
    for (name, source) in std::mem::take(&mut scene.offered) {
        if let Err(error) = host.offer(&name, &source) {
            warn!("{error}");
        }
    }
    let seen = scene.seen();
    // A cut: the camera starts again at the new time, or is handed back.
    if std::mem::take(&mut scene.replaced) && host.focused_vehicle().is_none() {
        if let Some(Err(error)) = host.restart(&seen, &globe.pose, globe.fov_deg) {
            warn!("{error}");
        }
        if host.active().is_some() {
            globe.interrupt();
        } else {
            globe.fov_deg = FOV_DEG;
        }
    }
    for request in requests.read() {
        match request {
            CameraRequest::Free => {
                if host.running() {
                    globe.interrupt();
                }
                host.stop();
                globe.fov_deg = FOV_DEG;
            }
            CameraRequest::Start(choice) => {
                match host.start(choice.clone(), &seen, &globe.pose, globe.fov_deg) {
                    Ok(()) => globe.interrupt(),
                    Err(error) => warn!("{error}"),
                }
            }
        }
    }
    if keyboard_enabled && keys.just_pressed(KeyCode::Escape) && host.running() {
        host.stop();
        globe.interrupt();
        globe.fov_deg = FOV_DEG;
    }

    let input = Input {
        dt: f64::from(time.delta_secs()),
        drag: (f64::from(drag.x), f64::from(drag.y)),
        wheel: wheel_notches(&mut wheel, pointer_enabled),
        keys: if keyboard_enabled {
            keys.get_pressed().map(|key| format!("{key:?}")).collect()
        } else {
            Vec::new()
        },
    };
    let shot = if let Some(index) = host.focused_vehicle() {
        simulation
            .and_then(|view| view.focus_target(index))
            .map(|target| {
                host.focus_frame(&input, target).map(|mut shot| {
                    if let Some(viewport) = simulation_viewport(*camera) {
                        viewport.centre_focus(&mut shot.pose, target, shot.fov_deg.to_radians());
                    }
                    shot
                })
            })
    } else {
        host.frame(
            &input,
            &seen,
            &globe.pose,
            globe.fov_deg,
            time.elapsed_secs_f64(),
        )
    };
    match shot {
        Some(Ok(shot)) => {
            globe.pose = shot.pose;
            globe.fov_deg = shot.fov_deg;
            globe.interrupt();
        }
        Some(Err(why)) => {
            warn!("{why}");
            globe.fov_deg = FOV_DEG;
        }
        None => {}
    }
    if active.0.as_ref() != host.active() {
        active.0 = host.active().cloned();
    }
}

/// Until the person moves, the opening view's point sits on the surface found beneath it,
/// from coarse tiles first and finer ones as they arrive; the points of shapes on the ground
/// always do.
fn settle_on_surface(
    mut globe: ResMut<Globe>,
    mut scene: ResMut<Scene>,
    time: Res<Time>,
    tiles: PickTiles<'_, '_>,
) {
    globe.since_surface += time.delta_secs();
    if globe.since_surface < SURFACE_EVERY_S {
        return;
    }
    globe.since_surface = 0.0;
    if let Some(opening) = &globe.opening
        && opening.view.alt.is_none()
    {
        let view = opening.view;
        let found = opening.found;
        if let Some(alt) = surface_under(&globe, &tiles, view.lat, view.lon)
            && found.is_none_or(|before| (alt - before).abs() > 0.25)
        {
            globe.pose = Pose::from_view(view, alt);
            if let Some(opening) = globe.opening.as_mut() {
                opening.found = Some(alt);
            }
        }
    }
    for tracked in scene.entities.values_mut() {
        if let Some(drawn) = tracked.drawn.as_mut()
            && drawn.point.alt.is_none()
            && let Some(alt) = surface_under(&globe, &tiles, drawn.point.lat, drawn.point.lon)
        {
            drawn.surface = Some(alt);
        }
    }
}

/// Place the camera from its `f64` pose: compose against the origin, then cast.
///
/// Runs before the crate's systems, and writes the camera's `GlobalTransform` and
/// `Frustum` as well as its `Transform`, which Bevy would otherwise bring up to date only
/// after `Update`. So in every frame the crate places its tiles against the same origin
/// as the camera (a moved origin otherwise drew the whole map offset by the move, ≥ 2 km,
/// for one frame), and selects them from the camera the frame draws.
fn place_camera(
    mut globe: ResMut<Globe>,
    mut origin: ResMut<EcefOrigin>,
    mut frame: ResMut<WorldFrame>,
    camera: Single<
        (
            &mut Transform,
            &mut GlobalTransform,
            &mut Frustum,
            &mut Projection,
        ),
        With<Tiles3dCamera>,
    >,
    mut sky: ResMut<SkyView>,
) {
    if globe.rebase() {
        origin.world_from_ecef = Some(globe.world_from_ecef);
    }
    frame.set_if_neq(WorldFrame {
        world_from_ecef: globe.world_from_ecef,
        origin: globe.origin,
    });
    let position = globe.world_from_ecef.transform_point3(globe.pose.pos);
    let rotation = globe.world_rotation() * globe.pose.rot;
    let (mut transform, mut global, mut frustum, mut projection) = camera.into_inner();
    if let Projection::Perspective(perspective) = projection.as_mut() {
        let fov = (globe.fov_deg as f32).to_radians();
        if (perspective.fov - fov).abs() > 1e-6 {
            perspective.fov = fov;
        }
    }
    transform.translation = position.as_vec3();
    transform.rotation = rotation.as_quat().normalize();
    *global = GlobalTransform::from(*transform);
    *frustum = projection.as_ref().compute_frustum(&global);
    sky.set_if_neq(SkyView {
        up: (globe.world_rotation() * geo::up(globe.pose.pos)).as_vec3(),
        height_m: globe.pose.height() as f32,
    });
}

/// The globe's state, once per change: the root requested, its session opened, the first
/// tiles on screen, or the root not opened.
fn track_status(
    globe: Res<Globe>,
    mut status: ResMut<EarthStatus>,
    sets: Res<Tiles3dSets>,
    tiles: Query<&InheritedVisibility, With<TilePickMesh>>,
) {
    let Some(tileset) = globe.tileset else {
        return;
    };
    let next = match *status {
        EarthStatus::Started | EarthStatus::Opening if sets.has_failed(tileset) => {
            EarthStatus::Failed
        }
        EarthStatus::Started if sets.has_anchor(tileset) => EarthStatus::Opening,
        EarthStatus::Opening | EarthStatus::Started
            if sets.set_id_for_anchor(tileset).is_some() =>
        {
            EarthStatus::Streaming
        }
        EarthStatus::Streaming if tiles.iter().any(|visible| visible.get()) => EarthStatus::Ready,
        state => state,
    };
    status.set_if_neq(next);
}
