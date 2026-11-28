//! The globe in the browser: Google's tileset through the server's forwarder on this
//! origin, a camera in `f64` ECEF over a floating origin, CesiumJS's mouse controls, a sky
//! behind the tiles, the view kept in the address bar, and the page's state reported to the
//! console.
use bevy::{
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
    camera::{Pose, View},
    geo,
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
/// Radians per pixel of a tilt and of a look.
const TILT_PER_PX: f64 = 0.005;
const LOOK_PER_PX: f64 = 0.002;
/// How often the address bar follows the view, seconds.
const ADDRESS_EVERY_S: f32 = 0.5;
/// A tile refines while its geometric error covers more than this on screen, in CSS
/// pixels: CesiumJS's default.
const DETAIL_CSS_PX: f64 = 16.0;
/// How often the console reports progress while tiles stream, seconds.
const PROGRESS_EVERY_S: f32 = 1.0;

pub fn run() {
    let view = page_view();
    App::new()
        .insert_resource(ClearColor(Color::srgb(0.0, 0.0, 0.0)))
        .add_plugins(DefaultPlugins.set(WindowPlugin {
            primary_window: Some(Window {
                title: "Earth".into(),
                canvas: Some("#globe".into()),
                fit_canvas_to_parent: true,
                prevent_default_event_handling: true,
                ..default()
            }),
            ..default()
        }))
        .add_plugins((Tiles3dPlugin, SkyPlugin))
        .insert_resource(Globe::new(Pose::from_view(view)))
        .add_systems(Startup, setup)
        // The camera is placed before the crate places and selects tiles in the same
        // frame: see `place_camera`.
        .add_systems(
            Update,
            (control, place_camera).chain().before(Tiles3dSet::Receive),
        )
        .add_systems(
            Update,
            (report, follow_address, progress)
                .chain()
                .after(Tiles3dSet::Drive),
        )
        .run();
}

/// The camera's pose, the floating origin, the drag in progress and the page's state.
#[derive(Resource)]
struct Globe {
    pose: Pose,
    world_from_ecef: DMat4,
    /// The ECEF point the origin stands on.
    origin: DVec3,
    drag: Option<Drag>,
    pointer: Option<Vec2>,
    anchor: Option<Entity>,
    state: State,
    shown: Option<String>,
    since_address: f32,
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
    fn new(pose: Pose) -> Self {
        let (lat, lon, _) = geo::geodetic(pose.pos);
        Self {
            pose,
            world_from_ecef: geodesy::world_from_ecef(lat, lon, 0.0),
            origin: geo::ecef(lat, lon, 0.0),
            drag: None,
            pointer: None,
            anchor: None,
            state: State::Started,
            shown: None,
            since_address: 0.0,
        }
    }

    fn world_rotation(&self) -> DQuat {
        DQuat::from_mat3(&DMat3::from_mat4(self.world_from_ecef))
    }

    /// The ray through a point of the window, in ECEF.
    fn ray(&self, pointer: Vec2, size: Vec2) -> (DVec3, DVec3) {
        let half = (FOV_DEG.to_radians() / 2.0).tan();
        let aspect = f64::from(size.x / size.y.max(1.0));
        let x = (2.0 * f64::from(pointer.x / size.x.max(1.0)) - 1.0) * half * aspect;
        let y = (1.0 - 2.0 * f64::from(pointer.y / size.y.max(1.0))) * half;
        let dir = (self.pose.rot * DVec3::new(x, y, -1.0)).normalize();
        (self.pose.pos, dir)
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

/// The view the page's query names, or the whole Earth.
fn page_view() -> View {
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
    match (number("lat"), number("lon")) {
        (Some(lat), Some(lon)) => View {
            lat: lat.clamp(-90.0, 90.0),
            lon: lon.clamp(-180.0, 180.0),
            height: number("height").unwrap_or(1_500.0).clamp(1.0, 40_000_000.0),
            heading: number("heading").unwrap_or(0.0).rem_euclid(360.0),
            pitch: number("pitch").unwrap_or(-45.0).clamp(-90.0, 0.0),
        },
        _ => View::WHOLE_EARTH,
    }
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
    console("started", None);
}

/// The surface under a ray: the nearest loaded tile it meets, else the ellipsoid.
fn pick(
    globe: &Globe,
    tiles: &Query<(
        &TilePickMesh,
        &GlobalTransform,
        Option<&Aabb>,
        &InheritedVisibility,
    )>,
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
    match nearest {
        Some((_, hit)) => Some(ecef_from_world.transform_point3(hit.as_dvec3())),
        None => geo::ray_ellipsoid(origin, dir).map(|t| origin + dir * t),
    }
}

#[allow(clippy::too_many_arguments)]
fn control(
    mut globe: ResMut<Globe>,
    window: Single<&Window, With<PrimaryWindow>>,
    buttons: Res<ButtonInput<MouseButton>>,
    keys: Res<ButtonInput<KeyCode>>,
    mut wheel: MessageReader<MouseWheel>,
    tiles: Query<(
        &TilePickMesh,
        &GlobalTransform,
        Option<&Aabb>,
        &InheritedVisibility,
    )>,
) {
    let size = Vec2::new(window.width(), window.height());
    let pointer = window.cursor_position();
    let moved = match (pointer, globe.pointer) {
        (Some(now), Some(before)) => now - before,
        _ => Vec2::ZERO,
    };
    globe.pointer = pointer;
    let shift = keys.any_pressed([KeyCode::ShiftLeft, KeyCode::ShiftRight]);
    let ctrl = keys.any_pressed([KeyCode::ControlLeft, KeyCode::ControlRight]);

    let pressed = [MouseButton::Left, MouseButton::Right, MouseButton::Middle]
        .into_iter()
        .find(|button| buttons.just_pressed(*button));
    if let (Some(button), Some(at)) = (pressed, pointer) {
        let (origin, dir) = globe.ray(at, size);
        globe.drag = match button {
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
                pick(&globe, &tiles, center_origin, center_dir).map(|pivot| Drag::Tilt { pivot })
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

    let notches: f64 = wheel
        .read()
        .map(|event| match event.unit {
            MouseScrollUnit::Line => f64::from(event.y),
            MouseScrollUnit::Pixel => f64::from(event.y) / 100.0,
        })
        .sum();
    if notches != 0.0 {
        let at = pointer.unwrap_or(size / 2.0);
        let (origin, dir) = globe.ray(at, size);
        match pick(&globe, &tiles, origin, dir) {
            Some(target) => globe.pose.zoom_toward(target, ZOOM_PER_NOTCH * notches),
            None => {
                let height = globe.pose.height();
                globe
                    .pose
                    .zoom_along(dir, height * ZOOM_PER_NOTCH * notches);
            }
        }
    }
    globe.pose.level();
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
    camera: Single<
        (
            &mut Transform,
            &mut GlobalTransform,
            &mut Frustum,
            &Projection,
        ),
        With<Tiles3dCamera>,
    >,
    mut sky: ResMut<SkyView>,
) {
    if globe.rebase() {
        origin.world_from_ecef = Some(globe.world_from_ecef);
    }
    let position = globe.world_from_ecef.transform_point3(globe.pose.pos);
    let rotation = globe.world_rotation() * globe.pose.rot;
    let (mut transform, mut global, mut frustum, projection) = camera.into_inner();
    transform.translation = position.as_vec3();
    transform.rotation = rotation.as_quat().normalize();
    *global = GlobalTransform::from(*transform);
    *frustum = projection.compute_frustum(&global);
    sky.set_if_neq(SkyView {
        up: (globe.world_rotation() * geo::up(globe.pose.pos)).as_vec3(),
        height_m: globe.pose.height() as f32,
    });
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
        State::Ready => console("ready", None),
        State::Failed => console(
            "failed",
            Some("the Map Tiles root did not open; the server's log says why"),
        ),
        State::Started | State::Opening => {}
    }
}

/// Keep the address bar on the current view, so a copied address opens it.
fn follow_address(mut globe: ResMut<Globe>, time: Res<Time>) {
    globe.since_address += time.delta_secs();
    if globe.since_address < ADDRESS_EVERY_S {
        return;
    }
    globe.since_address = 0.0;
    let query = globe.pose.view().query();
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
