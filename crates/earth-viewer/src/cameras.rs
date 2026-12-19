//! The cameras a person chooses: the free camera is the globe's own controls, and every
//! other camera is a Rhai script, in the same Rhai as Axionomy's packages. The globe
//! embeds four, `follow`, `orbit`, `mount` and `tower`, and a scene's `camera` messages
//! add more or replace them by name. A script defines `title()`, optionally
//! `options(scene, target)`, `start(scene, target, option)`, which gives its state or `()`
//! when it does not apply, and `frame(input, scene)`, called every frame with its state as
//! `this`, which gives a `Camera` or `()` to hand the camera back. What the globe gives a
//! script is typed, as Earth's Rhai is: a `Scene` of `SeenEntity`s, an `Input` and
//! `Camera`s, never maps standing in for them. A script reads nothing and writes nothing but
//! what it returns, and each call may take 100,000 operations.
use std::{collections::BTreeMap, ops::RangeInclusive, sync::Arc};

use bevy::math::{DQuat, DVec3};
use earth_scene::{
    Position,
    script::{self, runtime::Host},
};
use rhai::{AST, Array, CallFnOptions, Dynamic, Engine, EvalAltResult, ImmutableString, Scope};

use crate::{
    attitude,
    camera::{Look, Pose},
    geo,
};

/// A camera's field of view when a script names none, degrees.
const DEFAULT_FOV_DEG: f64 = 60.0;
/// The globe's own cameras, by name.
const ORBIT: &str = include_str!("../cameras/orbit.rhai");
const BUILT_IN: [(&str, &str); 3] = [
    ("follow", include_str!("../cameras/follow.rhai")),
    ("mount", include_str!("../cameras/mount.rhai")),
    ("tower", include_str!("../cameras/tower.rhai")),
];

/// A mount: a place and a direction in its entity's frame, and a field of view.
#[derive(Debug, Clone, Copy)]
pub struct Mount {
    pub offset: DVec3,
    /// From the mount camera's axes, looking along −Z, to the entity's.
    pub rot: DQuat,
    pub fov_deg: f64,
}

/// An entity as a camera script sees it, the type `SeenEntity`.
#[derive(Debug, Clone)]
pub struct Seen {
    pub id: String,
    /// ECEF, and the rotation from its axes to ECEF.
    pub pos: DVec3,
    pub rot: DQuat,
    pub parent: Option<String>,
    pub label: Option<String>,
    pub props: serde_json::Map<String, serde_json::Value>,
    pub mounts: BTreeMap<String, Mount>,
}

impl Seen {
    fn position(&self) -> Position {
        let (lat, lon, alt) = geo::geodetic(self.pos);
        Position {
            lat,
            lon,
            alt: Some(alt),
        }
    }

    fn attitude(&self) -> (f64, f64, f64) {
        attitude::of_body(self.pos, self.rot)
    }
}

/// What a camera script reads each frame besides its state, the type `Input`.
#[derive(Debug, Clone, Default)]
pub struct Input {
    pub dt: f64,
    /// CSS pixels the pointer moved with the left button held, since the last frame.
    pub drag: (f64, f64),
    /// Wheel notches, toward the screen positive.
    pub wheel: f64,
    pub keys: Vec<String>,
}

/// The pointer's drag, the type `Drag`.
#[derive(Debug, Clone, Copy)]
struct Drag {
    x: f64,
    y: f64,
}

/// The scene a camera script reads, the type `Scene`.
#[derive(Debug, Clone)]
struct SceneView {
    t: f64,
    camera: Camera,
    entities: Entities,
}

/// The scene's entities by `id`, the type `SceneEntities`.
#[derive(Debug, Clone)]
struct Entities(Arc<BTreeMap<String, Seen>>);

/// A camera, the type `Camera`: where it stands, how it is turned, and its field of view.
/// Each field is checked within a view's bounds where it is set.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Camera {
    lat: f64,
    lon: f64,
    alt: f64,
    heading: f64,
    pitch: f64,
    roll: f64,
    fov: f64,
}

impl Camera {
    fn of(pose: &Pose, fov: f64) -> Self {
        let (lat, lon, alt) = geo::geodetic(pose.pos);
        let (heading, pitch, roll) = attitude::of_camera(pose);
        Self {
            lat,
            lon,
            alt,
            heading,
            pitch,
            roll,
            fov,
        }
    }

