//! Earth's own page around the globe: the view, scene and camera in the address, the
//! commands its buttons and search box queue, the search's mark, the scene's entities drawn
//! over the canvas with their labels and the camera menu, selecting an entity with a click,
//! the scene's WebSocket that `index.html` opens and queues in `window.earthScene`, and the
//! page's state reported to the console. A host that embeds the globe adds none of this.
use std::collections::BTreeSet;

use bevy::{asset::AssetMetaCheck, math::DVec3, prelude::*, window::PrimaryWindow};
use bevy_3d_tiles::{Tiles3dSet, Tiles3dSets};
use earth_scene::{EntityId, Message};
use veoveo_mcp_sim::link_visuals::LinkVisualSource;
use wasm_bindgen::{JsCast as _, JsValue};

use crate::{
    camera::{AddressView, Look, Pose, View},
    cameras::{CameraHost, Choice},
    entities::{Scene, SceneInput},
    geo,
    globe::{
        CameraRequest, EarthPlugin, EarthSet, EarthSources, EarthStatus, FOV_DEG, Globe, PickTiles,
        SURFACE_EVERY_S, Turn, address_view, centre_point, surface_under,
    },
    input::{ControlCapture, EarthInput},
    labels, page,
};

/// How long the compass's and the top-down button's turns take, seconds.
const TURN_S: f32 = 0.8;
/// A flight to a place found takes this long, and a second more for every thousand
/// kilometres, up to the longest.
const FLIGHT_S: f32 = 1.5;
const FLIGHT_LONGEST_S: f32 = 4.0;
/// How often the address bar follows the view, seconds.
const ADDRESS_EVERY_S: f32 = 0.5;
/// How often the console reports progress while tiles stream, seconds.
const PROGRESS_EVERY_S: f32 = 1.0;
/// A press that moves less than this before its release is a click, CSS pixels.
const CLICK_PX: f32 = 4.0;
/// A click this close to an entity's point selects it, CSS pixels.
const SELECT_PX: f32 = 24.0;

/// Earth's page: the globe on `#globe`, over this origin's forwarder and models.
pub fn run() {
    let simulation = crate::simulation::SimulationView::from_page();
    let address = page_view();
    let view = simulation
        .as_ref()
        .map_or(address.view, crate::simulation::SimulationView::view);
    let mut app = App::new();
    LinkVisualSource::register_browser(&mut app);
    app.insert_resource(ClearColor(Color::srgb(0.0, 0.0, 0.0)))
        .add_plugins(EarthSources::this_origin())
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
        .add_plugins(EarthPlugin { view })
        .add_plugins(PagePlugin);
    if simulation.is_none() && address.roll.is_some() {
        let mut globe = app.world_mut().resource_mut::<Globe>();
        globe.pose = address.pose(0.0);
        if let Some(opening) = globe.opening.as_mut() {
            opening.roll = address.roll;
        }
    }
    crate::simulation::SimulationView::install(&mut app, simulation);
    app.run();
}

/// The page around Earth's canvas, as `web/index.html` lays it out.
pub struct PagePlugin;

impl Plugin for PagePlugin {
    fn build(&self, app: &mut App) {
        app.insert_resource(PageScene {
            name: scene_name(),
            pending_camera: page::query("camera").map(|name| Choice {
                name,
                target: page::query("target"),
                option: page::query("option"),
            }),
            selected: None,
            hovered: None,
            labels: page::query("labels").as_deref() == Some("1"),
        })
        .init_resource::<PageCommands>()
        .init_resource::<PageMark>()
        .add_systems(
            Update,
            (read_page, read_scene, page_turns)
                .chain()
                .before(EarthSet::Controls),
        )
        .add_systems(
            Update,
            page_cameras.after(EarthSet::Scene).before(EarthSet::Camera),
        )
        .add_systems(
            Update,
            (page_menu, settle_mark, overlay)
                .chain()
                .after(EarthSet::Anchors),
        )
        .add_systems(
            Update,
            (report, follow_address, progress)
                .chain()
                .after(Tiles3dSet::Drive),
        );
    }
}

/// The commands the page queued this frame, for the systems that take them.
#[derive(Resource, Default)]
struct PageCommands(Vec<String>);

