//! Earth's host projection of one caller-authorized Sim view.
mod inspection;

use bevy::{
    camera::{Camera3dDepthLoadOp, visibility::RenderLayers},
    core_pipeline::tonemapping::{DebandDither, Tonemapping},
    ecs::schedule::common_conditions::{resource_added, resource_exists},
    light::{CascadeShadowConfigBuilder, NotShadowCaster},
    math::{DVec2, DVec3},
    prelude::*,
    render::view::Msaa,
};
use veoveo_mcp_sim::api::{
    assembly::{PartGeometry, PartLayout},
    live::{GeographicAnchor, LiveCursor, ObservationFrame, ObservationState, RunObservations},
    replay::Replay,
};
use veoveo_mcp_sim::link_visuals::{self, LinkVisualPlugin, LinkVisualStatus};
use wasm_bindgen::{JsCast, JsValue};

use crate::{
    EarthCamera, EarthSet, EarthStatus, GeoAnchor, SceneClock, SceneInput, View, attitude,
    cameras::CameraHost,
    geo,
    globe::{FOV_DEG, Globe},
    input::ControlCapture,
    scene::Sun,
    simulation_guides::{RouteGuide, show_by_default},
    simulation_shadows::{self, CASTER_LAYER, SimulationShadows},
    simulation_window::{
        CssRect, FinalWindow, SimulationViewport, VehicleBounds, decode_live, event_status,
        finish_live, focus_heading, next_event_tick,
    },
};
use inspection::InspectionCollider;

const TINTS: [Color; 4] = [
    Color::srgb(0.16, 0.80, 0.71),
    Color::srgb(0.98, 0.58, 0.22),
    Color::srgb(0.55, 0.71, 1.0),
    Color::srgb(0.94, 0.53, 0.73),
];
/// Separate from Earth's ordinary layer and the tiles' surface-depth pass.
const SIMULATION_LAYER: usize = 8;
const CAMERA_SELECT: &str = "simulation-camera";

#[derive(Component)]
struct SimulationCamera;

#[derive(Component)]
struct SimulationMesh;

#[derive(Component)]
struct RouteGuides;

#[derive(Resource)]
pub(crate) struct SimulationView {
    source: Source,
    sample: f64,
    playing: bool,
    live_cursor: LiveCursor,
    final_has_frames: bool,
    displayed_tick: Option<u32>,
}

#[derive(Resource)]
struct AwaitingLive;

enum Source {
    Recording(Replay),
    Live(RunObservations),
}

#[derive(Component)]
enum Part {
    Rover(usize),
    Link(usize),
    Guide(usize, RouteGuide),
}

impl SimulationView {
    pub(crate) fn from_page() -> Option<Self> {
        let latest = take_text("earthSimulationData");
        let mut final_has_frames = false;
        let source = match read_text("earthSimulationMode")?.as_str() {
            "replay" => Source::Recording(Replay::read(latest?.as_bytes()).ok()?),
            "live" if !live_unavailable() => {
                let run = read_text("earthSimulationRun")?;
                let parse = |data: &str| active_window(data, &run);
                let mut initialized = take_text("earthSimulationBootstrap")
                    .as_deref()
                    .and_then(parse);
                let accepted_latest = latest.as_deref().and_then(parse).is_some_and(|latest| {
                    if let Some(current) = &mut initialized {
                        current.update_window(latest)
                    } else {
                        initialized = Some(latest);
                        true
                    }
                });
                if let Some(data) = take_text("earthSimulationFinal") {
                    let (outcome, initial) =
                        finish_live(&data, &run, TINTS.len(), initialized.as_mut());
                    report_final(&run, outcome);
                    match outcome {
                        FinalWindow::Recorded => {
                            initialized = initial.or(initialized);
                            final_has_frames = true;
                        }
                        FinalWindow::Observed => {}
                        _ => return None,
                    }
                } else if accepted_latest && let Some(current) = &initialized {
                    accept_live(current);
                }
                Source::Live(initialized?)
            }
            _ => return None,
        };
        let sample = match (&source, take_text("earthSimulationInitialTick")) {
            (Source::Recording(replay), Some(tick)) => {
                let tick = tick.parse::<u32>().ok()?;
                if tick > replay.last_tick() {
                    return None;
                }
                f64::from(tick)
            }
            _ => 0.0,
        };
        let simulation = Self {
            source,
            sample,
            playing: false,
            live_cursor: LiveCursor::default(),
            final_has_frames,
            displayed_tick: None,
        };
        simulation.anchor()?;
        simulation.frame()?;
        let vehicles = simulation.layouts().len();
        if !(1..=TINTS.len()).contains(&vehicles) {
            return None;
        }
        Some(simulation)
    }