    /// Where it puts the camera, when every field is within a view's bounds.
    fn shot(&self) -> Result<Shot, String> {
        let Self {
            lat,
            lon,
            alt,
            heading,
            pitch,
            roll,
            fov,
        } = *self;
        let finite = [lat, lon, alt, heading, pitch, roll, fov]
            .iter()
            .all(|value| value.is_finite());
        if !finite
            || !(-90.0..=90.0).contains(&lat)
            || !(-1_000.0..=crate::camera::HIGHEST_M).contains(&alt)
            || !(1.0..=120.0).contains(&fov)
        {
            return Err(format!("the camera is outside a view's bounds: {self:?}"));
        }
        let lon = (lon + 180.0).rem_euclid(360.0) - 180.0;
        Ok(Shot {
            pose: attitude::camera(lat, lon, alt, heading, pitch.clamp(-90.0, 90.0), roll),
            fov_deg: fov,
        })
    }

    /// Set one field, refused when it leaves the camera outside a view's bounds.
    fn set(&mut self, change: impl FnOnce(&mut Self)) -> Result<(), Box<EvalAltResult>> {
        let mut changed = *self;
        change(&mut changed);
        changed
            .shot()
            .map_err(|error| -> Box<EvalAltResult> { error.into() })?;
        *self = changed;
        Ok(())
    }
}

/// Where a script put the camera.
#[derive(Debug, Clone, Copy)]
pub struct Shot {
    pub pose: Pose,
    pub fov_deg: f64,
}

/// A camera a person may choose: a script, the entity it is for, and one of its options.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Choice {
    pub name: String,
    pub target: Option<String>,
    pub option: Option<String>,
}

/// A choice as the camera menu lists it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Listed {
    pub choice: Choice,
    pub title: String,
}

struct Script {
    title: String,
    ast: Arc<AST>,
}

struct Active {
    choice: Choice,
    state: Dynamic,
}

struct Focus {
    vehicle: usize,
    state: Dynamic,
}

/// The camera scripts and the one running.
#[derive(bevy::prelude::Resource)]
pub struct CameraHost {
    engine: Engine,
    scripts: BTreeMap<String, Script>,
    active: Option<Active>,
    built_in_orbit: Arc<AST>,
    focus: Option<Focus>,
    /// How many scripts were offered, so a menu knows when to list them again.
    revision: u64,
}

fn number(value: &Dynamic) -> Result<f64, Box<EvalAltResult>> {
    script::number(value)
}

fn optional_text(value: &Option<String>) -> Dynamic {
    value.clone().map_or(Dynamic::UNIT, Dynamic::from)
}

fn look_at(
    target: DVec3,
    range: &Dynamic,
    heading: &Dynamic,
    pitch: &Dynamic,
) -> Result<Camera, Box<EvalAltResult>> {
    let pose = Pose::look_at(&Look {
        target,
        range: number(range)?.max(0.1),
        heading: number(heading)?,
        pitch: number(pitch)?.clamp(-90.0, 90.0),
    });
    Ok(Camera::of(&pose, DEFAULT_FOV_DEG))
}

