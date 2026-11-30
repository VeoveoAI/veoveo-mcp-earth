//! The globe in the browser: Google's tileset through the server's forwarder on this
//! origin, a camera in `f64` ECEF over a floating origin, CesiumJS's mouse controls with
//! keys and gliding zooms, a sky behind the tiles, markers and controls on the page, the
//! view kept in the address bar, and the page's state reported to the console.
use std::collections::BTreeSet;

use bevy::{
    asset::{
        AssetMetaCheck,
        io::{AssetSourceBuilder, wasm::HttpWasmAssetReader},
    },
    camera::primitives::{Aabb, Frustum},
    core_pipeline::tonemapping::Tonemapping,
    input::mouse::{MouseScrollUnit, MouseWheel},
    math::{DMat3, DMat4, DQuat, DVec3},
    prelude::*,
    window::PrimaryWindow,
};
use bevy_3d_tiles::{
    EcefOrigin, P3dtParams, TilePickMesh, Tiles3dAttach, Tiles3dCamera, Tiles3dPlugin, Tiles3dSet,
    Tiles3dSets, geodesy,
};
use wasm_bindgen::JsValue;

use crate::{
    camera::{Look, Pose, View, ease},
    cameras::{CameraHost, Choice, Input},
    geo, labels, page,
    scene::{self, Scene, ScenePlugin, WorldFrame},
    sky::{SkyPlugin, SkyView},
};

/// The camera's vertical field of view.
const FOV_DEG: f64 = 60.0;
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
/// How long the compass's and the top-down button's turns take, seconds.
const TURN_S: f32 = 0.8;
/// A flight to a place found takes this long, and a second more for every thousand
/// kilometres, up to the longest.
const FLIGHT_S: f32 = 1.5;
const FLIGHT_LONGEST_S: f32 = 4.0;
/// How often the address bar follows the view, seconds.
const ADDRESS_EVERY_S: f32 = 0.5;
/// How often the opening view's point, and the markers, look for the surface beneath them.
const SURFACE_EVERY_S: f32 = 0.25;
/// Where a vertical pick for the surface starts, metres above the ellipsoid.
const SURFACE_FROM_M: f64 = 12_000.0;
/// A tile refines while its geometric error covers more than this on screen, in CSS
/// pixels: CesiumJS's default.
const DETAIL_CSS_PX: f64 = 16.0;
/// How often the console reports progress while tiles stream, seconds.
const PROGRESS_EVERY_S: f32 = 1.0;
/// The most markers a page shows, and the longest label.
const MAX_MARKERS: usize = 20;
const MAX_LABEL_CHARS: usize = 80;
/// A press that moves less than this before its release is a click, CSS pixels.
const CLICK_PX: f32 = 4.0;
/// A click this close to an entity's point selects it, CSS pixels.
const SELECT_PX: f32 = 24.0;

type PickTiles<'w, 's> = Query<
    'w,
    's,
    (
        &'static TilePickMesh,
        &'static GlobalTransform,
        Option<&'static Aabb>,
        &'static InheritedVisibility,
    ),
>;

/// The commands the page queued this frame, for the systems that take them.
#[derive(Resource, Default)]
struct PageCommands(Vec<String>);

pub fn run() {
    let (view, markers) = page_view();
    let globe = Globe::new(view, markers);
    let frame = WorldFrame {
        world_from_ecef: globe.world_from_ecef,
        origin: globe.origin,
    };
    App::new()
        .insert_resource(ClearColor(Color::srgb(0.0, 0.0, 0.0)))
        // `origin://…` is this page's own origin: models come from its `/lore/` route.
        .register_asset_source(
            "origin",
            AssetSourceBuilder::new(|| Box::new(HttpWasmAssetReader::new(""))),
        )
        .add_plugins(
            DefaultPlugins
                .set(WindowPlugin {
                    primary_window: Some(Window {
                        title: "Earth".into(),
                        canvas: Some("#globe".into()),
                        fit_canvas_to_parent: true,
                        prevent_default_event_handling: true,
                        ..default()
                    }),
                    ..default()
                })
                // A model is one file; the origin serves no `.meta` beside it.
                .set(AssetPlugin {
                    meta_check: AssetMetaCheck::Never,
                    ..default()
                }),
        )
        .add_plugins((Tiles3dPlugin, SkyPlugin, ScenePlugin))
        .insert_resource(globe)
        .insert_resource(frame)
        .init_resource::<PageCommands>()
        .insert_resource(CameraHost::default())
        .add_systems(Startup, setup)
        // The camera is placed before the crate places and selects tiles in the same
        // frame: see `place_camera`. The scene's entities are resolved for this frame before
        // the camera's script reads them, and their models placed against the same origin.
        .add_systems(
            Update,
            (
                read_page,
                control,
                scene::resolve_poses,
                drive_camera,
                settle_on_surface,
                place_camera,
                scene::place,
                overlay,
            )
                .chain()
                .before(Tiles3dSet::Receive),
        )
        .add_systems(
            Update,
            (report, follow_address, progress)
                .chain()
                .after(Tiles3dSet::Drive),
        )
        .run();
}