    pub(crate) fn view(&self) -> View {
        let anchor = self.anchor().expect("initialized geographic simulation");
        let aspect = css_rect("globe").map_or(1.0, CssRect::aspect);
        self.overview(anchor, aspect)
            .expect("initialized simulation vehicles")
    }

    fn overview(&self, anchor: &GeographicAnchor, aspect: f64) -> Option<View> {
        Some(
            self.vehicle_bounds(|point| point, true)?
                .opening_view(anchor, aspect),
        )
    }

    fn displayed_frame(&self) -> Option<&ObservationFrame> {
        self.frame()
            .filter(|frame| Some(frame.tick) == self.displayed_tick)
    }

    fn camera_options(&self) {
        let Some(select) = element(CAMERA_SELECT) else {
            return;
        };
        let Some(document) = select.owner_document() else {
            return;
        };
        let labels: Vec<_> = match &self.source {
            Source::Recording(replay) => replay
                .vehicles
                .iter()
                .map(|vehicle| &vehicle.entity)
                .collect(),
            Source::Live(live) => live
                .vehicles
                .iter()
                .map(|vehicle| &vehicle.entity)
                .collect(),
        };
        for (index, label) in labels.into_iter().enumerate() {
            let Ok(option) = document.create_element("option") else {
                return;
            };
            let _ = option.set_attribute("value", &index.to_string());
            option.set_text_content(Some(label));
            let _ = select.append_child(&option);
        }
        let _ = select.remove_attribute("disabled");
    }

    fn focus_bounds(&self, index: usize) -> Option<VehicleBounds> {
        let frame = self.displayed_frame()?;
        let layouts = self.layouts();
        let (half, assembly) = *layouts.get(index)?;
        let root = frame.poses.get(index)?;
        let mut bounds = VehicleBounds::new();
        bounds.include(
            DVec3::from_array(root.translation_m.map(f64::from)),
            DVec3::from_array(half.map(f64::from)).length(),
        );
        let first: usize = layouts[..index].iter().map(|(_, links)| links.len()).sum();
        let poses = frame.part_poses.get(first..first + assembly.len())?;
        for (part, pose) in assembly.iter().zip(poses) {
            bounds.focus_part(part, pose);
        }
        Some(bounds)
    }

    pub(crate) fn focus_target(&self, index: usize) -> Option<DVec3> {
        Some(self.focus_bounds(index)?.centre(self.anchor()?))
    }

    fn vehicle_bounds(
        &self,
        project: impl Fn(DVec3) -> DVec3,
        include_routes: bool,
    ) -> Option<VehicleBounds> {
        let frame = self.frame()?;
        let layouts = self.layouts();
        let mut bounds = VehicleBounds::new();
        for (index, (pose, (half, _))) in frame.poses.iter().zip(&layouts).enumerate() {
            let position = DVec3::from_array(pose.translation_m.map(f64::from));
            bounds.include(
                project(position),
                DVec3::from_array(half.map(f64::from)).length(),
            );
            if include_routes && let Some((_, end)) = self.route(index, frame.tick) {
                bounds.include_nearby_destination(position, end);
            }
        }
        for (part, pose) in layouts
            .into_iter()
            .flat_map(|(_, parts)| parts)
            .zip(&frame.part_poses)
        {
            let position = Vec3::from_array(pose.translation_m);
            let rotation = Quat::from_array(pose.rotation_xyzw);
            let centre = position + rotation * Vec3::from_array(part.collider_pose.translation_m);
            let radius = match part.geometry {
                PartGeometry::Cuboid { half_extents_m } => {
                    Vec3::from_array(half_extents_m).length()
                }
                PartGeometry::Cylinder {
                    radius_m,
                    half_length_m,
                } => radius_m.hypot(half_length_m),
            };
            bounds.include(project(centre.as_dvec3()), f64::from(radius));
            if let Some(visual) = &part.visual {
                let origin = position + rotation * Vec3::from_array(visual.origin.translation_m);
                bounds.include(project(origin.as_dvec3()), f64::from(radius));
            }
        }
        Some(bounds)
    }