fn register_types(engine: &mut Engine) {
    engine
        .register_type_with_name::<SceneView>("Scene")
        .register_get("t", |scene: &mut SceneView| scene.t)
        .register_get("camera", |scene: &mut SceneView| scene.camera)
        .register_get("entities", |scene: &mut SceneView| scene.entities.clone());
    engine
        .register_type_with_name::<Entities>("SceneEntities")
        .register_indexer_get(|entities: &mut Entities, id: ImmutableString| {
            entities
                .0
                .get(id.as_str())
                .cloned()
                .map_or(Dynamic::UNIT, Dynamic::from)
        })
        .register_fn("len", |entities: &mut Entities| entities.0.len() as i64)
        .register_get("ids", |entities: &mut Entities| -> Array {
            entities.0.keys().cloned().map(Dynamic::from).collect()
        });
    engine
        .register_type_with_name::<Seen>("SeenEntity")
        .register_get("id", |seen: &mut Seen| seen.id.clone())
        .register_get("position", |seen: &mut Seen| seen.position())
        .register_get("lat", |seen: &mut Seen| seen.position().lat)
        .register_get("lon", |seen: &mut Seen| seen.position().lon)
        .register_get("alt", |seen: &mut Seen| {
            seen.position().alt.unwrap_or_default()
        })
        .register_get("heading", |seen: &mut Seen| seen.attitude().0)
        .register_get("pitch", |seen: &mut Seen| seen.attitude().1)
        .register_get("roll", |seen: &mut Seen| seen.attitude().2)
        .register_get("parent", |seen: &mut Seen| optional_text(&seen.parent))
        .register_get("label", |seen: &mut Seen| optional_text(&seen.label))
        .register_get("props", |seen: &mut Seen| {
            script::dynamic(&serde_json::Value::Object(seen.props.clone()))
        })
        .register_get("mounts", |seen: &mut Seen| -> Array {
            seen.mounts.keys().cloned().map(Dynamic::from).collect()
        });
    engine
        .register_type_with_name::<Input>("Input")
        .register_get("dt", |input: &mut Input| input.dt)
        .register_get("drag", |input: &mut Input| Drag {
            x: input.drag.0,
            y: input.drag.1,
        })
        .register_get("wheel", |input: &mut Input| input.wheel)
        .register_get("keys", |input: &mut Input| -> Array {
            input.keys.iter().cloned().map(Dynamic::from).collect()
        });
    engine
        .register_type_with_name::<Drag>("Drag")
        .register_get("x", |drag: &mut Drag| drag.x)
        .register_get("y", |drag: &mut Drag| drag.y);
    engine
        .register_type_with_name::<Camera>("Camera")
        .register_get("position", |c: &mut Camera| Position {
            lat: c.lat,
            lon: c.lon,
            alt: Some(c.alt),
        })
        .register_set("position", |c: &mut Camera, at: Position| {
            c.set(|c| {
                c.lat = at.lat;
                c.lon = at.lon;
                c.alt = at.alt.unwrap_or(c.alt);
            })
        });
    macro_rules! field {
        ($name:literal, $field:ident) => {
            engine
                .register_get($name, |c: &mut Camera| c.$field)
                .register_set($name, |c: &mut Camera, value: Dynamic| {
                    let value = number(&value)?;
                    c.set(|c| c.$field = value)
                });
        };
    }
    field!("lat", lat);
    field!("lon", lon);
    field!("alt", alt);
    field!("heading", heading);
    field!("pitch", pitch);
    field!("roll", roll);
    field!("fov", fov);
}

fn engine() -> Engine {
    let mut engine = Host::Camera.engine().expect("Earth camera profile");
    register_types(&mut engine);
    engine.register_fn(
        "look_at",
        |at: Position,
         range: Dynamic,
         heading: Dynamic,
         pitch: Dynamic|
         -> Result<Camera, Box<EvalAltResult>> {
            let target = geo::ecef(at.lat, at.lon, at.alt.unwrap_or(0.0));
            look_at(target, &range, &heading, &pitch)
        },
    );
    engine.register_fn(
        "look_at",
        |lat: Dynamic,
         lon: Dynamic,
         alt: Dynamic,
         range: Dynamic,
         heading: Dynamic,
         pitch: Dynamic|
         -> Result<Camera, Box<EvalAltResult>> {
            let target = geo::ecef(number(&lat)?, number(&lon)?, number(&alt)?);
            look_at(target, &range, &heading, &pitch)
        },
    );
    engine.register_fn(
        "look_around",
        |camera: Camera,
         yaw: Dynamic,
         rise: Dynamic,
         fov: Dynamic|
         -> Result<Camera, Box<EvalAltResult>> {
            let base = camera
                .shot()
                .map_err(|error| -> Box<EvalAltResult> { error.into() })?;
            let turned = base.pose.rot
                * DQuat::from_rotation_y(number(&yaw)?.to_radians())
                * DQuat::from_rotation_x(number(&rise)?.to_radians());
            let pose = Pose {
                pos: base.pose.pos,
                rot: turned.normalize(),
            };
            Ok(Camera::of(&pose, number(&fov)?))
        },
    );
    engine.register_fn("mount", |entity: Seen, name: &str| -> Dynamic {
        let Some(mount) = entity.mounts.get(name) else {
            return Dynamic::UNIT;
        };
        let pose = Pose {
            pos: entity.pos + entity.rot * mount.offset,
            rot: (entity.rot * mount.rot).normalize(),
        };
        Dynamic::from(Camera::of(&pose, mount.fov_deg))
    });
    engine.register_fn(
        "offset",
        |entity: Seen,
         x: Dynamic,
         y: Dynamic,
         z: Dynamic|
         -> Result<Position, Box<EvalAltResult>> {
            let point = entity.pos + entity.rot * DVec3::new(number(&x)?, number(&y)?, number(&z)?);
            let (lat, lon, alt) = geo::geodetic(point);
            Ok(Position {
                lat,
                lon,
                alt: Some(alt),
            })
        },
    );
    engine.register_fn(
        "ease_angle",
        |from: Dynamic,
         to: Dynamic,
         dt: Dynamic,
         seconds: Dynamic|
         -> Result<f64, Box<EvalAltResult>> {
            let (from, to) = (number(&from)?, number(&to)?);
            let turn = (to - from + 540.0).rem_euclid(360.0) - 180.0;
            let share = 1.0 - (-number(&dt)? / number(&seconds)?.max(1e-3)).exp();
            Ok((from + turn * share).rem_euclid(360.0))
        },
    );
    engine.register_fn(
        "clamp",
        |value: Dynamic, low: Dynamic, high: Dynamic| -> Result<f64, Box<EvalAltResult>> {
            Ok(number(&value)?.clamp(number(&low)?, number(&high)?))
        },
    );
    engine.register_fn(
        "atan2",
        |y: Dynamic, x: Dynamic| -> Result<f64, Box<EvalAltResult>> {
            Ok(number(&y)?.atan2(number(&x)?))
        },
    );
    engine
}

