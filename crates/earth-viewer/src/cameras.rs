//! The cameras a person chooses: the free camera is the globe's own controls, and every
//! other camera is a Rhai script, in the same Rhai as Axionomy's packages. The globe
//! embeds four, `follow`, `orbit`, `mount` and `tower`, and a scene's `camera` messages
//! add more or replace them by name. A script defines `title()`, optionally
//! `options(scene, target)`, `start(scene, target, option)`, which gives its state or `()`
//! when it does not apply, and `frame(input, scene)`, called every frame with its state as
//! `this`, which gives a camera `#{lat, lon, alt, heading, pitch, roll, fov}` or `()` to
//! hand the camera back. It reads nothing and writes nothing but what it returns, and each
//! call may take 100,000 operations.
use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex, PoisonError},
};

use bevy::math::{DQuat, DVec3};
use rhai::{AST, CallFnOptions, Dynamic, Engine, EvalAltResult, Map, Scope};

use crate::{
    attitude,
    camera::{Look, Pose},
    geo,
};

/// The most operations one call of a camera script may take.
const MAX_OPERATIONS: u64 = 100_000;
/// The globe's own cameras, by name.
const BUILT_IN: [(&str, &str); 4] = [
    ("follow", include_str!("../cameras/follow.rhai")),
    ("orbit", include_str!("../cameras/orbit.rhai")),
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

/// An entity as a camera script sees it.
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

/// What a camera script reads each frame besides its state.
#[derive(Debug, Clone, Default)]
pub struct Input {
    pub dt: f64,
    /// CSS pixels the pointer moved with the left button held, since the last frame.
    pub drag: (f64, f64),
    /// Wheel notches, toward the screen positive.
    pub wheel: f64,
    pub keys: Vec<String>,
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
    ast: AST,
}

struct Active {
    choice: Choice,
    state: Dynamic,
}

/// The entities the helpers `mount` and `offset` read this frame.
type Table = Arc<Mutex<BTreeMap<String, Seen>>>;

/// The camera scripts and the one running.
#[derive(bevy::prelude::Resource)]
pub struct CameraHost {
    engine: Engine,
    table: Table,
    scripts: BTreeMap<String, Script>,
    active: Option<Active>,
}

/// A number a script may have written as an integer.
fn number(value: &Dynamic) -> Result<f64, Box<EvalAltResult>> {
    value
        .as_float()
        .or_else(|_| value.as_int().map(|value| value as f64))
        .map_err(|kind| format!("a number, not {kind}").into())
}

fn field(map: &Map, name: &str) -> Result<f64, Box<EvalAltResult>> {
    number(map.get(name).ok_or_else(|| format!("no `{name}`"))?)
}

/// A camera's pose as a script's map.
fn camera_map(pose: &Pose, fov_deg: f64) -> Map {
    let (lat, lon, alt) = geo::geodetic(pose.pos);
    let (heading, pitch, roll) = attitude::of_camera(pose);
    let mut map = Map::new();
    for (name, value) in [
        ("lat", lat),
        ("lon", lon),
        ("alt", alt),
        ("heading", heading),
        ("pitch", pitch),
        ("roll", roll),
        ("fov", fov_deg),
    ] {
        map.insert(name.into(), value.into());
    }
    map
}

/// A script's camera map as a pose and a field of view, when it is within a view's bounds.
fn shot(map: &Map, fallback_fov: f64) -> Result<Shot, String> {
    let get = |name| field(map, name).map_err(|error| error.to_string());
    let (lat, lon, alt) = (get("lat")?, get("lon")?, get("alt")?);
    let (heading, pitch) = (get("heading")?, get("pitch")?);
    let roll = get("roll").unwrap_or(0.0);
    let fov_deg = get("fov").unwrap_or(fallback_fov);
    let finite = [lat, lon, alt, heading, pitch, roll, fov_deg]
        .iter()
        .all(|value| value.is_finite());
    if !finite
        || !(-90.0..=90.0).contains(&lat)
        || !(-1_000.0..=crate::camera::HIGHEST_M).contains(&alt)
        || !(1.0..=120.0).contains(&fov_deg)
    {
        return Err(format!("the camera is outside a view's bounds: {map:?}"));
    }
    let lon = (lon + 180.0).rem_euclid(360.0) - 180.0;
    Ok(Shot {
        pose: attitude::camera(lat, lon, alt, heading, pitch.clamp(-90.0, 90.0), roll),
        fov_deg,
    })
}

fn engine(table: &Table) -> Engine {
    let mut engine = Engine::new();
    engine.set_max_operations(MAX_OPERATIONS);
    engine.set_max_expr_depths(64, 32);
    engine.set_max_call_levels(32);
    engine.on_print(|_| {});
    engine.on_debug(|_, _, _| {});
    engine.register_fn(
        "look_at",
        |lat: Dynamic,
         lon: Dynamic,
         alt: Dynamic,
         range: Dynamic,
         heading: Dynamic,
         pitch: Dynamic|
         -> Result<Map, Box<EvalAltResult>> {
            let pose = Pose::look_at(&Look {
                target: geo::ecef(number(&lat)?, number(&lon)?, number(&alt)?),
                range: number(&range)?.max(0.1),
                heading: number(&heading)?,
                pitch: number(&pitch)?.clamp(-90.0, 90.0),
            });
            Ok(camera_map(&pose, 60.0))
        },
    );
    engine.register_fn(
        "look_around",
        |camera: Map,
         yaw: Dynamic,
         rise: Dynamic,
         fov: Dynamic|
         -> Result<Map, Box<EvalAltResult>> {
            let base =
                shot(&camera, 60.0).map_err(|error| -> Box<EvalAltResult> { error.into() })?;
            let turned = base.pose.rot
                * DQuat::from_rotation_y(number(&yaw)?.to_radians())
                * DQuat::from_rotation_x(number(&rise)?.to_radians());
            let pose = Pose {
                pos: base.pose.pos,
                rot: turned.normalize(),
            };
            Ok(camera_map(&pose, number(&fov)?))
        },
    );
    let mounts = table.clone();
    engine.register_fn(
        "mount",
        move |entity: Map, name: &str| -> Result<Dynamic, Box<EvalAltResult>> {
            let id = entity
                .get("id")
                .and_then(|id| id.clone().into_string().ok())
                .ok_or("an entity has an `id`")?;
            let table = mounts.lock().unwrap_or_else(PoisonError::into_inner);
            let Some((seen, mount)) = table
                .get(&id)
                .and_then(|seen| seen.mounts.get(name).map(|mount| (seen, mount)))
            else {
                return Ok(Dynamic::UNIT);
            };
            let pose = Pose {
                pos: seen.pos + seen.rot * mount.offset,
                rot: (seen.rot * mount.rot).normalize(),
            };
            Ok(camera_map(&pose, mount.fov_deg).into())
        },
    );
    let offsets = table.clone();
    engine.register_fn(
        "offset",
        move |entity: Map,
              x: Dynamic,
              y: Dynamic,
              z: Dynamic|
              -> Result<Dynamic, Box<EvalAltResult>> {
            let id = entity
                .get("id")
                .and_then(|id| id.clone().into_string().ok())
                .ok_or("an entity has an `id`")?;
            let table = offsets.lock().unwrap_or_else(PoisonError::into_inner);
            let Some(seen) = table.get(&id) else {
                return Ok(Dynamic::UNIT);
            };
            let point = seen.pos + seen.rot * DVec3::new(number(&x)?, number(&y)?, number(&z)?);
            let (lat, lon, alt) = geo::geodetic(point);
            let mut map = Map::new();
            map.insert("lat".into(), lat.into());
            map.insert("lon".into(), lon.into());
            map.insert("alt".into(), alt.into());
            Ok(map.into())
        },
    );
    engine.register_fn(
        "destination",
        |lat: Dynamic,
         lon: Dynamic,
         bearing: Dynamic,
         metres: Dynamic|
         -> Result<Map, Box<EvalAltResult>> {
            let (lat, lon) = earth_scene::geo::destination(
                number(&lat)?,
                number(&lon)?,
                number(&bearing)?,
                number(&metres)?,
            );
            let mut map = Map::new();
            map.insert("lat".into(), lat.into());
            map.insert("lon".into(), lon.into());
            Ok(map)
        },
    );
    engine.register_fn(
        "bearing",
        |lat: Dynamic,
         lon: Dynamic,
         to_lat: Dynamic,
         to_lon: Dynamic|
         -> Result<f64, Box<EvalAltResult>> {
            Ok(earth_scene::geo::bearing(
                number(&lat)?,
                number(&lon)?,
                number(&to_lat)?,
                number(&to_lon)?,
            ))
        },
    );
    engine.register_fn(
        "distance",
        |lat: Dynamic,
         lon: Dynamic,
         to_lat: Dynamic,
         to_lon: Dynamic|
         -> Result<f64, Box<EvalAltResult>> {
            Ok(earth_scene::geo::distance(
                number(&lat)?,
                number(&lon)?,
                number(&to_lat)?,
                number(&to_lon)?,
            ))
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
        let table = Table::default();
        let mut host = Self {
            engine: engine(&table),
            table,
            scripts: BTreeMap::new(),
            active: None,
        };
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
        let ast = self
            .engine
            .compile(source)
            .map_err(|error| format!("camera `{name}` does not compile: {error}"))?;
        let title = self
            .engine
            .call_fn::<Dynamic>(&mut Scope::new(), &ast, "title", ())
            .ok()
            .and_then(|title| title.into_string().ok())
            .unwrap_or_else(|| name.to_owned());
        self.scripts.insert(name.to_owned(), Script { title, ast });
        if self
            .active
            .as_ref()
            .is_some_and(|active| active.choice.name == name)
        {
            self.active = None;
        }
        Ok(())
    }

    /// The camera running, if a script's.
    pub fn active(&self) -> Option<&Choice> {
        self.active.as_ref().map(|active| &active.choice)
    }

    pub fn stop(&mut self) {
        self.active = None;
    }

    /// The scene as scripts see it, and the table the helpers read, for this frame.
    fn scene(&self, seen: &[Seen], camera: &Pose, fov_deg: f64, t: f64) -> Dynamic {
        let mut entities = Map::new();
        for entity in seen {
            let (lat, lon, alt) = geo::geodetic(entity.pos);
            let (heading, pitch, roll) = attitude::of_body(entity.pos, entity.rot);
            let mut map = Map::new();
            map.insert("id".into(), entity.id.clone().into());
            for (name, value) in [
                ("lat", lat),
                ("lon", lon),
                ("alt", alt),
                ("heading", heading),
                ("pitch", pitch),
                ("roll", roll),
            ] {
                map.insert(name.into(), value.into());
            }
            map.insert(
                "parent".into(),
                entity.parent.clone().map_or(Dynamic::UNIT, Dynamic::from),
            );
            map.insert(
                "label".into(),
                entity.label.clone().map_or(Dynamic::UNIT, Dynamic::from),
            );
            map.insert(
                "props".into(),
                rhai::serde::to_dynamic(&entity.props).unwrap_or(Dynamic::UNIT),
            );
            let mounts: rhai::Array = entity
                .mounts
                .keys()
                .map(|name| Dynamic::from(name.clone()))
                .collect();
            map.insert("mounts".into(), mounts.into());
            entities.insert(entity.id.as_str().into(), map.into());
        }
        *self.table.lock().unwrap_or_else(PoisonError::into_inner) = seen
            .iter()
            .map(|entity| (entity.id.clone(), entity.clone()))
            .collect();
        let mut scene = Map::new();
        scene.insert("t".into(), t.into());
        scene.insert("camera".into(), camera_map(camera, fov_deg).into());
        scene.insert("entities".into(), entities.into());
        scene.into()
    }

    /// The cameras a person may choose for `target`, or with no entity selected.
    pub fn choices(
        &self,
        seen: &[Seen],
        target: Option<&str>,
        camera: &Pose,
        fov_deg: f64,
    ) -> Vec<Listed> {
        let scene = self.scene(seen, camera, fov_deg, 0.0);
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
        let scene = self.scene(seen, camera, fov_deg, 0.0);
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
        let scene = self.scene(seen, camera, fov_deg, t);
        let active = self.active.as_mut()?;
        let script = self.scripts.get(&active.choice.name)?;
        let mut input_map = Map::new();
        input_map.insert("dt".into(), input.dt.into());
        let mut drag = Map::new();
        drag.insert("x".into(), input.drag.0.into());
        drag.insert("y".into(), input.drag.1.into());
        input_map.insert("drag".into(), drag.into());
        input_map.insert("wheel".into(), input.wheel.into());
        let keys: rhai::Array = input.keys.iter().cloned().map(Dynamic::from).collect();
        input_map.insert("keys".into(), keys.into());
        let options = CallFnOptions::new()
            .eval_ast(false)
            .bind_this_ptr(&mut active.state);
        let result = self.engine.call_fn_with_options::<Dynamic>(
            options,
            &mut Scope::new(),
            &script.ast,
            "frame",
            (Dynamic::from(input_map), scene),
        );
        let outcome = match result {
            Err(error) => Err(format!("camera `{}` failed: {error}", active.choice.name)),
            Ok(value) if value.is_unit() => Err(format!("camera `{}` ended", active.choice.name)),
            Ok(value) => match value.try_cast::<Map>() {
                Some(map) => shot(&map, fov_deg),
                None => Err(format!("camera `{}` gave no camera", active.choice.name)),
            },
        };
        if outcome.is_err() {
            self.active = None;
        }
        Some(outcome)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An aircraft heading east over Stockholm at 600 m, banked, with a mount on its nose.
    fn aircraft() -> Seen {
        let (lat, lon) = (59.3275, 18.0546);
        let pos = geo::ecef(lat, lon, 600.0);
        Seen {
            id: "rq180".to_owned(),
            pos,
            rot: attitude::body_to_ecef(lat, lon, 90.0, 0.0, 18.0),
            parent: None,
            label: Some("RQ-180".to_owned()),
            props: serde_json::Map::new(),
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
        assert!(
            host.frame(&input(), &[], &camera, 60.0, 0.1)
                .unwrap()
                .is_err()
        );
        assert!(host.active().is_none());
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
        host.offer(
            "under",
            "fn start(s, t, o) { #{} } fn frame(i, s) { #{lat: 0, lon: 0, alt: -5000, heading: 0, pitch: 0} }",
        )
        .unwrap();
        start(&mut host, "under", None, &seen, &camera);
        assert!(
            host.frame(&input(), &seen, &camera, 60.0, 0.0)
                .unwrap()
                .is_err()
        );
    }
}