    pub(crate) fn install(app: &mut App, initial: Option<Self>) {
        let inspectable = initial.as_ref().is_some_and(|view| {
            matches!(&view.source, Source::Recording(replay) if replay.vehicles.iter().any(|vehicle| !vehicle.parts.is_empty()))
        });
        if let Some(view) = initial {
            app.insert_resource(view);
        } else if read_text("earthSimulationMode").as_deref() == Some("live") && !live_unavailable()
        {
            app.insert_resource(AwaitingLive);
        } else {
            return;
        }
        simulation_shadows::install(app);
        app.add_plugins(LinkVisualPlugin)
            .add_systems(
                Update,
                (
                    camera_input,
                    wait_for_live.run_if(resource_exists::<AwaitingLive>),
                    spawn.run_if(resource_added::<SimulationView>),
                    update.run_if(resource_exists::<SimulationView>),
                    show_guides.run_if(resource_exists::<SimulationView>),
                )
                    .chain()
                    .before(EarthSet::Controls)
                    .before(EarthSet::Scene),
            )
            .add_systems(
                Update,
                (
                    frame_vehicles
                        .after(EarthSet::Scene)
                        .before(EarthSet::Camera),
                    sync_view.after(EarthSet::Camera).before(EarthSet::Anchors),
                    show_camera_choice.after(EarthSet::Camera),
                    show_appearance.after(EarthSet::Anchors),
                )
                    .run_if(resource_exists::<SimulationView>),
            );
        if inspectable {
            inspection::install(app);
        }
    }

    fn anchor(&self) -> Option<&GeographicAnchor> {
        match &self.source {
            Source::Recording(replay) => replay.geographic_anchor.as_ref(),
            Source::Live(observations) => observations.geographic_anchor.as_ref(),
        }
    }

    fn frame(&self) -> Option<&ObservationFrame> {
        match &self.source {
            Source::Recording(replay) => Some(replay.frame(self.sample.floor() as u32)),
            Source::Live(observations) => self
                .live_cursor
                .select(observations)
                .map(|sample| sample.frame),
        }
    }

    fn layouts(&self) -> Vec<([f32; 3], &[PartLayout])> {
        match &self.source {
            Source::Recording(replay) => replay
                .vehicles
                .iter()
                .map(|vehicle| (vehicle.half_extents_m, vehicle.parts.as_slice()))
                .collect(),
            Source::Live(observations) => observations
                .vehicles
                .iter()
                .map(|vehicle| (vehicle.half_extents_m, vehicle.parts.as_slice()))
                .collect(),
        }
    }

    fn route(&self, index: usize, tick: u32) -> Option<([f32; 2], [f32; 2])> {
        match &self.source {
            Source::Recording(replay) => {
                let vehicle = replay.vehicles.get(index)?;
                Some((vehicle.start_xz_m, replay.destination(vehicle, tick)))
            }
            Source::Live(observations) => {
                let vehicle = observations.vehicles.get(index)?;
                Some((vehicle.start_xz_m, observations.destination(vehicle, tick)?))
            }
        }
    }
}

fn live_unavailable() -> bool {
    read_value("earthSimulationUnavailable").and_then(|value| value.as_bool()) == Some(true)
}

fn camera_input(mut capture: ResMut<ControlCapture>) {
    let captured = |key| read_value(key).and_then(|value| value.as_bool()) == Some(true);
    capture.set_if_neq(ControlCapture {
        pointer: captured("earthSimulationPointerCaptured"),
        keyboard: captured("earthSimulationKeyboardCaptured"),
    });
}

fn wait_for_live(mut commands: Commands, mut globe: ResMut<Globe>) {
    if live_unavailable() {
        commands.remove_resource::<AwaitingLive>();
    } else if let Some(view) = SimulationView::from_page() {
        if !globe.manually_positioned {
            globe.simulation_overview(view.view());
        }
        commands.remove_resource::<AwaitingLive>();
        commands.insert_resource(view);
    }
}