impl Default for CameraHost {
    fn default() -> Self {
        let mut engine = engine();
        let built_in_orbit = Arc::new(
            Host::Camera
                .validate(&mut engine, ORBIT)
                .expect("the globe's Orbit compiles"),
        );
        let mut host = Self {
            engine,
            scripts: BTreeMap::new(),
            active: None,
            built_in_orbit: Arc::clone(&built_in_orbit),
            focus: None,
            revision: 0,
        };
        host.store("orbit", built_in_orbit);
        for (name, source) in BUILT_IN {
            host.offer(name, source)
                .expect("the globe's own cameras compile");
        }
        host
    }
}

impl CameraHost {
    /// Add a camera script, or replace the one of its name.
    pub fn offer(&mut self, name: &str, source: &str) -> Result<(), String> {
        let ast = Host::Camera
            .validate(&mut self.engine, source)
            .map_err(|error| format!("camera `{name}` does not compile: {error}"))?;
        self.store(name, Arc::new(ast));
        Ok(())
    }

    fn store(&mut self, name: &str, ast: Arc<AST>) {
        let title = self
            .engine
            .call_fn::<Dynamic>(&mut Scope::new(), &ast, "title", ())
            .ok()
            .and_then(|title| title.into_string().ok())
            .unwrap_or_else(|| name.to_owned());
        self.scripts.insert(name.to_owned(), Script { title, ast });
        self.revision += 1;
        if self
            .active
            .as_ref()
            .is_some_and(|active| active.choice.name == name)
        {
            self.active = None;
        }
    }

    /// How many scripts were offered so far.
    pub fn revision(&self) -> u64 {
        self.revision
    }

    /// The camera running, if a script's.
    pub fn active(&self) -> Option<&Choice> {
        self.active.as_ref().map(|active| &active.choice)
    }

    pub fn stop(&mut self) {
        self.active = None;
        self.focus = None;
    }

    pub(crate) fn running(&self) -> bool {
        self.active.is_some() || self.focus.is_some()
    }

    pub(crate) fn focused_vehicle(&self) -> Option<usize> {
        self.focus.as_ref().map(|focus| focus.vehicle)
    }

    pub(crate) fn start_focus(
        &mut self,
        vehicle: usize,
        heading: f64,
        range: f64,
        limits: RangeInclusive<f64>,
    ) -> Result<(), String> {
        let state = self
            .engine
            .call_fn::<Dynamic>(
                &mut Scope::new(),
                &self.built_in_orbit,
                "focus",
                (heading, range, *limits.start(), *limits.end()),
            )
            .map_err(|_| "Vehicle focus could not start".to_owned())?;
        self.active = None;
        self.focus = Some(Focus { vehicle, state });
        Ok(())
    }

    pub(crate) fn focus_frame(&mut self, input: &Input, position: DVec3) -> Result<Shot, String> {
        let focus = self.focus.as_mut().ok_or("Vehicle focus has ended")?;
        let (lat, lon, alt) = geo::geodetic(position);
        let position = Position {
            lat,
            lon,
            alt: Some(alt),
        };
        let shot = Self::script_frame(
            &self.engine,
            &self.built_in_orbit,
            &mut focus.state,
            "vehicle focus",
            input,
            Dynamic::from(position),
        )
        .map_err(|_| "Vehicle focus ended".to_owned());
        if shot.is_err() {
            self.focus = None;
        }
        shot
    }