/// The camera's pose, the floating origin, the input in progress, the page's view and
/// markers, and the page's state.
#[derive(Resource)]
struct Globe {
    pose: Pose,
    world_from_ecef: DMat4,
    /// The ECEF point the origin stands on.
    origin: DVec3,
    drag: Option<Drag>,
    pointer: Option<Vec2>,
    /// The page's view until the person first moves: its point goes on the surface found
    /// beneath it.
    opening: Option<Opening>,
    markers: Vec<Marker>,
    /// A wheel or double-click zoom still gliding: where to, and the notches left.
    zoom: Option<(ZoomTarget, f64)>,
    /// A turn the compass or the top-down button began, or a flight to a place found.
    turn: Option<Turn>,
    /// The marker of the last place the search box flew to.
    searched: Option<usize>,
    /// The last left press, for double-clicks: seconds since start and where.
    last_press: Option<(f64, Vec2)>,
    since_surface: f32,
    anchor: Option<Entity>,
    state: State,
    shown: Option<String>,
    since_address: f32,
    /// The camera's vertical field of view, degrees: the free camera's, or a script's.
    fov_deg: f64,
}

struct Opening {
    view: View,
    /// The surface's height found under the point so far.
    found: Option<f64>,
}

struct Marker {
    lat: f64,
    lon: f64,
    label: String,
    /// The surface's height found under it, metres above the ellipsoid.
    alt: f64,
}

impl Marker {
    fn point(&self) -> DVec3 {
        geo::ecef(self.lat, self.lon, self.alt)
    }
}

#[derive(Clone, Copy)]
enum ZoomTarget {
    /// Toward a point of the surface.
    Point(DVec3),
    /// Along a ray that meets no surface, by a share of the height.
    Along(DVec3),
}

/// A turn the compass or the top-down button began, or a flight to a place found.
struct Turn {
    from: Look,
    to: Look,
    elapsed: f32,
    seconds: f32,
    /// A flight's place: its point goes on the surface found beneath it on arrival.
    then: Option<View>,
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

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum State {
    Started,
    Opening,
    Streaming,
    Ready,
    Failed,
}

impl Globe {
    fn new(view: View, markers: Vec<Marker>) -> Self {
        let pose = Pose::from_view(view, 0.0);
        let (lat, lon, _) = geo::geodetic(pose.pos);
        Self {
            pose,
            world_from_ecef: geodesy::world_from_ecef(lat, lon, 0.0),
            origin: geo::ecef(lat, lon, 0.0),
            drag: None,
            pointer: None,
            opening: view.alt.is_none().then_some(Opening { view, found: None }),
            markers,
            zoom: None,
            turn: None,
            searched: None,
            last_press: None,
            since_surface: SURFACE_EVERY_S,
            anchor: None,
            state: State::Started,
            shown: None,
            since_address: 0.0,
            fov_deg: FOV_DEG,
        }
    }

    fn world_rotation(&self) -> DQuat {
        DQuat::from_mat3(&DMat3::from_mat4(self.world_from_ecef))
    }

    /// The ray through a point of the window, in ECEF.
    fn ray(&self, pointer: Vec2, size: Vec2) -> (DVec3, DVec3) {
        let half = (self.fov_deg.to_radians() / 2.0).tan();
        let aspect = f64::from(size.x / size.y.max(1.0));
        let x = (2.0 * f64::from(pointer.x / size.x.max(1.0)) - 1.0) * half * aspect;
        let y = (1.0 - 2.0 * f64::from(pointer.y / size.y.max(1.0))) * half;
        let dir = (self.pose.rot * DVec3::new(x, y, -1.0)).normalize();
        (self.pose.pos, dir)
    }