fn frame_vehicles(
    view: Res<SimulationView>,
    mut globe: ResMut<Globe>,
    mut host: ResMut<CameraHost>,
    camera: Single<(&Camera, &Projection), With<EarthCamera>>,
) {
    let command = take_text("earthSimulationCameraCommand");
    if live_unavailable() {
        if host.focused_vehicle().is_some() {
            host.stop();
            globe.fov_deg = FOV_DEG;
        }
        return;
    }
    if command.is_none() && (globe.manually_positioned || host.running()) {
        return;
    }
    let (camera, projection) = camera.into_inner();
    let (Some(viewport), Projection::Perspective(lens), Some(anchor)) =
        (simulation_viewport(camera), projection, view.anchor())
    else {
        return;
    };
    if let (Some(command), Some(frame)) = (command.as_deref(), view.displayed_frame()) {
        match command {
            "all" => {
                if let Some(overview) = view.overview(anchor, viewport.size.x / viewport.size.y) {
                    host.stop();
                    globe.simulation_overview(overview);
                }
            }
            "free" => {
                host.stop();
                globe.fov_deg = FOV_DEG;
                globe.interrupt();
            }
            slot => {
                if let Ok(index) = slot.parse::<usize>()
                    && let Some(bounds) = view.focus_bounds(index)
                    && let Some(chassis) = frame.poses.get(index)
                {
                    let (range, limits) = viewport.focus_range(&bounds, FOV_DEG.to_radians());
                    let (current_heading, _, _) = attitude::of_camera(&globe.pose);
                    let overview_chassis =
                        (!globe.manually_positioned && !host.running()).then(|| {
                            let articulated = view
                                .layouts()
                                .get(index)
                                .is_some_and(|(_, parts)| !parts.is_empty());
                            (chassis.rotation_xyzw, articulated)
                        });
                    let heading = focus_heading(current_heading, overview_chassis);
                    if host.start_focus(index, heading, range, limits).is_ok() {
                        globe.interrupt();
                    }
                }
            }
        }
    }
    if globe.manually_positioned || host.running() {
        return;
    }
    let pose = globe.pose;
    let ecef_from_local = geo::anchor_to_ecef(anchor.latitude, anchor.longitude);
    let origin = geo::ecef(anchor.latitude, anchor.longitude, anchor.ellipsoid_height_m);
    let to_camera = pose.rot.inverse();
    let Some(bounds) = view.vehicle_bounds(
        |point| to_camera * (ecef_from_local * point + (origin - pose.pos)),
        false,
    ) else {
        return;
    };

    if let Some(position) = bounds.adjusted_eye(
        pose,
        viewport,
        globe.fov_deg.to_radians(),
        f64::from(lens.near),
        false,
    ) {
        globe.pose.pos = position;
    }
}

pub(crate) fn simulation_viewport(camera: &Camera) -> Option<SimulationViewport> {
    SimulationViewport::from_canvas(
        css_rect("globe")?,
        camera.physical_target_size()?,
        camera.physical_viewport_rect()?,
        css_rect("controls"),
        css_rect("simulation"),
    )
}

fn css_rect(id: &str) -> Option<CssRect> {
    let rect = element(id)?.get_bounding_client_rect();
    CssRect::new(
        DVec2::new(rect.x(), rect.y()),
        DVec2::new(rect.width(), rect.height()),
    )
}

fn show_camera_choice(
    view: Res<SimulationView>,
    globe: Res<Globe>,
    host: Res<CameraHost>,
    mut previous: Local<Option<(Option<usize>, bool)>>,
) {
    if view.displayed_tick.is_none() {
        *previous = None;
        return;
    }
    let current = (host.focused_vehicle(), globe.manually_positioned);
    if *previous == Some(current) {
        return;
    }
    let Some(select) = element(CAMERA_SELECT) else {
        return;
    };
    let choice = if let Some(index) = current.0 {
        index.to_string()
    } else if current.1 {
        "free".to_owned()
    } else {
        "all".to_owned()
    };
    let _ = js_sys::Reflect::set(&select, &"value".into(), &JsValue::from_str(&choice));
    *previous = Some(current);
}