    /// After a cut in the scene: the running camera starts again with its target and option,
    /// or, when its target left, hands the camera back. `None` when no script runs; why it
    /// could not start again, when it could not, and then no script runs.
    pub fn restart(
        &mut self,
        seen: &[Seen],
        camera: &Pose,
        fov_deg: f64,
    ) -> Option<Result<(), String>> {
        let choice = self.active.take()?.choice;
        let stayed = choice
            .target
            .as_ref()
            .is_none_or(|target| seen.iter().any(|entity| &entity.id == target));
        Some(if stayed {
            self.start(choice, seen, camera, fov_deg)
        } else {
            Ok(())
        })
    }

    /// The scene as scripts see it this frame.
    fn scene(seen: &[Seen], camera: &Pose, fov_deg: f64, t: f64) -> Dynamic {
        Dynamic::from(SceneView {
            t,
            camera: Camera::of(camera, fov_deg),
            entities: Entities(Arc::new(
                seen.iter()
                    .map(|entity| (entity.id.clone(), entity.clone()))
                    .collect(),
            )),
        })
    }

    /// The cameras a person may choose for `target`, or with no entity selected.
    pub fn choices(
        &self,
        seen: &[Seen],
        target: Option<&str>,
        camera: &Pose,
        fov_deg: f64,
    ) -> Vec<Listed> {
        let scene = Self::scene(seen, camera, fov_deg, 0.0);
        let target: Dynamic = target.map_or(Dynamic::UNIT, |target| target.to_owned().into());
        let mut listed = Vec::new();
        for (name, script) in &self.scripts {
            let options: Vec<Option<String>> = match self.engine.call_fn::<Dynamic>(
                &mut Scope::new(),
                &script.ast,
                "options",
                (scene.clone(), target.clone()),
            ) {
                Ok(options) => options
                    .into_typed_array::<Dynamic>()
                    .unwrap_or_default()
                    .into_iter()
                    .filter_map(|option| option.into_string().ok().map(Some))
                    .collect(),
                Err(_) => vec![None],
            };
            for option in options {
                let started = self.engine.call_fn::<Dynamic>(
                    &mut Scope::new(),
                    &script.ast,
                    "start",
                    (
                        scene.clone(),
                        target.clone(),
                        option.clone().map_or(Dynamic::UNIT, Dynamic::from),
                    ),
                );
                if started.is_ok_and(|state| !state.is_unit()) {
                    listed.push(Listed {
                        title: match &option {
                            Some(option) => format!("{}: {option}", script.title),
                            None => script.title.clone(),
                        },
                        choice: Choice {
                            name: name.clone(),
                            target: target.clone().into_string().ok(),
                            option,
                        },
                    });
                }
            }
        }
        listed
    }

    /// Start `choice`; why it cannot start, when it cannot.
    pub fn start(
        &mut self,
        choice: Choice,
        seen: &[Seen],
        camera: &Pose,
        fov_deg: f64,
    ) -> Result<(), String> {
        let scene = Self::scene(seen, camera, fov_deg, 0.0);
        let script = self
            .scripts
            .get(&choice.name)
            .ok_or_else(|| format!("no camera `{}`", choice.name))?;
        let state = self
            .engine
            .call_fn::<Dynamic>(
                &mut Scope::new(),
                &script.ast,
                "start",
                (
                    scene,
                    choice.target.clone().map_or(Dynamic::UNIT, Dynamic::from),
                    choice.option.clone().map_or(Dynamic::UNIT, Dynamic::from),
                ),
            )
            .map_err(|error| format!("camera `{}` did not start: {error}", choice.name))?;
        if state.is_unit() {
            return Err(format!("camera `{}` does not apply", choice.name));
        }
        self.focus = None;
        self.active = Some(Active { choice, state });
        Ok(())
    }

    /// The running camera's frame: where it puts the camera, or why it handed it back.
    /// `None` when no script runs.
    pub fn frame(
        &mut self,
        input: &Input,
        seen: &[Seen],
        camera: &Pose,
        fov_deg: f64,
        t: f64,
    ) -> Option<Result<Shot, String>> {
        let active = self.active.as_mut()?;
        let script = self.scripts.get(&active.choice.name)?;
        let outcome = Self::script_frame(
            &self.engine,
            &script.ast,
            &mut active.state,
            &active.choice.name,
            input,
            Self::scene(seen, camera, fov_deg, t),
        );
        if outcome.is_err() {
            self.active = None;
        }
        Some(outcome)
    }