    /// Where an ECEF point falls in a window of `size` CSS pixels, if in front of the
    /// camera and on the camera's side of the Earth.
    fn project(&self, point: DVec3, size: Vec2) -> Option<(f32, f32)> {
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
    fn interrupt(&mut self) {
        self.opening = None;
        self.turn = None;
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

/// The view and markers the page's query names, or the whole Earth.
fn page_view() -> (View, Vec<Marker>) {
    let search = web_sys::window()
        .and_then(|window| window.location().search().ok())
        .unwrap_or_default();
    let params = web_sys::UrlSearchParams::new_with_str(&search).ok();
    let number = |key: &str| {
        params
            .as_ref()
            .and_then(|params| params.get(key))
            .and_then(|value| value.parse::<f64>().ok())
            .filter(|value| value.is_finite())
    };
    let view = match (number("lat"), number("lon")) {
        (Some(lat), Some(lon)) => View {
            lat: lat.clamp(-90.0, 90.0),
            lon: lon.clamp(-180.0, 180.0),
            alt: number("alt").map(|alt| alt.clamp(-1_000.0, 100_000.0)),
            range: number("range").unwrap_or(1_500.0).clamp(1.0, 40_000_000.0),
            heading: number("heading").unwrap_or(0.0).rem_euclid(360.0),
            pitch: number("pitch").unwrap_or(-45.0).clamp(-90.0, 0.0),
        },
        _ => View::WHOLE_EARTH,
    };
    let markers = params
        .map(|params| {
            params
                .get_all("marker")
                .iter()
                .filter_map(|value| value.as_string())
                .filter_map(|value| marker(&value))
                .take(MAX_MARKERS)
                .collect()
        })
        .unwrap_or_default();
    (view, markers)
}

/// `lat,lon,label`, the label being the rest after the second comma.
fn marker(value: &str) -> Option<Marker> {
    let mut parts = value.splitn(3, ',');
    let lat = parts.next()?.trim().parse::<f64>().ok()?;
    let lon = parts.next()?.trim().parse::<f64>().ok()?;
    let label: String = parts
        .next()?
        .trim()
        .chars()
        .filter(|c| !c.is_control())
        .take(MAX_LABEL_CHARS)
        .collect();
    ((-90.0..=90.0).contains(&lat) && (-180.0..=180.0).contains(&lon) && !label.is_empty())
        .then_some(Marker {
            lat,
            lon,
            label,
            alt: 0.0,
        })
}

/// The markers as the query writes them, after the view.
fn markers_query(markers: &[Marker]) -> String {
    markers
        .iter()
        .map(|marker| {
            let value = format!("{:.6},{:.6},{}", marker.lat, marker.lon, marker.label);
            format!(
                "&marker={}",
                String::from(js_sys::encode_uri_component(&value))
            )
        })
        .collect()
}

fn device_pixel_ratio() -> f64 {
    web_sys::window()
        .map(|window| window.device_pixel_ratio())
        .filter(|ratio| ratio.is_finite() && *ratio > 0.0)
        .unwrap_or(1.0)
}

fn origin() -> String {
    web_sys::window()
        .and_then(|window| window.location().origin().ok())
        .unwrap_or_default()
}

fn setup(
    mut commands: Commands,
    mut globe: ResMut<Globe>,
    mut attach: MessageWriter<Tiles3dAttach>,
) {
    commands.insert_resource(EcefOrigin {
        world_from_ecef: Some(globe.world_from_ecef),
    });
    commands.spawn((
        Camera3d::default(),
        // Google's tiles carry their own light; any tonemapping would shift their colors.
        Tonemapping::None,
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
    ));
    let anchor = commands
        .spawn((Transform::IDENTITY, Visibility::default()))
        .id();
    let origin = origin();
    attach.write(Tiles3dAttach {
        anchor,
        url: format!("{origin}/tiles/v1/3dtiles/root.json"),
        label: "earth".into(),
        // The crate measures screen-space error in physical pixels.
        sse_threshold_px: Some(DETAIL_CSS_PX * device_pixel_ratio()),
        // The server adds the key; the tileset's absolute paths resolve under its mount.
        p3dt: Some(P3dtParams {
            api_key: None,
            base_url: Some(format!("{origin}/tiles")),
            daily_request_cap: 0,
        }),
        ..default()
    });
    globe.anchor = Some(anchor);
    let labels: Vec<String> = globe.markers.iter().map(|m| m.label.clone()).collect();
    page::make_markers(&labels);
    console("started", None);
}

/// The nearest loaded tile a ray meets, in ECEF.
fn pick_tiles(
    globe: &Globe,
    tiles: &PickTiles<'_, '_>,
    origin: DVec3,
    dir: DVec3,
) -> Option<DVec3> {
    let ecef_from_world = globe.world_from_ecef.inverse();
    let world_rotation = globe.world_rotation();
    let world_origin = globe.world_from_ecef.transform_point3(origin).as_vec3();
    let world_dir = (world_rotation * dir).as_vec3();
    let mut nearest: Option<(f32, Vec3)> = None;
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
            if nearest.is_none_or(|(best, _)| distance < best) {
                nearest = Some((distance, hit));
            }
        }
    }
    nearest.map(|(_, hit)| ecef_from_world.transform_point3(hit.as_dvec3()))
}

/// The surface under a ray: the nearest loaded tile it meets, else the ellipsoid.
fn pick(globe: &Globe, tiles: &PickTiles<'_, '_>, origin: DVec3, dir: DVec3) -> Option<DVec3> {
    pick_tiles(globe, tiles, origin, dir)
        .or_else(|| geo::ray_ellipsoid(origin, dir).map(|t| origin + dir * t))
}

/// The surface's height under a point, from the loaded tiles.
fn surface_under(globe: &Globe, tiles: &PickTiles<'_, '_>, lat: f64, lon: f64) -> Option<f64> {
    let above = geo::ecef(lat, lon, SURFACE_FROM_M);
    pick_tiles(globe, tiles, above, -geo::up(above)).map(|hit| geo::geodetic(hit).2)
}

/// The point at the centre of the screen: the surface there, or on the centre's ray as
/// far away as the camera is high.
fn centre_point(globe: &Globe, tiles: &PickTiles<'_, '_>, size: Vec2) -> (DVec3, bool) {
    let (origin, dir) = globe.ray(size / 2.0, size);
    match pick(globe, tiles, origin, dir) {
        Some(point) => (point, true),
        None => (origin + dir * globe.pose.height().max(1.0), false),
    }
}

fn read_page(mut commands: ResMut<PageCommands>) {
    commands.0 = page::take_commands();
}

/// Whether a page command is the camera menu's, which `drive_camera` takes.
fn camera_command(command: &str) -> bool {
    command.starts_with("camera ")
}

#[allow(clippy::too_many_arguments)]
fn control(
    mut globe: ResMut<Globe>,
    window: Single<&Window, With<PrimaryWindow>>,
    buttons: Res<ButtonInput<MouseButton>>,
    keys: Res<ButtonInput<KeyCode>>,
    mut wheel: MessageReader<MouseWheel>,
    time: Res<Time>,
    tiles: PickTiles<'_, '_>,
    page_commands: Res<PageCommands>,
    mut host: ResMut<CameraHost>,
) {
    let size = Vec2::new(window.width(), window.height());
    let dt = f64::from(time.delta_secs());
    let pointer = window.cursor_position();
    let moved = match (pointer, globe.pointer) {
        (Some(now), Some(before)) => now - before,
        _ => Vec2::ZERO,
    };
    globe.pointer = pointer;
    // The compass, the top-down button and the search box are the free camera's: they
    // hand a scripted camera back. While a script runs, the input is its own.
    if host.active().is_some()
        && page_commands
            .0
            .iter()
            .any(|command| !camera_command(command))
    {
        host.stop();
        globe.fov_deg = FOV_DEG;
    }
    if host.active().is_some() {
        globe.drag = None;
        globe.zoom = None;
        wheel.clear();
        return;
    }
    let shift = keys.any_pressed([KeyCode::ShiftLeft, KeyCode::ShiftRight]);
    let ctrl = keys.any_pressed([KeyCode::ControlLeft, KeyCode::ControlRight]);

    let pressed = [MouseButton::Left, MouseButton::Right, MouseButton::Middle]
        .into_iter()
        .find(|button| buttons.just_pressed(*button));
    if pressed.is_some() {
        globe.interrupt();
        globe.zoom = None;
    }
    if let (Some(button), Some(at)) = (pressed, pointer) {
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
    let notches: f64 = wheel
        .read()
        .map(|event| match event.unit {
            MouseScrollUnit::Line => f64::from(event.y),
            MouseScrollUnit::Pixel => f64::from(event.y) / 100.0,
        })
        .sum();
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
    let key = |codes: &[KeyCode]| keys.any_pressed(codes.iter().copied());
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

    // The page's buttons turn north up or straight down around the centre; its search box
    // flies to the place chosen and marks it.
    for command in page_commands
        .0
        .iter()
        .filter(|command| !camera_command(command))
    {
        let (centre, _) = centre_point(&globe, &tiles, size);
        let now = globe.pose.view_of(centre);
        let from = Look {
            target: centre,
            range: now.range,
            heading: now.heading,
            pitch: now.pitch,
        };
        let (to, seconds, then) = match command.as_str() {
            "north" => (
                Look {
                    heading: 0.0,
                    ..from
                },
                TURN_S,
                None,
            ),
            "down" => (
                Look {
                    pitch: -90.0,
                    ..from
                },
                TURN_S,
                None,
            ),
            command => {
                let Some(flight) = page::flight(command) else {
                    continue;
                };
                let view = flight.view;
                let found = surface_under(&globe, &tiles, view.lat, view.lon);
                let to = view.look(found.unwrap_or(0.0));
                let apart_km = (to.target - from.target).length() / 1_000.0;
                let seconds = (FLIGHT_S + apart_km as f32 / 1_000.0).min(FLIGHT_LONGEST_S);
                mark(&mut globe, view.lat, view.lon, flight.label);
                (to, seconds, view.alt.is_none().then_some(view))
            }
        };
        globe.opening = None;
        globe.zoom = None;
        globe.turn = Some(Turn {
            from,
            to,
            elapsed: 0.0,
            seconds,
            then,
        });
    }

    // Glides: a zoom spreads its notches over frames, a turn eases to its look.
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
        turn.elapsed += time.delta_secs();
        let s = ease(f64::from(turn.elapsed / turn.seconds));
        globe.pose = Pose::look_at(&turn.from.toward(&turn.to, s));
        if s < 1.0 {
            globe.turn = Some(turn);
        } else if let Some(view) = turn.then {
            globe.opening = Some(Opening { view, found: None });
        }
    }
    globe.pose.level();
}

/// The camera a script runs, the camera menu, and selecting an entity with a click. A
/// menu entry queues `camera {"name":…,"option":…}` for the selected entity, or
/// `camera {"name":"free"}`; Esc hands the camera back and C moves to the next camera.
#[allow(clippy::too_many_arguments)]
fn drive_camera(
    mut globe: ResMut<Globe>,
    mut host: ResMut<CameraHost>,
    mut scene: ResMut<Scene>,
    page_commands: Res<PageCommands>,
    window: Single<&Window, With<PrimaryWindow>>,
    buttons: Res<ButtonInput<MouseButton>>,
    keys: Res<ButtonInput<KeyCode>>,
    mut wheel: MessageReader<MouseWheel>,
    time: Res<Time>,
    mut state: Local<CameraState>,
) {
    let size = Vec2::new(window.width(), window.height());
    let pointer = window.cursor_position();
    let drag = match (pointer, state.pointer) {
        (Some(now), Some(before)) if buttons.pressed(MouseButton::Left) => now - before,
        _ => Vec2::ZERO,
    };
    state.pointer = pointer;
    for (name, source) in std::mem::take(&mut scene.offered) {
        if let Err(error) = host.offer(&name, &source) {
            web_sys::console::warn_1(&error.into());
        }
        state.menu = None;
    }
    let seen = scene.seen();
    let selected = scene.selected.as_ref().map(|id| id.as_str().to_owned());
    let start = |host: &mut CameraHost, globe: &mut Globe, choice: Choice| match host.start(
        choice,
        &seen,
        &globe.pose,
        globe.fov_deg,
    ) {
        Ok(()) => globe.interrupt(),
        Err(error) => web_sys::console::warn_1(&error.into()),
    };

    // The camera the address names starts once its entity is in the scene.
    if !state.read_address {
        state.read_address = true;
        state.pending = page::query("camera").map(|name| Choice {
            name,
            target: page::query("target"),
            option: page::query("option"),
        });
    }
    if let Some(choice) = state.pending.clone()
        && choice
            .target
            .as_ref()
            .is_none_or(|target| seen.iter().any(|entity| &entity.id == target))
        && globe.state == State::Ready
    {
        state.pending = None;
        start(&mut host, &mut globe, choice);
    }

    for command in page_commands
        .0
        .iter()
        .filter_map(|command| command.strip_prefix("camera "))
    {
        let Ok(value) = js_sys::JSON::parse(command) else {
            continue;
        };
        let text = |key: &str| {
            js_sys::Reflect::get(&value, &key.into())
                .ok()
                .and_then(|value| value.as_string())
        };
        match text("name").as_deref() {
            None => {}
            Some("free") => {
                host.stop();
                globe.fov_deg = FOV_DEG;
            }
            Some(name) => start(
                &mut host,
                &mut globe,
                Choice {
                    name: name.to_owned(),
                    target: selected.clone(),
                    option: text("option"),
                },
            ),
        }
    }

    // A click selects the entity nearest it, or none.
    if buttons.just_pressed(MouseButton::Left) {
        state.press = pointer;
    }
    if buttons.just_released(MouseButton::Left)
        && let (Some(from), Some(at)) = (state.press.take(), pointer)
        && from.distance(at) < CLICK_PX
    {
        let nearest = seen
            .iter()
            .filter_map(|entity| {
                let (x, y) = globe.project(entity.pos, size)?;
                Some((Vec2::new(x, y).distance(at), &entity.id))
            })
            .filter(|(distance, _)| *distance <= SELECT_PX)
            .min_by(|a, b| a.0.total_cmp(&b.0));
        scene.selected = nearest.and_then(|(_, id)| earth_scene::EntityId::parse(id.as_str()).ok());
    }
    // The entity under the pointer, which a click there would select, while no button is
    // held: its label shows.
    let hovered = pointer
        .filter(|_| !buttons.pressed(MouseButton::Left) && !buttons.pressed(MouseButton::Right))
        .and_then(|at| {
            seen.iter()
                .filter_map(|entity| {
                    let (x, y) = globe.project(entity.pos, size)?;
                    Some((Vec2::new(x, y).distance(at), &entity.id))
                })
                .filter(|(distance, _)| *distance <= SELECT_PX)
                .min_by(|a, b| a.0.total_cmp(&b.0))
        })
        .and_then(|(_, id)| earth_scene::EntityId::parse(id.as_str()).ok());
    if scene.hovered != hovered {
        scene.hovered = hovered;
    }
    // The labels button, or `L`, turns every label on or off.
    let toggles = page_commands
        .0
        .iter()
        .filter(|command| command.as_str() == "labels")
        .count()
        + usize::from(keys.just_pressed(KeyCode::KeyL));
    if toggles % 2 == 1 {
        scene.labels = !scene.labels;
    }

    let fov_deg = globe.fov_deg;
    let target = scene.selected.as_ref().map(|id| id.as_str().to_owned());
    if keys.just_pressed(KeyCode::Escape) && host.active().is_some() {
        host.stop();
        globe.fov_deg = FOV_DEG;
    }
    if keys.just_pressed(KeyCode::KeyC) {
        let listed = host.choices(&seen, target.as_deref(), &globe.pose, fov_deg);
        let next = match host.active() {
            Some(active) => listed
                .iter()
                .position(|item| &item.choice == active)
                .map_or(0, |index| index + 1),
            None => 0,
        };
        match listed.get(next) {
            Some(item) => start(&mut host, &mut globe, item.choice.clone()),
            None => {
                host.stop();
                globe.fov_deg = FOV_DEG;
            }
        }
    }

    // The running script moves the camera; its end hands the camera back where it is.
    let notches: f64 = wheel
        .read()
        .map(|event| match event.unit {
            MouseScrollUnit::Line => f64::from(event.y),
            MouseScrollUnit::Pixel => f64::from(event.y) / 100.0,
        })
        .sum();
    let input = Input {
        dt: f64::from(time.delta_secs()),
        drag: (f64::from(drag.x), f64::from(drag.y)),
        wheel: notches,
        keys: keys.get_pressed().map(|key| format!("{key:?}")).collect(),
    };
    match host.frame(
        &input,
        &seen,
        &globe.pose,
        globe.fov_deg,
        time.elapsed_secs_f64(),
    ) {
        Some(Ok(shot)) => {
            globe.pose = shot.pose;
            globe.fov_deg = shot.fov_deg;
            globe.interrupt();
        }
        Some(Err(why)) => {
            web_sys::console::warn_1(&why.into());
            globe.fov_deg = FOV_DEG;
        }
        None => {}
    }

    // The menu lists the cameras for the selected entity, refreshed when what it would
    // list changes.
    let key = format!(
        "{target:?}|{:?}|{}",
        host.active(),
        seen.iter()
            .map(|entity| format!("{}:{}", entity.id, entity.mounts.len()))
            .collect::<Vec<_>>()
            .join(",")
    );
    if state.menu.as_deref() != Some(key.as_str()) {
        let listed = host.choices(&seen, target.as_deref(), &globe.pose, fov_deg);
        let mut items = vec![page::MenuItem {
            title: "Free".to_owned(),
            command: r#"camera {"name":"free"}"#.to_owned(),
            current: host.active().is_none(),
        }];
        items.extend(listed.into_iter().map(|item| {
            let command = js_sys::JSON::stringify(&{
                let object = js_sys::Object::new();
                let _ = js_sys::Reflect::set(
                    &object,
                    &"name".into(),
                    &item.choice.name.as_str().into(),
                );
                if let Some(option) = &item.choice.option {
                    let _ =
                        js_sys::Reflect::set(&object, &"option".into(), &option.as_str().into());
                }
                object.into()
            })
            .ok()
            .and_then(|text| text.as_string())
            .unwrap_or_default();
            page::MenuItem {
                current: host.active() == Some(&item.choice),
                title: item.title,
                command: format!("camera {command}"),
            }
        }));
        let heading = match target.as_deref().and_then(|id| {
            seen.iter()
                .find(|entity| entity.id == id)
                .map(|entity| entity.label.clone().unwrap_or_else(|| id.to_owned()))
        }) {
            Some(name) => format!("Cameras for {name}"),
            None if seen.is_empty() => "Cameras".to_owned(),
            None => "Cameras: click an entity to follow it".to_owned(),
        };
        page::set_cameras(&heading, &items);
        state.menu = Some(key);
    }
}

/// What `drive_camera` keeps between frames.
#[derive(Default)]
struct CameraState {
    pointer: Option<Vec2>,
    press: Option<Vec2>,
    read_address: bool,
    pending: Option<Choice>,
    menu: Option<String>,
}

/// Mark a place the search found with what the person typed: the search's marker moves
/// there, after the page's own markers.
fn mark(globe: &mut Globe, lat: f64, lon: f64, label: String) {
    if label.is_empty() {
        return;
    }
    let marker = Marker {
        lat,
        lon,
        label,
        alt: 0.0,
    };
    match globe.searched {
        Some(index) => globe.markers[index] = marker,
        None if globe.markers.len() < MAX_MARKERS => {
            globe.searched = Some(globe.markers.len());
            globe.markers.push(marker);
        }
        None => return,
    }
    let labels: Vec<String> = globe.markers.iter().map(|m| m.label.clone()).collect();
    page::make_markers(&labels);
}

/// Until the person moves, the opening view's point sits on the surface found beneath
/// it, from coarse tiles first and finer ones as they arrive; markers always do.
fn settle_on_surface(mut globe: ResMut<Globe>, time: Res<Time>, tiles: PickTiles<'_, '_>) {
    globe.since_surface += time.delta_secs();
    if globe.since_surface < SURFACE_EVERY_S {
        return;
    }
    globe.since_surface = 0.0;
    if let Some(opening) = &globe.opening {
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
    for index in 0..globe.markers.len() {
        let (lat, lon) = (globe.markers[index].lat, globe.markers[index].lon);
        if let Some(alt) = surface_under(&globe, &tiles, lat, lon) {
            globe.markers[index].alt = alt;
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
    frame.world_from_ecef = globe.world_from_ecef;
    frame.origin = globe.origin;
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

/// The page over the canvas: the markers and the scene's entities where their points
/// fall, the compass needle.
fn overlay(
    globe: Res<Globe>,
    scene: Res<Scene>,
    window: Single<&Window, With<PrimaryWindow>>,
    mut heading_shown: Local<Option<f64>>,
    mut entities_shown: Local<BTreeSet<String>>,
    mut labels_shown: Local<BTreeSet<String>>,
    mut labels_button: Local<Option<bool>>,
) {
    let size = Vec2::new(window.width(), window.height());
    for (index, marker) in globe.markers.iter().enumerate() {
        page::place_marker(index, globe.project(marker.point(), size));
    }
    // Each entity's point on the screen, then the labels that fit without covering another.
    let placed: Vec<_> = scene
        .entities
        .iter()
        .map(|(id, tracked)| {
            let at = tracked.world.and_then(|(pos, _)| globe.project(pos, size));
            (id, tracked, at, scene.selected.as_ref() == Some(id))
        })
        .collect();
    let candidates: Vec<labels::Candidate> = placed
        .iter()
        .filter_map(|(id, tracked, at, selected)| {
            let text = tracked.described.label.as_deref().unwrap_or(id.as_str());
            Some(labels::Candidate {
                id: id.as_str(),
                at: (*at)?,
                size: page::label_size(id.as_str(), text)?,
                selected: *selected,
                hovered: scene.hovered.as_ref() == Some(*id),
                distance: tracked
                    .world
                    .map_or(f64::MAX, |(pos, _)| (pos - globe.pose.pos).length()),
            })
        })
        .collect();
    let fitting = labels::fitting(&candidates, &labels_shown, scene.labels);
    if *labels_button != Some(scene.labels) {
        page::set_labels_button(scene.labels);
        *labels_button = Some(scene.labels);
    }
    let mut now_shown = BTreeSet::new();
    for (id, tracked, at, selected) in &placed {
        let tint = tracked.described.tint.map(|tint| tint.to_string());
        page::place_entity(
            id.as_str(),
            tracked.described.label.as_deref(),
            tint.as_deref(),
            fitting.contains(id.as_str()),
            *at,
            *selected,
        );
        now_shown.insert(id.as_str().to_owned());
    }
    *labels_shown = fitting;
    for gone in entities_shown.difference(&now_shown) {
        page::remove_entity(gone);
    }
    *entities_shown = now_shown;
    let heading = globe.pose.heading();
    if heading_shown.is_none_or(|shown| (shown - heading).abs() > 0.1) {
        page::set_compass(heading);
        *heading_shown = Some(heading);
    }
}

/// Report the page's state to the console once per change.
fn report(
    mut globe: ResMut<Globe>,
    sets: Res<Tiles3dSets>,
    tiles: Query<&InheritedVisibility, With<TilePickMesh>>,
) {
    let Some(anchor) = globe.anchor else {
        return;
    };
    let next = match globe.state {
        State::Started if sets.has_anchor(anchor) => State::Opening,
        State::Opening | State::Started if sets.set_id_for_anchor(anchor).is_some() => {
            State::Streaming
        }
        State::Opening if !sets.has_anchor(anchor) => State::Failed,
        State::Streaming if tiles.iter().any(|visible| visible.get()) => State::Ready,
        state => state,
    };
    if next == globe.state {
        return;
    }
    globe.state = next;
    match next {
        State::Streaming => console("streaming", None),
        State::Ready => {
            page::set_state("ready");
            console("ready", None);
        }
        State::Failed => {
            page::set_state("failed");
            console(
                "failed",
                Some("the Map Tiles root did not open; the server's log says why"),
            );
        }
        State::Started | State::Opening => {}
    }
}

/// Keep the address bar on the current view, so a copied address opens it: the point at
/// the centre of the screen, or the page's own view until the person moves.
fn follow_address(
    mut globe: ResMut<Globe>,
    time: Res<Time>,
    window: Single<&Window, With<PrimaryWindow>>,
    tiles: PickTiles<'_, '_>,
    scene: Res<Scene>,
    host: Res<CameraHost>,
) {
    globe.since_address += time.delta_secs();
    if globe.since_address < ADDRESS_EVERY_S {
        return;
    }
    globe.since_address = 0.0;
    let view = match &globe.opening {
        Some(opening) => opening.view,
        None => {
            let size = Vec2::new(window.width(), window.height());
            let (point, _) = centre_point(&globe, &tiles, size);
            globe.pose.view_of(point)
        }
    };
    let encode = |value: &str| -> String {
        js_sys::encode_uri_component(value)
            .as_string()
            .unwrap_or_default()
    };
    let mut query = format!("{}{}", view.query(), markers_query(&globe.markers));
    if let Some(name) = &scene.name {
        query.push_str(&format!("&scene={}", encode(name)));
    }
    if let Some(choice) = host.active() {
        query.push_str(&format!("&camera={}", encode(&choice.name)));
        if let Some(target) = &choice.target {
            query.push_str(&format!("&target={}", encode(target)));
        }
        if let Some(option) = &choice.option {
            query.push_str(&format!("&option={}", encode(option)));
        }
    }
    if scene.labels {
        query.push_str("&labels=1");
    }
    if globe.shown.as_deref() == Some(query.as_str()) {
        return;
    }
    if let Some(history) = web_sys::window().and_then(|window| window.history().ok()) {
        let _ = history.replace_state_with_url(&JsValue::NULL, "", Some(&format!("?{query}")));
    }
    globe.shown = Some(query);
}

/// Once a second while tiles stream, and once when streaming settles:
/// `{"earthViewerProgress":{…}}` on the console, for measuring time to detail.
fn progress(
    sets: Res<Tiles3dSets>,
    time: Res<Time>,
    mut since: Local<f32>,
    mut streaming: Local<bool>,
) {
    *since += time.delta_secs();
    let stats = sets.load_stats();
    let active = stats.in_flight > 0 || stats.waiting.iter().any(|&n| n > 0);
    let settled = *streaming && !active;
    if !(settled || active && *since >= PROGRESS_EVERY_S) {
        return;
    }
    *since = 0.0;
    *streaming = active;
    let list = |values: &[u32]| {
        values
            .iter()
            .map(u32::to_string)
            .collect::<Vec<_>>()
            .join(",")
    };
    let message = format!(
        r#"{{"earthViewerProgress":{{"t":{:.2},"rendered":[{}],"inFlight":{},"waiting":[{}],"covered":{},"gaps":{}}}}}"#,
        time.elapsed_secs(),
        list(&stats.rendered_by_depth),
        stats.in_flight,
        list(&stats.waiting),
        stats.covered,
        stats.gaps,
    );
    web_sys::console::log_1(&JsValue::from_str(&message));
}

/// `{"earthViewer":{"state":…}}` on the console, for a person and for probes.
fn console(state: &str, error: Option<&str>) {
    let message = match error {
        Some(error) => format!(
            r#"{{"earthViewer":{{"state":"{state}","error":{}}}}}"#,
            js_sys::JSON::stringify(&JsValue::from_str(error))
                .ok()
                .and_then(|text| text.as_string())
                .unwrap_or_else(|| "\"\"".to_owned())
        ),
        None => format!(r#"{{"earthViewer":{{"state":"{state}"}}}}"#),
    };
    web_sys::console::log_1(&JsValue::from_str(&message));
}