fn spawn(
    mut commands: Commands,
    view: Res<SimulationView>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
    assets: Res<AssetServer>,
    sun: Single<Entity, With<Sun>>,
    mut shadows: ResMut<SimulationShadows>,
) {
    let anchor = view.anchor().expect("initialized geographic simulation");
    let layouts = view.layouts();
    shadows.visuals = layouts
        .iter()
        .flat_map(|(_, parts)| parts.iter())
        .filter(|part| part.visual.is_some())
        .count();
    if let Some(input) = element("simulation-show-routes") {
        let show = show_by_default(layouts.iter().map(|(_, assembly)| !assembly.is_empty()));
        let _ = js_sys::Reflect::set(&input, &"checked".into(), &JsValue::from_bool(show));
    }
    let run = match &view.source {
        Source::Recording(replay) => {
            inspection::show_links(replay);
            replay.invocation
        }
        Source::Live(observations) => observations.run,
    };
    let line = meshes.add(Cuboid::from_size(Vec3::ONE));
    let ring = meshes.add(Annulus::new(0.84, 1.0));
    commands.entity(*sun).insert((
        RenderLayers::layer(0).with(SIMULATION_LAYER),
        CascadeShadowConfigBuilder {
            num_cascades: 2,
            first_cascade_far_bound: 12.0,
            maximum_distance: 48.0,
            ..default()
        }
        .build(),
    ));
    commands.spawn((
        SimulationCamera,
        Camera3d {
            depth_load_op: Camera3dDepthLoadOp::Clear(0.0),
            ..default()
        },
        Camera {
            order: 1,
            is_active: false,
            clear_color: ClearColorConfig::None,
            ..default()
        },
        Transform::IDENTITY,
        Tonemapping::None,
        DebandDither::Disabled,
        Msaa::Off,
        RenderLayers::layer(SIMULATION_LAYER),
    ));
    commands
        .spawn(GeoAnchor {
            lat: anchor.latitude,
            lon: anchor.longitude,
            height: anchor.ellipsoid_height_m,
        })
        .with_children(|children| {
            let guides = children
                .spawn((RouteGuides, Transform::IDENTITY, Visibility::Hidden))
                .id();
            let mut part_index = 0;
            for (index, (half, assembly)) in layouts.into_iter().enumerate() {
                let material = materials.add(StandardMaterial {
                    base_color: TINTS[index],
                    unlit: true,
                    ..default()
                });
                if assembly.is_empty() {
                    children.spawn((
                        Part::Rover(index),
                        SimulationMesh,
                        NotShadowCaster,
                        RenderLayers::layer(SIMULATION_LAYER),
                        Mesh3d(meshes.add(Cuboid::from_size(Vec3::from_array(half) * 2.0))),
                        MeshMaterial3d(material.clone()),
                        Transform::default(),
                        Visibility::Hidden,
                    ));
                }
                for part in assembly {
                    let (mesh, surface) = match part.geometry {
                        PartGeometry::Cuboid { half_extents_m } => (
                            meshes.add(Cuboid::from_size(Vec3::from_array(half_extents_m) * 2.0)),
                            material.clone(),
                        ),
                        PartGeometry::Cylinder {
                            radius_m,
                            half_length_m,
                        } => (
                            meshes.add(Cylinder::new(radius_m, half_length_m * 2.0)),
                            materials.add(StandardMaterial {
                                base_color: Color::srgb(0.22, 0.25, 0.29),
                                unlit: true,
                                ..default()
                            }),
                        ),
                    };
                    let link = children
                        .spawn((
                            Part::Link(part_index),
                            Transform::default(),
                            Visibility::Hidden,
                        ))
                        .id();
                    let mut commands = children.commands();
                    let collider = commands
                        .spawn((
                            ChildOf(link),
                            SimulationMesh,
                            NotShadowCaster,
                            RenderLayers::layer(SIMULATION_LAYER),
                            Mesh3d(mesh),
                            MeshMaterial3d(surface),
                            Transform::from_translation(Vec3::from_array(
                                part.collider_pose.translation_m,
                            ))
                            .with_rotation(Quat::from_array(part.collider_pose.rotation_xyzw)),
                        ))
                        .id();
                    if let Some(visual) = &part.visual {
                        link_visuals::attach(
                            &mut commands,
                            Some(&assets),
                            run,
                            visual,
                            link,
                            collider,
                        );
                    }
                    if matches!(&view.source, Source::Recording(_)) {
                        commands.entity(link).insert(InspectionCollider(collider));
                    }
                    part_index += 1;
                }
                if let Some([segment, destination]) = RouteGuide::for_vehicle(half) {
                    let surface = materials.add(StandardMaterial {
                        base_color: TINTS[index].with_alpha(0.38),
                        alpha_mode: AlphaMode::Blend,
                        unlit: true,
                        ..default()
                    });
                    for (guide, mesh) in [(segment, line.clone()), (destination, ring.clone())] {
                        children.commands().spawn((
                            ChildOf(guides),
                            Part::Guide(index, guide),
                            SimulationMesh,
                            NotShadowCaster,
                            RenderLayers::layer(SIMULATION_LAYER),
                            Mesh3d(mesh),
                            MeshMaterial3d(surface.clone()),
                            Transform::default(),
                            Visibility::Hidden,
                        ));
                    }
                }
            }
        });
}

fn show_guides(mut visibility: Single<&mut Visibility, With<RouteGuides>>) {
    let frame_visible =
        element("simulation-display").is_some_and(|display| !display.has_attribute("hidden"));
    visibility.set_if_neq(if frame_visible && checked("simulation-show-routes") {
        Visibility::Inherited
    } else {
        Visibility::Hidden
    });
}

fn show_display_controls(show: bool) {
    if let Some(display) = element("simulation-display")
        && display.has_attribute("hidden") == show
    {
        let _ = display.toggle_attribute_with_force("hidden", !show);
    }
}

