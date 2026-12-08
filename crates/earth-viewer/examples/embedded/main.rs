//! A host app that embeds the globe, as the design's "Embedding" describes: its own Bevy app
//! and canvas, a marker it draws on a geographic anchor, and two entities it feeds in memory
//! on its own clock, with play, pause, seek and a follow camera. Red circles Stockholm City
//! Hall for the whole two minutes; blue circles the other way and leaves at 60 s. The host
//! draws a sphere where Earth resolves each entity, and its panel turns the globe's input
//! off while the pointer is over it or one of its fields has focus.
//!
//! It runs in a browser. The local example server serves it beside Earth's page, so the
//! tiles' forwarder and the models' route are its own origin:
//!
//! ```sh
//! openshell/run's globe steps, or any build of target/globe, then:
//! cargo build --profile wasm-release --target wasm32-unknown-unknown -p earth-viewer --example embedded
//! wasm-bindgen --target web --no-typescript --out-dir target/globe/embedded --out-name embedded \
//!     target/wasm32-unknown-unknown/wasm-release/examples/embedded.wasm
//! cp crates/earth-viewer/examples/embedded/index.html target/globe/embedded/
//! GOOGLE_MAPS_API_KEY=… cargo run -p veoveo-mcp-earth --example local_globe
//! ```
//!
//! and open `http://localhost:8809/embedded/`. Each half second the console has
//! `{"embedded":{…}}`: the time shown, each entity's place, the camera, the camera's own
//! place, the floating origin's moves and how far the marker strayed from its anchor.

#[cfg(target_arch = "wasm32")]
fn main() {
    host::run();
}

#[cfg(not(target_arch = "wasm32"))]
fn main() {
    eprintln!("the embedded example runs in a browser: build it for wasm32-unknown-unknown");
    std::process::exit(2);
}

#[cfg(target_arch = "wasm32")]
mod host {
    use std::collections::BTreeMap;

    use bevy::{asset::AssetMetaCheck, math::DVec3, prelude::*};
    use earth_scene::{Entity as Described, EntityId, Message, Pose, Remove, Tint};
    use earth_viewer::{
        ActiveCamera, CameraRequest, Choice, EarthCamera, EarthInput, EarthPlugin, EarthSet,
        EarthSources, GeoAnchor, Scene, SceneClock, SceneInput, View, WorldFrame, geo,
    };
    use wasm_bindgen::{JsCast as _, JsValue};

    /// The marker's anchor: Stockholm City Hall, metres above the ellipsoid.
    const CITY_HALL: (f64, f64, f64) = (59.3275, 18.0543, 30.0);
    /// The producer's timeline, and when blue leaves it, seconds.
    const LENGTH_S: f64 = 120.0;
    const BLUE_LEAVES_S: f64 = 60.0;
    /// The producer feeds poses this far ahead of the time shown, one every tenth of a second.
    const AHEAD_S: f64 = 10.0;
    const EVERY_S: f64 = 0.1;
    /// A seek's step, seconds.
    const STEP_S: f64 = 10.0;
    /// How often the console reports, seconds.
    const REPORT_EVERY_S: f32 = 0.5;

    pub fn run() {
        let (lat, lon, height) = CITY_HALL;
        App::new()
            .add_plugins(EarthSources::this_origin())
            .add_plugins(
                DefaultPlugins
                    .set(WindowPlugin {
                        primary_window: Some(Window {
                            title: "Earth embedded".into(),
                            canvas: Some("#host-globe".into()),
                            fit_canvas_to_parent: true,
                            prevent_default_event_handling: true,
                            ..default()
                        }),
                        ..default()
                    })
                    .set(AssetPlugin {
                        meta_check: AssetMetaCheck::Never,
                        ..default()
                    }),
            )
            .add_plugins(EarthPlugin {
                view: View {
                    lat,
                    lon,
                    alt: Some(height),
                    range: 4_000.0,
                    heading: 0.0,
                    pitch: -35.0,
                },
            })
            .init_resource::<Producer>()
            .init_resource::<Watch>()
            .add_systems(Startup, (spawn_marker, start))
            .add_systems(
                Update,
                (host_input, host_commands, produce)
                    .chain()
                    .before(EarthSet::Scene),
            )
            .add_systems(Update, place_dots.after(EarthSet::Anchors))
            .add_systems(Last, (watch, report).chain())
            .run();
    }

    /// The host's own feed: the time shown, whether it moves, how far ahead poses are fed,
    /// and whether blue is still in the scene.
    #[derive(Resource)]
    struct Producer {
        t: f64,
        playing: bool,
        fed_to: f64,
        blue_in: bool,
    }