/// The scene as the page shows it: its name, the entity selected and the one under the
/// pointer, and whether every label that fits shows.
#[derive(Resource)]
struct PageScene {
    name: Option<String>,
    /// A camera named in the address which has not yet received its scene entity.
    pending_camera: Option<Choice>,
    selected: Option<EntityId>,
    /// The entity under the pointer, which a click there would select.
    hovered: Option<EntityId>,
    labels: bool,
}

/// The place the search box last flew to, marked with what the person typed: the page's
/// own, not in its address.
#[derive(Resource, Default)]
struct PageMark(Option<Marker>);

struct Marker {
    lat: f64,
    lon: f64,
    /// The surface's height found under it, metres above the ellipsoid.
    alt: f64,
}

impl Marker {
    fn point(&self) -> DVec3 {
        geo::ecef(self.lat, self.lon, self.alt)
    }
}

/// The view the page's query names, or the whole Earth.
fn page_view() -> AddressView {
    let search = web_sys::window()
        .and_then(|window| window.location().search().ok())
        .unwrap_or_default();
    let params = web_sys::UrlSearchParams::new_with_str(&search).ok();
    AddressView::from_query(|key| params.as_ref()?.get(key)).unwrap_or(AddressView {
        view: View::WHOLE_EARTH,
        roll: None,
    })
}

/// The scene the page's query names, which the page joins.
fn scene_name() -> Option<String> {
    page::query("scene").filter(|name| earth_scene::SceneName::parse(name.as_str()).is_ok())
}

fn read_page(mut commands: ResMut<PageCommands>) {
    commands.0 = page::take_commands();
}

/// The messages the page's WebSocket queued since the last frame, oldest first, for the
/// scene. `reset` says the page joined again, and the scene starts over from what it hears
/// next. `resume` says the page was hidden and kept only each entity's newest pose.
fn read_scene(mut inputs: MessageWriter<SceneInput>) {
    let Some(window) = web_sys::window() else {
        return;
    };
    let Ok(queue) = js_sys::Reflect::get(&window, &"earthScene".into()) else {
        return;
    };
    let Ok(queue) = queue.dyn_into::<js_sys::Array>() else {
        return;
    };
    let texts: Vec<String> = queue.iter().filter_map(|value| value.as_string()).collect();
    queue.set_length(0);
    for text in texts {
        if text == "reset" {
            inputs.write(SceneInput::Reset);
            continue;
        }
        if text == "resume" {
            inputs.write(SceneInput::Resume);
            continue;
        }
        match Message::parse(&text) {
            Ok(message) => {
                inputs.write(SceneInput::Message(message));
            }
            Err(error) => warn!("a scene message was not read: {error}"),
        }
    }
}

/// Whether a page command is the camera menu's, which `page_cameras` takes.
fn camera_command(command: &str) -> bool {
    command.starts_with("camera ")
}

/// The page's buttons turn north up or straight down around the centre; its search box
/// flies to the place chosen and marks it. These are the free camera's: they hand a
/// scripted camera back.
fn page_turns(
    mut globe: ResMut<Globe>,
    mut host: ResMut<CameraHost>,
    commands: Res<PageCommands>,
    mut mark: ResMut<PageMark>,
    window: Single<&Window, With<PrimaryWindow>>,
    tiles: PickTiles<'_, '_>,
) {
    let size = Vec2::new(window.width(), window.height());
    let turns: Vec<&String> = commands
        .0
        .iter()
        .filter(|command| !camera_command(command))
        .collect();
    if host.active().is_some() && !turns.is_empty() {
        host.stop();
        globe.fov_deg = FOV_DEG;
    }
    for command in turns {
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
                if !flight.label.is_empty() {
                    page::make_markers(std::slice::from_ref(&flight.label));
                    mark.0 = Some(Marker {
                        lat: view.lat,
                        lon: view.lon,
                        alt: 0.0,
                    });
                }
                (to, seconds, view.alt.is_none().then_some(view))
            }
        };
        if host.focused_vehicle().is_some() {
            host.stop();
            globe.fov_deg = FOV_DEG;
        }
        globe.interrupt();
        globe.zoom = None;
        globe.turn = Some(Turn {
            from,
            to,
            elapsed: 0.0,
            seconds,
            then,
        });
    }
}

/// What `page_cameras` keeps between frames.
#[derive(Default)]
struct CameraState {
    press: Option<Vec2>,
}