fn show_appearance(status: Res<LinkVisualStatus>) {
    let message = if live_unavailable() {
        ""
    } else if status.unavailable > 0 {
        "Some vehicle visuals are unavailable. Showing collision shapes."
    } else if status.pending > 0 {
        "Loading vehicle visuals…"
    } else {
        ""
    };
    if let Some(element) = element("simulation-appearance") {
        if element.text_content().as_deref() != Some(message) {
            element.set_text_content(Some(message));
        }
        let _ = element.toggle_attribute_with_force("hidden", message.is_empty());
    }
}

#[allow(clippy::type_complexity)]
fn sync_view(
    earth: Single<
        (&Camera, &Transform, &Projection, &mut RenderLayers),
        (With<EarthCamera>, Without<SimulationCamera>),
    >,
    overlay: Single<
        (&mut Camera, &mut Transform, &mut Projection),
        (With<SimulationCamera>, Without<EarthCamera>),
    >,
    sun: Single<(&mut DirectionalLight, &mut RenderLayers), (With<Sun>, Without<EarthCamera>)>,
    mut meshes: Query<
        &mut RenderLayers,
        (With<SimulationMesh>, Without<EarthCamera>, Without<Sun>),
    >,
    (status, visuals, mut shadows): (
        Res<EarthStatus>,
        Res<LinkVisualStatus>,
        ResMut<SimulationShadows>,
    ),
    mut previous_layers: Local<Option<(usize, bool)>>,
) {
    let through_terrain = checked("simulation-through-terrain");
    let ready = *status == EarthStatus::Ready && !live_unavailable();
    let normal_depth = ready && !through_terrain;
    let layer = if normal_depth { 0 } else { SIMULATION_LAYER };
    // The binding status first describes this simulation after its first PostUpdate.
    let active = shadows.update(
        normal_depth && previous_layers.is_some(),
        visuals.pending,
        visuals.unavailable,
    );
    let (base_camera, base_transform, base_projection, mut view_layers) = earth.into_inner();
    if *previous_layers != Some((layer, active)) {
        let (mut light, mut sun_layers) = sun.into_inner();
        light.shadow_maps_enabled = active;
        sun_layers.set_if_neq(if active {
            RenderLayers::layer(CASTER_LAYER)
        } else {
            RenderLayers::layer(0).with(SIMULATION_LAYER)
        });
        view_layers.set_if_neq(if active {
            RenderLayers::layer(0).with(CASTER_LAYER)
        } else {
            RenderLayers::default()
        });
        for mut layers in &mut meshes {
            // The admitted GLB children mirror the collider's layers in LinkVisualPlugin.
            layers.set_if_neq(if active {
                RenderLayers::layer(layer).with(CASTER_LAYER)
            } else {
                RenderLayers::layer(layer)
            });
        }
        *previous_layers = Some((layer, active));
    }

    let (mut camera, mut transform, mut projection) = overlay.into_inner();
    camera.is_active = ready && through_terrain;
    if camera.is_active {
        camera.viewport.clone_from(&base_camera.viewport);
        transform.set_if_neq(*base_transform);
        *projection = base_projection.clone();
    }
}