    impl Default for Producer {
        fn default() -> Self {
            Self {
                t: 0.0,
                playing: true,
                fed_to: 0.0,
                blue_in: true,
            }
        }
    }

    fn id(name: &str) -> EntityId {
        EntityId::parse(name).expect("the example's ids are valid")
    }

    /// Where an entity flies at `t`: red counter-clockwise 800 m around City Hall at 400 m,
    /// blue clockwise 500 m around it at 300 m, each in a minute, heading along its circle.
    fn pose(name: &str, t: f64) -> Pose {
        let (lat0, lon0, _) = CITY_HALL;
        let (radius, alt, turn) = if name == "red" {
            (800.0, 400.0, 1.0)
        } else {
            (500.0, 300.0, -1.0)
        };
        let angle = turn * std::f64::consts::TAU * t / 60.0;
        let (east, north) = (radius * angle.cos(), radius * angle.sin());
        let (along_east, along_north) = (-turn * angle.sin(), turn * angle.cos());
        let lat = lat0 + north / 111_320.0;
        let lon = lon0 + east / (111_320.0 * lat0.to_radians().cos());
        Pose {
            id: id(name),
            t,
            lat: Some(lat),
            lon: Some(lon),
            alt: Some(alt),
            x: None,
            y: None,
            z: None,
            heading: along_east.atan2(along_north).to_degrees(),
            pitch: 0.0,
            roll: 0.0,
        }
    }

    fn described(name: &str, tint: &str) -> Message {
        let mut entity = Described::new(id(name));
        entity.label = Some(name.to_owned());
        entity.tint = Tint::parse(tint).ok();
        Message::Entity(entity)
    }