    fn script_frame(
        engine: &Engine,
        ast: &AST,
        state: &mut Dynamic,
        name: &str,
        input: &Input,
        scene: Dynamic,
    ) -> Result<Shot, String> {
        let options = CallFnOptions::new().eval_ast(false).bind_this_ptr(state);
        let result = engine.call_fn_with_options::<Dynamic>(
            options,
            &mut Scope::new(),
            ast,
            "frame",
            (Dynamic::from(input.clone()), scene),
        );
        match result {
            Err(error) => Err(format!("camera `{name}` failed: {error}")),
            Ok(value) if value.is_unit() => Err(format!("camera `{name}` ended")),
            Ok(value) => {
                let kind = value.type_name();
                match value.try_cast::<Camera>() {
                    Some(camera) => camera.shot(),
                    None => Err(format!("camera `{name}` gave a {kind}, not a Camera or ()")),
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_checked_camera_profile_matches_the_real_bindings() {
        let host = Host::Camera;
        let mut engine = engine();
        let profile = host.profile();
        let interface = host.interface(&engine).unwrap();
        assert_eq!(profile.phases[host.phase()].limits, interface.limits());
        assert_eq!(interface.limits().operations.get(), 100_000);
        assert!(interface.metadata().to_string().contains("Camera"));
        assert!(profile.effects.is_empty());
        for source in std::iter::once(ORBIT).chain(BUILT_IN.into_iter().map(|(_, source)| source)) {
            assert!(host.validate(&mut engine, source).is_ok());
        }
        for source in [
            "fn title(){\"No frame\"}",
            "fn frame(input,scene){fetch(\"https://unused.invalid\")}",
            "fn frame(input,scene){eval(\"1\")}",
        ] {
            assert!(host.validate(&mut engine, source).is_err(), "{source}");
        }
    }

    /// An aircraft heading east over Stockholm at 600 m, banked, with a mount on its nose.
    fn aircraft() -> Seen {
        let (lat, lon) = (59.3275, 18.0546);
        let pos = geo::ecef(lat, lon, 600.0);
        let mut props = serde_json::Map::new();
        props.insert("side".to_owned(), serde_json::Value::from("red"));
        Seen {
            id: "rq180".to_owned(),
            pos,
            rot: attitude::body_to_ecef(lat, lon, 90.0, 0.0, 18.0),
            parent: None,
            label: Some("RQ-180".to_owned()),
            props,
            mounts: BTreeMap::from([(
                "nose".to_owned(),
                Mount {
                    offset: DVec3::new(0.0, 0.4, 9.8),
                    rot: attitude::CAMERA_FROM_BODY,
                    fov_deg: 70.0,
                },
            )]),
        }
    }

    fn start(
        host: &mut CameraHost,
        name: &str,
        option: Option<&str>,
        seen: &[Seen],
        camera: &Pose,
    ) {
        host.start(
            Choice {
                name: name.to_owned(),
                target: Some("rq180".to_owned()),
                option: option.map(str::to_owned),
            },
            seen,
            camera,
            60.0,
        )
        .unwrap();
    }

    fn input() -> Input {
        Input {
            dt: 1.0 / 60.0,
            ..Input::default()
        }
    }

    #[test]
    fn every_built_in_camera_is_offered_for_an_entity_with_a_mount() {
        let host = CameraHost::default();
        let seen = [aircraft()];
        let camera = attitude::camera(59.3, 18.0, 2_000.0, 0.0, -30.0, 0.0);
        let titles: Vec<String> = host
            .choices(&seen, Some("rq180"), &camera, 60.0)
            .into_iter()
            .map(|listed| listed.title)
            .collect();
        assert_eq!(titles, ["Follow", "Mount: nose", "Orbit", "Tower"]);
        assert!(host.choices(&seen, None, &camera, 60.0).is_empty());
    }

    #[test]
    fn follow_keeps_the_entity_at_the_centre_from_behind() {
        let mut host = CameraHost::default();
        let seen = [aircraft()];
        let camera = attitude::camera(59.3, 18.0, 2_000.0, 0.0, -30.0, 0.0);
        start(&mut host, "follow", None, &seen, &camera);
        let shot = host
            .frame(&input(), &seen, &camera, 60.0, 0.0)
            .unwrap()
            .unwrap();
        let toward = (seen[0].pos - shot.pose.pos).normalize();
        assert!(
            shot.pose.forward().angle_between(toward) < 1e-6,
            "at the centre"
        );
        assert!(((seen[0].pos - shot.pose.pos).length() - 120.0).abs() < 1e-6);
        // Behind: the aircraft flies east, the camera stands west of it.
        let (east, _, _) = geo::enu(59.3275, 18.0546);
        assert!((shot.pose.pos - seen[0].pos).dot(east) < -100.0);
        assert!(
            attitude::of_camera(&shot.pose).2.abs() < 1e-6,
            "ignoring its roll"
        );
    }

    #[test]
    fn orbit_keeps_the_entity_at_the_centre_at_its_range() {
        let mut host = CameraHost::default();
        let seen = [aircraft()];
        let camera = attitude::camera(59.3, 18.0, 2_000.0, 40.0, -30.0, 0.0);
        start(&mut host, "orbit", None, &seen, &camera);
        let shot = host
            .frame(&input(), &seen, &camera, 60.0, 0.0)
            .unwrap()
            .unwrap();
        let toward = (seen[0].pos - shot.pose.pos).normalize();
        assert!(shot.pose.forward().angle_between(toward) < 1e-6);
        assert!(((seen[0].pos - shot.pose.pos).length() - 250.0).abs() < 1e-6);
        let (heading, _, _) = attitude::of_camera(&shot.pose);
        assert!(
            (heading - 40.0).abs() < 0.1,
            "keeps the free camera's heading: {heading}"
        );
    }

    #[test]
    fn private_focus_uses_the_builtin_orbit_and_tracks_only_its_measured_position() {
        let mut host = CameraHost::default();
        let camera = attitude::camera(59.3, 18.0, 2_000.0, 40.0, -30.0, 0.0);
        let first = geo::ecef(59.3275, 18.0546, 20.0);
        let after_seek = geo::ecef(59.3275, 18.0547, 20.0);
        host.start_focus(1, 40.0, 2.4, 0.7..=16.0).unwrap();
        host.offer(
            "orbit",
            "fn title() { \"Offered orbit\" } fn frame(input, scene) { () }",
        )
        .unwrap();

        assert!(host.running());
        assert!(host.active().is_none());
        assert_eq!(host.focused_vehicle(), Some(1));
        assert!(host.restart(&[], &camera, 60.0).is_none());
        assert!(host.frame(&input(), &[], &camera, 60.0, 0.0).is_none());
        let shot = host.focus_frame(&input(), first).unwrap();
        assert!((shot.pose.pos.distance(first) - 2.4).abs() < 1e-6);
        let dragged = Input {
            drag: (24.0, -8.0),
            wheel: 100.0,
            ..input()
        };
        let close = host.focus_frame(&dragged, first).unwrap();
        assert!((close.pose.pos.distance(first) - 0.7).abs() < 1e-6);
        let seek = host.focus_frame(&input(), after_seek).unwrap();
        let toward = (after_seek - seek.pose.pos).normalize();
        assert!(seek.pose.forward().angle_between(toward) < 1e-6);
        assert!((seek.pose.pos.distance(after_seek) - 0.7).abs() < 1e-6);
        assert!((attitude::of_camera(&seek.pose).0 - 34.0).abs() < 0.1);
        let away = Input {
            wheel: -100.0,
            ..input()
        };
        let far = host.focus_frame(&away, after_seek).unwrap();
        assert!((far.pose.pos.distance(after_seek) - 16.0).abs() < 1e-6);
        host.stop();
        assert!(!host.running());
        assert!(host.focused_vehicle().is_none());
        assert!(host.focus_frame(&input(), after_seek).is_err());
    }

    #[test]
    fn a_mount_camera_rides_the_entity_roll_included() {
        let mut host = CameraHost::default();
        let seen = [aircraft()];
        let camera = attitude::camera(59.3, 18.0, 2_000.0, 0.0, -30.0, 0.0);
        start(&mut host, "mount", Some("nose"), &seen, &camera);
        let shot = host
            .frame(&input(), &seen, &camera, 60.0, 0.0)
            .unwrap()
            .unwrap();
        assert!(
            (shot.pose.pos - (seen[0].pos + seen[0].rot * DVec3::new(0.0, 0.4, 9.8))).length()
                < 1e-6
        );
        assert!(
            shot.pose.forward().angle_between(seen[0].rot * DVec3::Z) < 1e-6,
            "ahead"
        );
        let (heading, _, roll) = attitude::of_camera(&shot.pose);
        // Measured where the mount is, 9.8 m east, where north has turned by 1.5e-4°.
        assert!(
            (heading - 90.0).abs() < 1e-3 && (roll - 18.0).abs() < 1e-3,
            "{heading} {roll}"
        );
        assert!((shot.fov_deg - 70.0).abs() < 1e-9);
    }

    #[test]
    fn a_camera_whose_entity_leaves_hands_the_camera_back() {
        let mut host = CameraHost::default();
        let seen = [aircraft()];
        let camera = attitude::camera(59.3, 18.0, 2_000.0, 0.0, -30.0, 0.0);
        start(&mut host, "tower", None, &seen, &camera);
        let shot = host
            .frame(&input(), &seen, &camera, 60.0, 0.0)
            .unwrap()
            .unwrap();
        assert!(
            (shot.pose.pos - camera.pos).length() < 1e-6,
            "where the camera was"
        );
        let toward = (seen[0].pos - camera.pos).normalize();
        assert!(
            shot.pose.forward().angle_between(toward) < 2e-3,
            "turned to the entity"
        );
        assert!((shot.fov_deg - 50.0).abs() < 1e-9);
        assert!(
            host.frame(&input(), &[], &camera, 60.0, 0.1)
                .unwrap()
                .is_err()
        );
        assert!(host.active().is_none());
    }

    #[test]
    fn a_script_reads_typed_values_of_the_scene_and_the_input() {
        let mut host = CameraHost::default();
        let seen = [aircraft()];
        let camera = attitude::camera(59.3, 18.0, 2_000.0, 0.0, -30.0, 0.0);
        host.offer(
            "typed",
            r#"fn start(scene, target, option) {
                   let e = scene.entities[target];
                   if type_of(scene) != "Scene" || type_of(e) != "SeenEntity"
                       || type_of(e.position) != "Position" || type_of(scene.camera) != "Camera"
                       || e.props.side != "red" || e.mounts != ["nose"] || e.label != "RQ-180"
                       || e.parent != () || scene.entities["nobody"] != () { return (); }
                   #{target: target}
               }
               fn frame(input, scene) {
                   if type_of(input) != "Input" || input.drag.x != 3.0 || input.keys != ["KeyW"] {
                       return ();
                   }
                   let e = scene.entities[this.target];
                   let c = look_at(e.position, 300, 0, -30);
                   c.fov = 45;
                   c
               }"#,
        )
        .unwrap();
        start(&mut host, "typed", None, &seen, &camera);
        let moved = Input {
            dt: 1.0 / 60.0,
            drag: (3.0, -1.0),
            wheel: 0.0,
            keys: vec!["KeyW".to_owned()],
        };
        let shot = host
            .frame(&moved, &seen, &camera, 60.0, 0.0)
            .unwrap()
            .unwrap();
        assert!((shot.fov_deg - 45.0).abs() < 1e-9);
        assert!(((seen[0].pos - shot.pose.pos).length() - 300.0).abs() < 1e-6);
    }

    #[test]
    fn a_scene_s_script_is_bounded_and_its_mistakes_end_it() {
        let mut host = CameraHost::default();
        let seen = [aircraft()];
        let camera = attitude::camera(59.3, 18.0, 2_000.0, 0.0, -30.0, 0.0);
        host.offer(
            "spin",
            "fn title() { \"Spin\" } fn start(s, t, o) { #{} } fn frame(i, s) { loop {} }",
        )
        .unwrap();
        start(&mut host, "spin", None, &seen, &camera);
        let ended = host.frame(&input(), &seen, &camera, 60.0, 0.0).unwrap();
        assert!(ended.is_err() && host.active().is_none());
        assert!(host.offer("broken", "fn frame( {").is_err());
        // A camera set under the ground is refused where it is set.
        host.offer(
            "under",
            "fn start(s, t, o) { #{} } fn frame(i, s) { let c = s.camera; c.alt = -5000; c }",
        )
        .unwrap();
        start(&mut host, "under", None, &seen, &camera);
        let refused = host.frame(&input(), &seen, &camera, 60.0, 0.0).unwrap();
        assert!(
            refused
                .as_ref()
                .is_err_and(|error| error.contains("bounds")),
            "{refused:?}"
        );
        // A map is not a camera.
        host.offer(
            "map",
            "fn start(s, t, o) { #{} } fn frame(i, s) { #{lat: 0, lon: 0, alt: 100, heading: 0, pitch: 0} }",
        )
        .unwrap();
        start(&mut host, "map", None, &seen, &camera);
        let refused = host.frame(&input(), &seen, &camera, 60.0, 0.0).unwrap();
        assert!(
            refused
                .as_ref()
                .is_err_and(|error| error.contains("not a Camera")),
            "{refused:?}"
        );
    }
}