fn update(
    mut view: ResMut<SimulationView>,
    time: Res<Time>,
    mut clock: ResMut<SceneClock>,
    mut cuts: MessageWriter<SceneInput>,
    mut parts: Query<(&Part, &mut Transform, &mut Visibility)>,
) {
    let view = view.as_mut();
    if !live_unavailable()
        && let Source::Live(current) = &mut view.source
    {
        if let Some(next) = take_text("earthSimulationData")
            .as_deref()
            .and_then(|data| active_window(data, &current.run.to_string()))
            && current.update_window(next)
        {
            accept_live(current);
        }
        if let Some(data) = take_text("earthSimulationFinal") {
            let run = current.run.to_string();
            let (outcome, _) = finish_live(&data, &run, TINTS.len(), Some(current));
            view.final_has_frames = outcome == FinalWindow::Recorded;
            report_final(&run, outcome);
        }
    }
    if live_unavailable() {
        show_display_controls(false);
        show_event_control(false);
        if view.displayed_tick.take().is_some()
            && let Some(select) = element(CAMERA_SELECT)
        {
            select.set_text_content(None);
            let _ = select.set_attribute("disabled", "");
        }
        if let Source::Live(observation) = &mut view.source {
            observation.ground = None;
            observation.meaning = None;
            observation.frames.clear();
            observation.routes.clear();
            observation.vehicles.clear();
            observation.first_tick = None;
            observation.last_tick = None;
        }
        for (_, _, mut visibility) in &mut parts {
            visibility.set_if_neq(Visibility::Hidden);
        }
        return;
    }

    let command = take_text("earthSimulationCommand");
    let mut cut = false;
    let current_tick = view.sample.floor() as u32;
    match &mut view.source {
        Source::Recording(replay) => {
            let last = replay.last_tick();
            let rate = replay.ticks_per_second;
            let seek = command.as_deref().and_then(|command| {
                if command == "event" {
                    next_event_tick(
                        replay.observations.iter().map(|event| event.tick),
                        current_tick,
                        0..=last,
                    )
                } else {
                    command.strip_prefix("seek:")?.parse::<u32>().ok()
                }
            });
            if let Some(tick) = seek {
                view.sample = f64::from(tick.min(last));
                view.playing = false;
                cut = true;
            } else if command.as_deref() == Some("play") {
                if current_tick == last {
                    view.sample = 0.0;
                    cut = true;
                }
                view.playing = !view.playing;
            }
            if view.playing {
                view.sample += time.delta_secs_f64() * f64::from(rate);
                if view.sample >= f64::from(last) {
                    view.sample = f64::from(last);
                    view.playing = false;
                }
            }
        }
        Source::Live(current) => {
            if read_value("earthSimulationReconnecting").and_then(|value| value.as_bool())
                == Some(true)
            {
                show_event_control(false);
                return;
            }
            let seek = command.as_deref().and_then(|command| {
                if command == "event" {
                    let (first, last) = (current.first_tick?, current.last_tick?);
                    let shown = view.live_cursor.select(current)?.frame.tick;
                    next_event_tick(
                        current
                            .vehicles
                            .iter()
                            .filter_map(|vehicle| vehicle.observed_tick),
                        shown,
                        first..=last,
                    )
                } else {
                    command.strip_prefix("seek:")?.parse::<u32>().ok()
                }
            });
            if let Some(tick) = seek {
                view.live_cursor.seek(current, tick);
                cut = true;
            } else if command.as_deref() == Some("play") {
                view.live_cursor.toggle(current);
                cut = true;
            }
        }
    }
    let Some(frame) = view.frame() else {
        show_display_controls(false);
        show_event_control(false);
        return;
    };
    show_display_controls(true);
    let tick = frame.tick;
    let rate = match &view.source {
        Source::Recording(replay) => replay.ticks_per_second,
        Source::Live(observation) => observation.ticks_per_second,
    };
    let now = f64::from(tick) / f64::from(rate);
    *clock = SceneClock::At(now);
    if cut {
        cuts.write(SceneInput::Replace {
            t: now,
            messages: Vec::new(),
        });
    }
    for (part, mut transform, mut visibility) in &mut parts {
        match *part {
            Part::Rover(index) => {
                let Some(pose) = frame.poses.get(index) else {
                    visibility.set_if_neq(Visibility::Hidden);
                    continue;
                };
                transform.translation = Vec3::from_array(pose.translation_m);
                transform.rotation = Quat::from_array(pose.rotation_xyzw);
            }
            Part::Link(index) => {
                let Some(pose) = frame.part_poses.get(index) else {
                    visibility.set_if_neq(Visibility::Hidden);
                    continue;
                };
                transform.translation = Vec3::from_array(pose.translation_m);
                transform.rotation = Quat::from_array(pose.rotation_xyzw);
            }
            Part::Guide(index, guide) => {
                let route = frame.poses.get(index).and_then(|_| view.route(index, tick));
                let Some(position) = guide.transform(route) else {
                    visibility.set_if_neq(Visibility::Hidden);
                    continue;
                };
                transform.set_if_neq(position);
            }
        }
        visibility.set_if_neq(Visibility::Inherited);
    }
    show_status(view, tick);
    if view.displayed_tick.replace(tick).is_none() {
        view.camera_options();
    }
}

fn active_window(data: &str, run: &str) -> Option<RunObservations> {
    decode_live(data, run, TINTS.len()).filter(|next| next.state == ObservationState::Advancing)
}

fn report_final(run: &str, outcome: FinalWindow) {
    if let Some(finish) = read_value("earthSimulationFinished")
        .and_then(|value| value.dyn_into::<js_sys::Function>().ok())
    {
        let outcome = match outcome {
            FinalWindow::Recorded => "recorded",
            FinalWindow::Observed => "observed",
            FinalWindow::Empty => "empty",
            FinalWindow::Local => "local",
            FinalWindow::Refused => "refused",
        };
        let _ = finish.call2(
            &JsValue::UNDEFINED,
            &JsValue::from_str(run),
            &JsValue::from_str(outcome),
        );
    }
}