    /// The names in the scene at `t`.
    fn present(t: f64) -> Vec<&'static str> {
        if t < BLUE_LEAVES_S {
            vec!["red", "blue"]
        } else {
            vec!["red"]
        }
    }

    /// Poses of every entity present when each is taken, from `from` up to `to`.
    fn poses(from: f64, to: f64) -> Vec<Message> {
        let first = (from / EVERY_S).ceil() as i64;
        let last = (to.min(LENGTH_S) / EVERY_S).floor() as i64;
        (first..=last)
            .map(|step| step as f64 * EVERY_S)
            .flat_map(|t| present(t).into_iter().map(move |name| (name, t)))
            .map(|(name, t)| Message::Pose(pose(name, t)))
            .collect()
    }

    /// The scene at `t`, with poses from the last one at or before it to `AHEAD_S` after.
    fn snapshot(t: f64) -> SceneInput {
        let from = (t / EVERY_S).floor() * EVERY_S;
        let mut messages: Vec<Message> = present(t)
            .into_iter()
            .map(|name| {
                if name == "red" {
                    described(name, "#e8423a")
                } else {
                    described(name, "#3a74e8")
                }
            })
            .collect();
        messages.extend(poses(from, t + AHEAD_S));
        SceneInput::Replace { t, messages }
    }

    impl Producer {
        fn seek(&mut self, t: f64, inputs: &mut MessageWriter<SceneInput>) {
            self.t = t.clamp(0.0, LENGTH_S);
            self.fed_to = self.t + AHEAD_S;
            self.blue_in = self.t < BLUE_LEAVES_S;
            inputs.write(snapshot(self.t));
        }
    }

    fn start(
        mut producer: ResMut<Producer>,
        mut clock: ResMut<SceneClock>,
        mut inputs: MessageWriter<SceneInput>,
    ) {
        *clock = SceneClock::At(0.0);
        producer.seek(0.0, &mut inputs);
    }

    /// The marker the host draws: a pillar 150 m tall with a ball on top, and a disc 60 m
    /// across lying in the anchor's plane, each in the anchor's local metres.
    fn spawn_marker(
        mut commands: Commands,
        mut meshes: ResMut<Assets<Mesh>>,
        mut materials: ResMut<Assets<StandardMaterial>>,
    ) {
        let (lat, lon, height) = CITY_HALL;
        let orange = materials.add(StandardMaterial {
            base_color: Color::srgb(1.0, 0.55, 0.1),
            emissive: LinearRgba::rgb(0.6, 0.25, 0.0),
            ..default()
        });
        let white = materials.add(StandardMaterial {
            base_color: Color::srgb(0.95, 0.95, 0.95),
            emissive: LinearRgba::rgb(0.3, 0.3, 0.3),
            ..default()
        });
        commands
            .spawn((GeoAnchor { lat, lon, height }, Name::new("marker")))
            .with_children(|anchor| {
                anchor.spawn((
                    Mesh3d(meshes.add(Cylinder::new(6.0, 150.0))),
                    MeshMaterial3d(orange.clone()),
                    Transform::from_xyz(0.0, 75.0, 0.0),
                ));
                anchor.spawn((
                    Mesh3d(meshes.add(Sphere::new(18.0))),
                    MeshMaterial3d(orange),
                    Transform::from_xyz(0.0, 160.0, 0.0),
                ));
                anchor.spawn((
                    Mesh3d(meshes.add(Cylinder::new(30.0, 1.0))),
                    MeshMaterial3d(white),
                    Transform::from_xyz(0.0, 0.5, 0.0),
                ));
                anchor.spawn((Transform::IDENTITY, Visibility::default(), MarkerBase));
            });
    }

    /// The marker's base, at its anchor's own point: where the console measures it.
    #[derive(Component)]
    struct MarkerBase;

    /// Whether the globe reads input: not while the panel has the pointer or the focus.
    fn host_input(mut input: ResMut<EarthInput>) {
        let enabled = web_sys::window()
            .and_then(|window| js_sys::Reflect::get(&window, &"globeInput".into()).ok())
            .and_then(|value| value.as_bool())
            .unwrap_or(true);
        input.set_if_neq(EarthInput { enabled });
    }

    /// The panel's commands since the last frame, oldest first.
    fn take_commands() -> Vec<String> {
        let Some(window) = web_sys::window() else {
            return Vec::new();
        };
        let Ok(queue) = js_sys::Reflect::get(&window, &"hostCommands".into()) else {
            return Vec::new();
        };
        let Ok(queue) = queue.dyn_into::<js_sys::Array>() else {
            return Vec::new();
        };
        let commands = queue.iter().filter_map(|value| value.as_string()).collect();
        queue.set_length(0);
        commands
    }

    fn host_commands(
        mut producer: ResMut<Producer>,
        mut inputs: MessageWriter<SceneInput>,
        mut cameras: MessageWriter<CameraRequest>,
    ) {
        for command in take_commands() {
            match command.as_str() {
                "play" => producer.playing = true,
                "pause" => producer.playing = false,
                "back" => {
                    let t = producer.t - STEP_S;
                    producer.seek(t, &mut inputs);
                }
                "forward" => {
                    let t = producer.t + STEP_S;
                    producer.seek(t, &mut inputs);
                }
                "free" => {
                    cameras.write(CameraRequest::Free);
                }
                command => {
                    if let Some(name) = command.strip_prefix("follow ") {
                        cameras.write(CameraRequest::Start(Choice {
                            name: "follow".to_owned(),
                            target: Some(name.to_owned()),
                            option: None,
                        }));
                    } else if let Some(t) = command
                        .strip_prefix("seek ")
                        .and_then(|t| t.parse::<f64>().ok())
                        .filter(|t| t.is_finite())
                    {
                        producer.seek(t, &mut inputs);
                    }
                }
            }
        }
    }

    /// The host's clock: the time shown moves while playing, poses are fed ahead of it, and
    /// blue leaves when the time passes its leaving.
    fn produce(
        mut producer: ResMut<Producer>,
        mut clock: ResMut<SceneClock>,
        mut inputs: MessageWriter<SceneInput>,
        time: Res<Time>,
    ) {
        if producer.playing {
            producer.t = (producer.t + f64::from(time.delta_secs())).min(LENGTH_S);
        }
        let ahead = producer.t + AHEAD_S;
        if ahead > producer.fed_to {
            for message in poses(producer.fed_to + EVERY_S / 2.0, ahead) {
                inputs.write(SceneInput::Message(message));
            }
            producer.fed_to = ahead;
        }
        if producer.blue_in && producer.t >= BLUE_LEAVES_S {
            producer.blue_in = false;
            inputs.write(SceneInput::Message(Message::Remove(Remove {
                id: id("blue"),
            })));
        }
        clock.set_if_neq(SceneClock::At(producer.t));
        if let Some(text) = web_sys::window()
            .and_then(|window| window.document())
            .and_then(|document| document.get_element_by_id("time"))
        {
            text.set_text_content(Some(&format!("{:.1} s", producer.t)));
        }
    }

    /// A sphere the host draws for each entity, where Earth resolves it this frame.
    #[derive(Component)]
    struct Dot(EntityId);

    fn place_dots(
        mut commands: Commands,
        scene: Res<Scene>,
        frame: Res<WorldFrame>,
        mut dots: Query<(Entity, &Dot, &mut Transform)>,
        mut meshes: ResMut<Assets<Mesh>>,
        mut materials: ResMut<Assets<StandardMaterial>>,
        mut sphere: Local<Option<Handle<Mesh>>>,
    ) {
        let mut drawn = BTreeMap::new();
        for (entity, dot, mut transform) in &mut dots {
            match scene
                .entities()
                .get(&dot.0)
                .and_then(|tracked| tracked.world())
            {
                Some((pos, _)) => {
                    transform.translation = frame.world(pos).as_vec3();
                    drawn.insert(dot.0.clone(), entity);
                }
                None => commands.entity(entity).despawn(),
            }
        }
        let sphere = sphere
            .get_or_insert_with(|| meshes.add(Sphere::new(25.0)))
            .clone();
        for (id, tracked) in scene.entities() {
            let Some((pos, _)) = tracked.world() else {
                continue;
            };
            if drawn.contains_key(id) {
                continue;
            }
            let [r, g, b] = tracked.described().tint.map_or([255, 255, 255], Tint::rgb);
            commands.spawn((
                Mesh3d(sphere.clone()),
                MeshMaterial3d(materials.add(StandardMaterial {
                    base_color: Color::srgb_u8(r, g, b),
                    emissive: Color::srgb_u8(r, g, b).to_linear() * 0.5,
                    ..default()
                })),
                Transform::from_translation(frame.world(pos).as_vec3()),
                Dot(id.clone()),
            ));
        }
    }

    /// What the console reports: the most the marker strayed from its anchor since the last
    /// report, metres, and how often the floating origin moved.
    #[derive(Resource, Default)]
    struct Watch {
        strayed_m: f64,
        origin: Option<DVec3>,
        moves: u32,
        since: f32,
    }

    /// After transforms are propagated: the marker's base read back as a place on the Earth.
    fn watch(
        frame: Res<WorldFrame>,
        base: Single<&GlobalTransform, With<MarkerBase>>,
        mut watched: ResMut<Watch>,
    ) {
        let (lat, lon, height) = CITY_HALL;
        let at = frame.ecef(base.translation().as_dvec3());
        let strayed = (at - geo::ecef(lat, lon, height)).length();
        watched.strayed_m = watched.strayed_m.max(strayed);
        if watched.origin.is_some_and(|origin| origin != frame.origin) {
            watched.moves += 1;
        }
        watched.origin = Some(frame.origin);
    }

    fn rounded(value: f64, places: i32) -> f64 {
        let scale = 10f64.powi(places);
        (value * scale).round() / scale
    }

    #[allow(clippy::too_many_arguments)]
    fn report(
        mut watched: ResMut<Watch>,
        producer: Res<Producer>,
        clock: Res<SceneClock>,
        scene: Res<Scene>,
        active: Res<ActiveCamera>,
        input: Res<EarthInput>,
        frame: Res<WorldFrame>,
        camera: Single<&GlobalTransform, With<EarthCamera>>,
        time: Res<Time>,
    ) {
        watched.since += time.delta_secs();
        if watched.since < REPORT_EVERY_S {
            return;
        }
        watched.since = 0.0;
        let place = |pos: DVec3| {
            let (lat, lon, alt) = geo::geodetic(pos);
            serde_json::json!([rounded(lat, 7), rounded(lon, 7), rounded(alt, 2)])
        };
        let entities: serde_json::Map<String, serde_json::Value> = scene
            .entities()
            .iter()
            .map(|(id, tracked)| {
                let at = tracked
                    .world()
                    .map_or(serde_json::Value::Null, |(pos, _)| place(pos));
                (id.as_str().to_owned(), at)
            })
            .collect();
        let shown = match *clock {
            SceneClock::At(t) => serde_json::json!(rounded(t, 3)),
            SceneClock::Arrival => serde_json::Value::Null,
        };
        let line = serde_json::json!({ "embedded": {
            "t": rounded(producer.t, 3),
            "playing": producer.playing,
            "shown": shown,
            "entities": entities,
            "camera": active.0.as_ref().map(|choice| serde_json::json!({
                "name": choice.name, "target": choice.target,
            })),
            "cameraAt": place(frame.ecef(camera.translation().as_dvec3())),
            "input": input.enabled,
            "origin": place(frame.origin),
            "originMoves": watched.moves,
            "markerStrayedM": watched.strayed_m,
        }});
        web_sys::console::log_1(&JsValue::from_str(&line.to_string()));
        watched.strayed_m = 0.0;
    }
}