/// The camera menu's commands, the camera the address names, selecting an entity with a
/// click, the entity under the pointer, the labels button and `L`, and `C`, which moves to
/// the next camera. A menu entry queues `camera {"name":…,"option":…}` for the selected
/// entity, or `camera {"name":"free"}`.
#[allow(clippy::too_many_arguments)]
fn page_cameras(
    mut shown: ResMut<PageScene>,
    globe: Res<Globe>,
    scene: Res<Scene>,
    host: Res<CameraHost>,
    commands: Res<PageCommands>,
    status: Res<EarthStatus>,
    window: Single<&Window, With<PrimaryWindow>>,
    buttons: Res<ButtonInput<MouseButton>>,
    keys: Res<ButtonInput<KeyCode>>,
    input: Res<EarthInput>,
    capture: Res<ControlCapture>,
    mut requests: MessageWriter<CameraRequest>,
    mut state: Local<CameraState>,
) {
    let size = Vec2::new(window.width(), window.height());
    let pointer_enabled = capture.allows_pointer(*input);
    let keyboard_enabled = capture.allows_keyboard(*input);
    let pointer = window.cursor_position().filter(|_| pointer_enabled);
    let seen = scene.seen();
    if shown
        .selected
        .as_ref()
        .is_some_and(|id| !scene.entities().contains_key(id))
    {
        shown.selected = None;
    }
    let selected = shown.selected.as_ref().map(|id| id.as_str().to_owned());

    // The camera the address names starts once its entity is in the scene.
    if let Some(choice) = shown.pending_camera.clone()
        && choice
            .target
            .as_ref()
            .is_none_or(|target| seen.iter().any(|entity| &entity.id == target))
        && *status == EarthStatus::Ready
    {
        shown.pending_camera = None;
        requests.write(CameraRequest::Start(choice));
    }

    for command in commands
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
                requests.write(CameraRequest::Free);
            }
            Some(name) => {
                requests.write(CameraRequest::Start(Choice {
                    name: name.to_owned(),
                    target: selected.clone(),
                    option: text("option"),
                }));
            }
        }
    }

    // A click selects the entity nearest it, or none.
    let nearest = |at: Vec2| {
        seen.iter()
            .filter_map(|entity| {
                let (x, y) = globe.project(entity.pos, size)?;
                Some((Vec2::new(x, y).distance(at), &entity.id))
            })
            .filter(|(distance, _)| *distance <= SELECT_PX)
            .min_by(|a, b| a.0.total_cmp(&b.0))
            .and_then(|(_, id)| EntityId::parse(id.as_str()).ok())
    };
    if !pointer_enabled || buttons.just_pressed(MouseButton::Left) {
        state.press = pointer;
    }
    if buttons.just_released(MouseButton::Left)
        && let (Some(from), Some(at)) = (state.press.take(), pointer)
        && from.distance(at) < CLICK_PX
    {
        shown.selected = nearest(at);
    }
    // The entity under the pointer, which a click there would select, while no button is
    // held: its label shows.
    let hovered = pointer
        .filter(|_| !buttons.pressed(MouseButton::Left) && !buttons.pressed(MouseButton::Right))
        .and_then(nearest);
    if shown.hovered != hovered {
        shown.hovered = hovered;
    }
    // The labels button, or `L`, turns every label on or off.
    let toggles = commands
        .0
        .iter()
        .filter(|command| command.as_str() == "labels")
        .count()
        + usize::from(keyboard_enabled && keys.just_pressed(KeyCode::KeyL));
    if toggles % 2 == 1 {
        shown.labels = !shown.labels;
    }

    if keyboard_enabled && keys.just_pressed(KeyCode::KeyC) {
        let target = shown.selected.as_ref().map(|id| id.as_str().to_owned());
        let listed = host.choices(&seen, target.as_deref(), &globe.pose, globe.fov_deg);
        let next = match host.active() {
            Some(active) => listed
                .iter()
                .position(|item| &item.choice == active)
                .map_or(0, |index| index + 1),
            None => 0,
        };
        requests.write(match listed.get(next) {
            Some(item) => CameraRequest::Start(item.choice.clone()),
            None => CameraRequest::Free,
        });
    }
}