fn accept_live(observations: &RunObservations) {
    if let Some(tick) = observations.last_tick
        && let Some(accept) = read_value("earthSimulationAccepted")
            .and_then(|value| value.dyn_into::<js_sys::Function>().ok())
    {
        let _ = accept.call3(
            &JsValue::UNDEFINED,
            &JsValue::from_str(&observations.run.to_string()),
            &JsValue::from_f64(f64::from(tick)),
            &JsValue::from_bool(observations.geographic_anchor.is_some()),
        );
    }
}

fn show_status(view: &SimulationView, tick: u32) {
    match &view.source {
        Source::Recording(replay) => {
            text(
                "simulation-play",
                if view.playing { "Pause" } else { "Play" },
            );
            update_slider(0, replay.last_tick(), tick);
            show_event_control(!replay.observations.is_empty());
            let events = event_status(
                &replay.meaning().label,
                replay
                    .observations
                    .iter()
                    .map(|event| (event.entity.as_str(), event.tick)),
                tick,
            );
            text(
                "simulation-status",
                &format!("Tick {tick} / {}{events}", replay.last_tick()),
            );
        }
        Source::Live(current) => {
            let stopped = current.state == ObservationState::Stopped;
            let lifecycle = match (current.state, view.live_cursor) {
                (ObservationState::Stopped, _) => "Stopped",
                (_, LiveCursor::Following) => "Live",
                (_, LiveCursor::Held(_)) => "Held",
            };
            let newest = current.last_tick.unwrap_or(tick);
            let first = current.first_tick.unwrap_or(tick);
            update_slider(first, newest, tick);
            text(
                "simulation-play",
                match (stopped, view.live_cursor) {
                    (_, LiveCursor::Following) => "Hold",
                    (true, LiveCursor::Held(_)) => "Latest observed",
                    (false, LiveCursor::Held(_)) => "Resume live",
                },
            );
            if let Some(status) = element("simulation-status") {
                let _ = status.set_attribute("data-run", &current.run.to_string());
            }
            let dropped = view
                .live_cursor
                .select(current)
                .and_then(|sample| sample.dropped_tick)
                .map_or_else(String::new, |lost| {
                    format!(" · Tick {lost} dropped from the window")
                });
            let event_ticks = current
                .vehicles
                .iter()
                .filter_map(|vehicle| vehicle.observed_tick);
            show_event_control(next_event_tick(event_ticks, tick, first..=newest).is_some());
            let events = current
                .meaning
                .as_ref()
                .map_or_else(String::new, |meaning| {
                    event_status(
                        &meaning.label,
                        current.vehicles.iter().filter_map(|vehicle| {
                            vehicle
                                .observed_tick
                                .map(|observed| (vehicle.entity.as_str(), observed))
                        }),
                        tick,
                    )
                });
            let final_status = if stopped && !view.final_has_frames {
                " · No final observation window"
            } else {
                ""
            };
            text(
                "simulation-status",
                &format!("{lifecycle} · Tick {tick} / {newest}{dropped}{final_status}{events}"),
            );
        }
    }
}

fn show_event_control(show: bool) {
    if let Some(button) = element("simulation-event") {
        if show && button.has_attribute("hidden") {
            let _ = button.remove_attribute("hidden");
        } else if !show && !button.has_attribute("hidden") {
            let _ = button.set_attribute("hidden", "");
        }
    }
}

fn update_slider(first: u32, last: u32, shown: u32) {
    if let Some(slider) = element("simulation-seek") {
        let _ = slider.set_attribute("min", &first.to_string());
        let _ = slider.set_attribute("max", &last.to_string());
        let _ = js_sys::Reflect::set(&slider, &"value".into(), &shown.to_string().into());
    }
}

fn element(id: &str) -> Option<web_sys::Element> {
    web_sys::window()?.document()?.get_element_by_id(id)
}

fn checked(id: &str) -> bool {
    element(id)
        .and_then(|input| js_sys::Reflect::get(&input, &"checked".into()).ok())
        .and_then(|checked| checked.as_bool())
        .unwrap_or(false)
}

fn text(id: &str, value: &str) {
    if let Some(element) = element(id)
        && element.text_content().as_deref() != Some(value)
    {
        element.set_text_content(Some(value));
    }
}

fn read_value(key: &str) -> Option<JsValue> {
    let window = web_sys::window()?;
    js_sys::Reflect::get(&window, &key.into()).ok()
}

fn read_text(key: &str) -> Option<String> {
    read_value(key)?.as_string()
}

fn take_text(key: &str) -> Option<String> {
    let window = web_sys::window()?;
    let key = JsValue::from_str(key);
    let text = js_sys::Reflect::get(&window, &key).ok()?.as_string()?;
    let _ = js_sys::Reflect::set(&window, &key, &JsValue::NULL);
    Some(text)
}