/// The menu lists the cameras for the selected entity, refreshed when what it would list
/// changes.
fn page_menu(
    shown: Res<PageScene>,
    globe: Res<Globe>,
    scene: Res<Scene>,
    host: Res<CameraHost>,
    mut menu: Local<Option<String>>,
) {
    let seen = scene.seen();
    let target = shown.selected.as_ref().map(|id| id.as_str().to_owned());
    let key = format!(
        "{target:?}|{:?}|{}|{}",
        host.active(),
        host.revision(),
        seen.iter()
            .map(|entity| format!("{}:{}", entity.id, entity.mounts.len()))
            .collect::<Vec<_>>()
            .join(",")
    );
    if menu.as_deref() == Some(key.as_str()) {
        return;
    }
    let listed = host.choices(&seen, target.as_deref(), &globe.pose, globe.fov_deg);
    let mut items = vec![page::MenuItem {
        title: "Free".to_owned(),
        command: r#"camera {"name":"free"}"#.to_owned(),
        current: host.active().is_none(),
    }];
    items.extend(listed.into_iter().map(|item| {
        let command = js_sys::JSON::stringify(&{
            let object = js_sys::Object::new();
            let _ =
                js_sys::Reflect::set(&object, &"name".into(), &item.choice.name.as_str().into());
            if let Some(option) = &item.choice.option {
                let _ = js_sys::Reflect::set(&object, &"option".into(), &option.as_str().into());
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
    *menu = Some(key);
}

/// The search's mark sits on the surface found beneath it.
fn settle_mark(
    globe: Res<Globe>,
    mut mark: ResMut<PageMark>,
    time: Res<Time>,
    tiles: PickTiles<'_, '_>,
    mut since: Local<f32>,
) {
    *since += time.delta_secs();
    if *since < SURFACE_EVERY_S {
        return;
    }
    *since = 0.0;
    if let Some((lat, lon)) = mark.0.as_ref().map(|mark| (mark.lat, mark.lon))
        && let Some(alt) = surface_under(&globe, &tiles, lat, lon)
        && let Some(mark) = mark.0.as_mut()
    {
        mark.alt = alt;
    }
}

/// The page over the canvas: the search's mark and the scene's entities where their points
/// fall, the compass needle.
#[allow(clippy::too_many_arguments)]
fn overlay(
    globe: Res<Globe>,
    scene: Res<Scene>,
    shown: Res<PageScene>,
    mark: Res<PageMark>,
    window: Single<&Window, With<PrimaryWindow>>,
    mut heading_shown: Local<Option<f64>>,
    mut entities_shown: Local<BTreeSet<String>>,
    mut labels_shown: Local<BTreeSet<String>>,
    mut labels_button: Local<Option<bool>>,
) {
    let size = Vec2::new(window.width(), window.height());
    if let Some(mark) = &mark.0 {
        page::place_marker(0, globe.project(mark.point(), size));
    }
    // Each entity's point on the screen, then the labels that fit without covering another.
    let placed: Vec<_> = scene
        .entities()
        .iter()
        .map(|(id, tracked)| {
            let at = tracked
                .world()
                .and_then(|(pos, _)| globe.project(pos, size));
            (id, tracked, at, shown.selected.as_ref() == Some(id))
        })
        .collect();
    let candidates: Vec<labels::Candidate> = placed
        .iter()
        .filter_map(|(id, tracked, at, selected)| {
            let text = tracked.described().label.as_deref().unwrap_or(id.as_str());
            Some(labels::Candidate {
                id: id.as_str(),
                at: (*at)?,
                size: page::label_size(id.as_str(), text)?,
                selected: *selected,
                hovered: shown.hovered.as_ref() == Some(*id),
                distance: tracked
                    .world()
                    .map_or(f64::MAX, |(pos, _)| (pos - globe.pose.pos).length()),
            })
        })
        .collect();
    let fitting = labels::fitting(&candidates, &labels_shown, shown.labels);
    if *labels_button != Some(shown.labels) {
        page::set_labels_button(shown.labels);
        *labels_button = Some(shown.labels);
    }
    let mut now_shown = BTreeSet::new();
    for (id, tracked, at, selected) in &placed {
        let tint = tracked.described().tint.map(|tint| tint.to_string());
        page::place_entity(
            id.as_str(),
            tracked.described().label.as_deref(),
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
fn report(status: Res<EarthStatus>, mut shown: Local<Option<EarthStatus>>) {
    if *shown == Some(*status) {
        return;
    }
    if shown.is_none() {
        console("started", None);
    }
    *shown = Some(*status);
    match *status {
        EarthStatus::Streaming => console("streaming", None),
        EarthStatus::Ready => {
            page::set_state("ready");
            console("ready", None);
        }
        EarthStatus::Failed => {
            page::set_state("terrain-unavailable");
            console("terrain-unavailable", None);
        }
        EarthStatus::Started | EarthStatus::Opening => {}
    }
}

/// Keep the address bar on the current view, so a copied address opens it: the point at
/// the centre of the screen, or the page's own view until the person moves.
#[allow(clippy::too_many_arguments)]
fn follow_address(
    globe: Res<Globe>,
    time: Res<Time>,
    tiles: PickTiles<'_, '_>,
    shown: Res<PageScene>,
    host: Res<CameraHost>,
    mut since: Local<f32>,
    mut written: Local<Option<String>>,
    mut previous: Local<Option<(Pose, AddressView)>>,
    mut search: Local<Option<bool>>,
    mut simulation_address: Local<Option<bool>>,
) {
    if *simulation_address
        .get_or_insert_with(|| page::query("run").is_some() || page::query("recording").is_some())
    {
        return;
    }
    *since += time.delta_secs();
    let copy = page::copy_pending();
    if *since < ADDRESS_EVERY_S && !copy {
        return;
    }
    *since = 0.0;
    let mut view = match &globe.opening {
        Some(opening) => {
            *previous = None;
            AddressView {
                view: opening.view,
                roll: opening.roll,
            }
        }
        None => {
            if let Some((pose, view)) = *previous
                && globe.pose.same_address_pose(&pose)
            {
                view
            } else {
                let Some(view) = address_view(&globe, &tiles) else {
                    return;
                };
                *previous = Some((globe.pose, view));
                view
            }
        }
    };
    let encode = |value: &str| -> String {
        js_sys::encode_uri_component(value)
            .as_string()
            .unwrap_or_default()
    };
    // A running scene camera's own choice determines its orientation on reload.
    // The extra free-camera rotation is needed only when there is no such choice.
    let choice = host.active().or(shown.pending_camera.as_ref());
    if choice.is_some() {
        view.roll = None;
    }
    let mut query = view.query();
    if let Some(name) = &shown.name {
        query.push_str(&format!("&scene={}", encode(name)));
    }
    if let Some(choice) = choice {
        query.push_str(&format!("&camera={}", encode(&choice.name)));
        if let Some(target) = &choice.target {
            query.push_str(&format!("&target={}", encode(target)));
        }
        if let Some(option) = &choice.option {
            query.push_str(&format!("&option={}", encode(option)));
        }
    }
    if shown.labels {
        query.push_str("&labels=1");
    }
    // The search box, shown when the page opened with it.
    if *search.get_or_insert_with(|| page::query("search").as_deref() == Some("1")) {
        query.push_str("&search=1");
    }
    if written.as_deref() != Some(query.as_str()) {
        let Some(history) = web_sys::window().and_then(|window| window.history().ok()) else {
            return;
        };
        if history
            .replace_state_with_url(&JsValue::NULL, "", Some(&format!("?{query}")))
            .is_err()
        {
            return;
        }
        *written = Some(query);
    }
    if copy {
        page::complete_copy();
    }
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
    page::set_terrain_refining(active);
    let list = |values: &[u32]| {
        values
            .iter()
            .map(u32::to_string)
            .collect::<Vec<_>>()
            .join(",")
    };
    let message = format!(
        r#"{{"earthViewerProgress":{{"t":{:.2},"rendered":[{}],"inFlight":{},"waiting":[{}],"covered":{},"gaps":{},"resident":{},"residentMB":{:.1},"cpuMB":{:.1}}}}}"#,
        time.elapsed_secs(),
        list(&stats.rendered_by_depth),
        stats.in_flight,
        list(&stats.waiting),
        stats.covered,
        stats.gaps,
        stats.resident,
        sets.resident_content_bytes() as f64 / 1e6,
        sets.resident_cpu_bytes() as f64 / 1e6,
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
