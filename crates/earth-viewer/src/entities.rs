//! The scene's state as data: each entity's description, the poses it holds and when they
//! are shown, and its pose resolved to ECEF for this frame. The page's WebSocket and a host's
//! messages take the same path here, through [`SceneInput`]. What draws an entity, its model
//! and its shape, belongs to the ECS: the state holds their handles and says when one goes
//! or an entity needs drawing. It builds on every target, so its tests run on any host.
//!
//! [`SceneClock::Arrival`] shows each entity behind the newest pose it holds, on the page's
//! real clock, by as much as its poses lately arrive late (see `timing`), and keeps 64 poses
//! and 5 seconds of them. [`SceneClock::At`] shows every entity at the host's time, and keeps
//! the last pose at or before it and every later one, up to 1,024. A replacement is a cut:
//! the entities it describes stay, the others leave, every pose held is dropped and the clock
//! is the replacement's time.
use std::collections::{BTreeMap, BTreeSet, VecDeque};

use bevy::{
    ecs::{entity::Entity, message::Message as BevyMessage, resource::Resource},
    math::{DQuat, DVec3},
};
use earth_scene::{Entity as Described, EntityId, Message, Place};

use crate::{
    attitude,
    cameras::{Mount, Seen},
    geo,
    shape_mesh::ShapePoint,
    timing::Timing,
};

/// Under [`SceneClock::Arrival`], the most poses an entity keeps, and the oldest, seconds
/// behind its newest.
pub const KEPT_POSES: usize = 64;
pub const KEPT_S: f64 = 5.0;
/// Under [`SceneClock::At`], the most poses an entity holds.
pub const HELD_POSES: usize = 1_024;

/// What the scene takes: from the page's WebSocket, or from a host in memory.
#[derive(Debug, Clone, PartialEq, BevyMessage)]
pub enum SceneInput {
    /// The source started over: every entity leaves.
    Reset,
    /// One message, checked as the WebSocket's are.
    Message(Message),
    /// The scene replaced by a snapshot at `t`, in the seconds of its poses' `t`.
    Replace { t: f64, messages: Vec<Message> },
    /// The feed paused, and of its poses meanwhile only each entity's newest follows: under
    /// `Arrival`, each entity's clock starts over from its next pose.
    Resume,
}

/// When the scene's entities are shown.
#[derive(Resource, Debug, Clone, Copy, PartialEq, Default)]
pub enum SceneClock {
    /// Behind each entity's newest pose, by as much as its poses lately arrive late.
    #[default]
    Arrival,
    /// Every entity at this time, in the seconds of its poses' `t`.
    At(f64),
}

/// One pose as kept: at the Earth's level, in ECEF, the rotation from the entity's axes to
/// ECEF; for a child, in its parent's frame.
#[derive(Debug, Clone, Copy)]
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

/// An entity as the scene holds it.
pub struct Tracked {
    pub(crate) described: Described,
    samples: VecDeque<Sample>,
    /// When the page shows it, on the driver's clock.
    timing: Timing,
    /// This frame's pose: ECEF, and the rotation from its axes to ECEF.
    pub(crate) world: Option<(DVec3, DQuat)>,
    pub(crate) mounts: BTreeMap<String, Mount>,
    /// Its model's root, while it has one.
    pub(crate) model: Option<Entity>,
    /// A shape's drawing, for an entity with a shape.
    pub(crate) drawn: Option<Drawn>,
}

impl Tracked {
    fn new(described: Described) -> Self {
        Self {
            described,
            samples: VecDeque::new(),
            timing: Timing::default(),
            world: None,
            mounts: BTreeMap::new(),
            model: None,
            drawn: None,
        }
    }

    /// Its description.
    pub fn described(&self) -> &Described {
        &self.described
    }

    /// Its pose this frame: ECEF metres, and the rotation from its axes to ECEF. None before
    /// it has a pose, or while its parent has none.
    pub fn world(&self) -> Option<(DVec3, DQuat)> {
        self.world
    }

    /// The poses it holds, by `t`.
    pub fn held(&self) -> impl Iterator<Item = f64> + '_ {
        self.samples.iter().map(|sample| sample.t)
    }

    fn forget_poses(&mut self) {
        self.samples.clear();
        self.timing = Timing::default();
    }

    /// What draws it, to despawn.
    fn handles(self) -> impl Iterator<Item = Entity> {
        self.model
            .into_iter()
            .chain(self.drawn.map(|drawn| drawn.root))
    }
}

/// What taking the scene's input asks of the ECS.
#[derive(Debug, Default)]
pub struct Applied {
    /// What drew entities that left or changed.
    pub despawn: Vec<Entity>,
    /// Entities whose description changed: each is drawn with what it lacks, a model or a
    /// shape its description names.
    pub describe: Vec<EntityId>,
    /// Messages refused and poses dropped, and why.
    pub warnings: Vec<String>,
}

/// The scene: its entities, and the camera scripts it offered since the camera host last
/// took them.
#[derive(Resource, Default)]
pub struct Scene {
    pub(crate) entities: BTreeMap<EntityId, Tracked>,
    pub(crate) offered: Vec<(String, String)>,
    /// A replacement was taken since the camera last looked: scripted cameras start again.
    pub(crate) replaced: bool,
}

impl Scene {
    /// Its entities, by `id`.
    pub fn entities(&self) -> &BTreeMap<EntityId, Tracked> {
        &self.entities
    }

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

    /// Take one input at page time `now`, seconds of real time.
    pub fn take(
        &mut self,
        input: SceneInput,
        now: f64,
        clock: &mut SceneClock,
        applied: &mut Applied,
    ) {
        match input {
            SceneInput::Reset => {
                for tracked in std::mem::take(&mut self.entities).into_values() {
                    applied.despawn.extend(tracked.handles());
                }
            }
            SceneInput::Message(message) => self.apply(message, now, *clock, applied),
            SceneInput::Replace { t, messages } => {
                self.replace(t, messages, now, clock, applied);
            }
            SceneInput::Resume => {
                for tracked in self.entities.values_mut() {
                    tracked.timing.resume();
                }
            }
        }
    }

    fn replace(
        &mut self,
        t: f64,
        messages: Vec<Message>,
        now: f64,
        clock: &mut SceneClock,
        applied: &mut Applied,
    ) {
        if !t.is_finite() {
            applied.warnings.push(format!(
                "a replacement at {t} was refused: its time is not a number"
            ));
            return;
        }
        // Descriptions first, so that the snapshot's poses find their entities.
        let (described, rest): (Vec<Message>, Vec<Message>) = messages
            .into_iter()
            .partition(|message| matches!(message, Message::Entity(_)));
        let kept: BTreeSet<EntityId> = described
            .iter()
            .filter(|message| message.check().is_ok())
            .filter_map(|message| match message {
                Message::Entity(entity) => Some(entity.id.clone()),
                _ => None,
            })
            .collect();
        let gone: Vec<EntityId> = self
            .entities
            .keys()
            .filter(|id| !kept.contains(*id))
            .cloned()
            .collect();
        for id in gone {
            if let Some(tracked) = self.entities.remove(&id) {
                applied.despawn.extend(tracked.handles());
            }
        }
        for tracked in self.entities.values_mut() {
            tracked.forget_poses();
        }
        *clock = SceneClock::At(t);
        for message in described.into_iter().chain(rest) {
            self.apply(message, now, *clock, applied);
        }
        self.replaced = true;
    }

    fn apply(&mut self, message: Message, now: f64, clock: SceneClock, applied: &mut Applied) {
        if let Err(error) = message.check() {
            applied
                .warnings
                .push(format!("a scene message was refused: {error}"));
            return;
        }
        match message {
            Message::Entity(described) => self.describe(described, applied),
            Message::Pose(pose) => self.pose(&pose, now, clock, applied),
            Message::Remove(remove) => self.remove(remove.id, applied),
            Message::Camera(camera) => self
                .offered
                .push((camera.name.as_str().to_owned(), camera.script)),
            Message::Error(refusal) => applied
                .warnings
                .push(format!("the scene refused: {}", refusal.detail)),
        }
    }

    /// An entity's description: a new model, shape or tint draws it again, and a new parent
    /// starts its poses over.
    fn describe(&mut self, described: Described, applied: &mut Applied) {
        let id = described.id.clone();
        let tracked = self
            .entities
            .entry(id.clone())
            .or_insert_with(|| Tracked::new(described.clone()));
        let reshape = tracked.drawn.is_none()
            || tracked.described.shape != described.shape
            || tracked.described.tint != described.tint;
        if reshape && let Some(drawn) = tracked.drawn.take() {
            applied.despawn.push(drawn.root);
        }
        // A new tint takes a new instance, whose materials are tinted as they arrive.
        let remodel = tracked.model.is_none()
            || tracked.described.model != described.model
            || tracked.described.tint != described.tint;
        if remodel {
            if let Some(model) = tracked.model.take() {
                applied.despawn.push(model);
            }
            tracked.mounts.clear();
        }
        if tracked.described.parent != described.parent {
            tracked.forget_poses();
        }
        tracked.described = described;
        if reshape || remodel {
            applied.describe.push(id);
        }
    }

    fn pose(
        &mut self,
        pose: &earth_scene::Pose,
        now: f64,
        clock: SceneClock,
        applied: &mut Applied,
    ) {
        let Some(tracked) = self.entities.get_mut(&pose.id) else {
            return;
        };
        let Ok(place) = pose.place() else {
            return;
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
        match clock {
            SceneClock::Arrival => {
                // A driver that joined again starts its clock over: start the entity over.
                if tracked.samples.back().is_some_and(|last| sample.t < last.t) {
                    tracked.forget_poses();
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
            SceneClock::At(_) => match tracked
                .samples
                .binary_search_by(|held| held.t.total_cmp(&sample.t))
            {
                Ok(index) => tracked.samples[index] = sample,
                Err(_) if tracked.samples.len() >= HELD_POSES => applied.warnings.push(format!(
                    "the pose of `{}` at {} was dropped: an entity holds {HELD_POSES} poses",
                    pose.id, pose.t
                )),
                Err(index) => tracked.samples.insert(index, sample),
            },
        }
    }

    /// The entity leaves, with its children.
    fn remove(&mut self, id: EntityId, applied: &mut Applied) {
        let mut gone = vec![id];
        let mut index = 0;
        while index < gone.len() {
            let parent = gone[index].clone();
            gone.extend(
                self.entities
                    .iter()
                    .filter(|(_, tracked)| tracked.described.parent.as_ref() == Some(&parent))
                    .map(|(id, _)| id.clone()),
            );
            index += 1;
        }
        for id in gone {
            if let Some(tracked) = self.entities.remove(&id) {
                applied.despawn.extend(tracked.handles());
            }
        }
    }

    /// Every entity's pose at page time `now`, resolved to ECEF. Under the host's clock, the
    /// poses before the last at or before its time are let go.
    pub fn resolve(&mut self, now: f64, clock: SceneClock) {
        let own: BTreeMap<EntityId, Option<(DVec3, DQuat)>> = self
            .entities
            .iter_mut()
            .map(|(id, tracked)| {
                if let Some(drawn) = &tracked.drawn {
                    return (id.clone(), Some(drawn.pose()));
                }
                let at = match clock {
                    SceneClock::Arrival => tracked.timing.shown(now),
                    SceneClock::At(t) => {
                        let after = tracked.samples.partition_point(|sample| sample.t <= t);
                        tracked.samples.drain(..after.saturating_sub(1));
                        Some(t)
                    }
                };
                (id.clone(), at.and_then(|at| shown(&tracked.samples, at)))
            })
            .collect();
        let mut world: BTreeMap<EntityId, Option<(DVec3, DQuat)>> = BTreeMap::new();
        let ids: Vec<EntityId> = self.entities.keys().cloned().collect();
        for id in &ids {
            resolve(id, &self.entities, &own, &mut world, 0);
        }
        for (id, tracked) in &mut self.entities {
            tracked.world = world.get(id).copied().flatten();
        }
    }
}

/// An entity's pose at `at`, in its parent's frame: between the two poses around that moment,
/// or the nearest when none brackets it.
fn shown(samples: &VecDeque<Sample>, at: f64) -> Option<(DVec3, DQuat)> {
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

#[cfg(test)]
mod tests {
    use earth_scene::{Model, Pose, Remove};

    use super::*;
    use crate::{
        camera::Pose as CameraPose,
        cameras::{CameraHost, Choice, Input},
    };

    const STOCKHOLM: (f64, f64) = (59.3275, 18.0543);

    fn id(text: &str) -> EntityId {
        EntityId::parse(text).unwrap()
    }

    fn entity(name: &str, model: Option<&str>) -> Message {
        let mut described = Described::new(id(name));
        described.model = model.map(|url| Model::new(url).unwrap());
        Message::Entity(described)
    }

    /// Where the producer flies `name` at `t`: due east from Stockholm at 50 m/s, 500 m up,
    /// `b` a kilometre north of `a`.
    fn place(name: &str, t: f64) -> (f64, f64, f64) {
        let north = if name == "b" { 1_000.0 } else { 0.0 };
        let east = 50.0 * t;
        let (lat, lon) = STOCKHOLM;
        let lat = lat + north / 111_320.0;
        let lon = lon + east / (111_320.0 * lat.to_radians().cos());
        (lat, lon, 500.0)
    }

    fn pose(name: &str, t: f64) -> Message {
        let (lat, lon, alt) = place(name, t);
        Message::Pose(Pose {
            id: id(name),
            t,
            lat: Some(lat),
            lon: Some(lon),
            alt: Some(alt),
            x: None,
            y: None,
            z: None,
            heading: 90.0,
            pitch: 0.0,
            roll: 0.0,
        })
    }

    /// Poses every tenth of a second from `from` to `to`, inclusive.
    fn poses(name: &str, from: f64, to: f64) -> Vec<Message> {
        let steps = ((to - from) * 10.0).round() as usize;
        (0..=steps)
            .map(|step| pose(name, from + step as f64 / 10.0))
            .collect()
    }

    fn handle(index: u32) -> Entity {
        Entity::from_raw_u32(index).unwrap()
    }

    /// A scene fed the inputs in order, its models drawn with fresh handles as an ECS would.
    struct Fed {
        scene: Scene,
        clock: SceneClock,
        next: u32,
        despawned: Vec<Entity>,
        warnings: Vec<String>,
    }

    impl Fed {
        fn new() -> Self {
            Self {
                scene: Scene::default(),
                clock: SceneClock::default(),
                next: 1,
                despawned: Vec::new(),
                warnings: Vec::new(),
            }
        }

        fn take(&mut self, input: SceneInput) {
            self.take_at(input, 0.0);
        }

        /// The input taken at page time `now`.
        fn take_at(&mut self, input: SceneInput, now: f64) {
            let mut applied = Applied::default();
            self.scene.take(input, now, &mut self.clock, &mut applied);
            for id in applied.describe {
                if let Some(tracked) = self.scene.entities.get_mut(&id)
                    && tracked.model.is_none()
                    && tracked.described.model.is_some()
                {
                    tracked.model = Some(handle(self.next));
                    self.next += 1;
                }
            }
            self.despawned.extend(applied.despawn);
            self.warnings.extend(applied.warnings);
        }

        fn message(&mut self, message: Message) {
            self.take(SceneInput::Message(message));
        }

        /// The frame at the host's time `t`.
        fn at(&mut self, t: f64) {
            self.clock = SceneClock::At(t);
            self.scene.resolve(0.0, self.clock);
        }

        fn ids(&self) -> Vec<&str> {
            self.scene.entities.keys().map(EntityId::as_str).collect()
        }

        /// Where `name` is shown, against where the producer flies it at `t`, metres apart.
        fn off(&self, name: &str, t: f64) -> f64 {
            let (pos, _) = self.scene.entities[&id(name)].world.unwrap();
            let (lat, lon, alt) = place(name, t);
            (pos - geo::ecef(lat, lon, alt)).length()
        }

        fn model(&self, name: &str) -> Option<Entity> {
            self.scene
                .entities
                .get(&id(name))
                .and_then(|tracked| tracked.model)
        }
    }

    const MODEL: &str = "https://example.com/aircraft.glb";

    /// The design's acceptance example: two entities fed locally, one followed, the time
    /// held, then a seek forward and one backward across the other's leaving at 30 s.
    #[test]
    fn a_host_feeds_follows_holds_and_seeks_across_a_removal() {
        let mut fed = Fed::new();
        let mut host = CameraHost::default();
        // The host's clock before its first poses: they are kept by its rule.
        fed.clock = SceneClock::At(0.0);
        fed.message(entity("a", Some(MODEL)));
        fed.message(entity("b", Some(MODEL)));
        for message in poses("a", 0.0, 20.0)
            .into_iter()
            .chain(poses("b", 0.0, 20.0))
        {
            fed.message(message);
        }
        assert!(fed.warnings.is_empty(), "{:?}", fed.warnings);
        let (model_a, model_b) = (fed.model("a").unwrap(), fed.model("b").unwrap());

        // Shown between the poses around 5.05 s, on the producer's straight path.
        fed.at(5.05);
        assert_eq!(fed.ids(), ["a", "b"]);
        assert!(fed.off("a", 5.05) < 0.01, "{}", fed.off("a", 5.05));
        assert!(fed.off("b", 5.05) < 0.01, "{}", fed.off("b", 5.05));
        // Only the last pose at or before the time is kept behind it.
        let held: Vec<f64> = fed.scene.entities[&id("a")].held().collect();
        assert!(
            (held[0] - 5.0).abs() < 1e-9 && held.len() == 151,
            "{held:?}"
        );

        // Follow `a`: the camera stands behind it.
        let free = CameraPose::look_at(&crate::camera::View::WHOLE_EARTH.look(0.0));
        let follow = Choice {
            name: "follow".to_owned(),
            target: Some("a".to_owned()),
            option: None,
        };
        host.start(follow.clone(), &fed.scene.seen(), &free, 60.0)
            .unwrap();
        let shot = |host: &mut CameraHost, fed: &Fed| {
            host.frame(&Input::default(), &fed.scene.seen(), &free, 60.0, 0.0)
                .unwrap()
                .unwrap()
                .pose
        };
        let behind = shot(&mut host, &fed);
        let (a_pos, _) = fed.scene.entities[&id("a")].world.unwrap();
        assert!(((behind.pos - a_pos).length() - 120.0).abs() < 1.0);

        // Held: the same time on later frames shows the same places, and the camera still
        // answers its input.
        fed.at(5.05);
        fed.at(5.05);
        assert!(fed.off("a", 5.05) < 0.01);
        let zoomed = host
            .frame(
                &Input {
                    wheel: 3.0,
                    ..Input::default()
                },
                &fed.scene.seen(),
                &free,
                60.0,
                0.0,
            )
            .unwrap()
            .unwrap()
            .pose;
        assert!((zoomed.pos - a_pos).length() < (behind.pos - a_pos).length() - 10.0);

        // Forward past `b`'s leaving at 30 s: the snapshot at 40 s holds `a` alone.
        let snapshot = |t: f64, names: &[&str]| SceneInput::Replace {
            t,
            messages: names
                .iter()
                .map(|name| entity(name, Some(MODEL)))
                .chain(names.iter().flat_map(|name| poses(name, t, t + 10.0)))
                .collect(),
        };
        fed.take(snapshot(40.0, &["a"]));
        assert_eq!(fed.clock, SceneClock::At(40.0));
        fed.scene.resolve(0.0, fed.clock);
        assert_eq!(fed.ids(), ["a"]);
        assert_eq!(fed.model("a"), Some(model_a), "a's model stays");
        assert_eq!(fed.despawned, [model_b], "b's model goes");
        assert!(fed.off("a", 40.0) < 0.01, "{}", fed.off("a", 40.0));
        assert!(std::mem::take(&mut fed.scene.replaced));
        assert_eq!(host.restart(&fed.scene.seen(), &free, 60.0), Some(Ok(())));
        assert_eq!(host.active(), Some(&follow), "a's camera starts again");
        let (a_pos, _) = fed.scene.entities[&id("a")].world.unwrap();
        let behind = shot(&mut host, &fed);
        assert!(
            ((behind.pos - a_pos).length() - 120.0).abs() < 1.0,
            "the follow camera snaps behind a at once"
        );

        // Back to 10 s, where `b` is in the scene again with a model of its own.
        fed.take(snapshot(10.0, &["a", "b"]));
        fed.scene.resolve(0.0, fed.clock);
        assert_eq!(fed.ids(), ["a", "b"]);
        assert_eq!(fed.model("a"), Some(model_a));
        assert!(fed.model("b").is_some_and(|model| model != model_b));
        assert!(fed.off("a", 10.0) < 0.01 && fed.off("b", 10.0) < 0.01);
        let held: Vec<f64> = fed.scene.entities[&id("a")].held().collect();
        assert!(held.iter().all(|t| *t >= 10.0), "no pose of 40 s is left");

        // Follow `b`, then seek past its leaving: the camera is handed back.
        let follow_b = Choice {
            target: Some("b".to_owned()),
            ..follow
        };
        host.start(follow_b, &fed.scene.seen(), &free, 60.0)
            .unwrap();
        fed.take(snapshot(35.0, &["a"]));
        fed.scene.resolve(0.0, fed.clock);
        assert_eq!(host.restart(&fed.scene.seen(), &free, 60.0), Some(Ok(())));
        assert_eq!(host.active(), None, "b left: the free camera");
        assert!(fed.warnings.is_empty(), "{:?}", fed.warnings);
    }

    #[test]
    fn under_the_host_s_clock_an_entity_holds_1024_poses_and_a_pose_at_the_same_time_replaces() {
        let mut fed = Fed::new();
        fed.clock = SceneClock::At(0.0);
        fed.message(entity("a", None));
        for step in 0..1_100 {
            fed.message(pose("a", f64::from(step) / 10.0));
        }
        assert_eq!(fed.scene.entities[&id("a")].held().count(), HELD_POSES);
        assert_eq!(fed.warnings.len(), 1_100 - HELD_POSES);
        assert!(
            fed.warnings[0].contains("`a` at 102.4 was dropped"),
            "{}",
            fed.warnings[0]
        );

        // Out of order, and again at a time held: in time order, the newest kept.
        let mut fed = Fed::new();
        fed.clock = SceneClock::At(0.0);
        fed.message(entity("a", None));
        for t in [3.0, 1.0, 2.0] {
            fed.message(pose("a", t));
        }
        fed.message(pose("b", 2.0));
        let Message::Pose(mut moved) = pose("a", 2.0) else {
            unreachable!()
        };
        moved.alt = Some(900.0);
        fed.message(Message::Pose(moved));
        assert_eq!(
            fed.scene.entities[&id("a")].held().collect::<Vec<_>>(),
            [1.0, 2.0, 3.0]
        );
        fed.at(2.0);
        let (pos, _) = fed.scene.entities[&id("a")].world.unwrap();
        assert!((geo::geodetic(pos).2 - 900.0).abs() < 1e-6);
    }

    #[test]
    fn a_held_time_holds_every_entity_and_moving_it_moves_them() {
        let mut fed = Fed::new();
        fed.clock = SceneClock::At(0.0);
        fed.message(entity("a", None));
        for message in poses("a", 0.0, 10.0) {
            fed.message(message);
        }
        fed.at(2.0);
        let first = fed.scene.entities[&id("a")].world.unwrap().0;
        fed.at(2.0);
        assert_eq!(fed.scene.entities[&id("a")].world.unwrap().0, first);
        fed.at(3.0);
        let moved = (fed.scene.entities[&id("a")].world.unwrap().0 - first).length();
        let ecef = |t: f64| {
            let (lat, lon, alt) = place("a", t);
            geo::ecef(lat, lon, alt)
        };
        let flown = (ecef(3.0) - ecef(2.0)).length();
        assert!(
            flown > 49.0 && (moved - flown).abs() < 0.01,
            "{moved} {flown}"
        );
        // Before its first pose and after its last, the nearest.
        fed.at(20.0);
        assert!(fed.off("a", 10.0) < 0.01);
    }

    #[test]
    fn messages_built_in_memory_pass_the_scene_s_checks() {
        let mut fed = Fed::new();
        fed.message(entity("a", None));
        let Message::Pose(mut wrong) = pose("a", 1.0) else {
            unreachable!()
        };
        wrong.lat = Some(91.0);
        fed.message(Message::Pose(wrong));
        let mut own_parent = Described::new(id("c"));
        own_parent.parent = Some(id("c"));
        fed.message(Message::Entity(own_parent));
        assert_eq!(fed.ids(), ["a"]);
        assert_eq!(fed.scene.entities[&id("a")].held().count(), 0);
        assert_eq!(fed.warnings.len(), 2, "{:?}", fed.warnings);
        // A replacement refuses a description that fails, and its entity is not kept.
        let mut fed = Fed::new();
        fed.message(entity("c", None));
        let mut own_parent = Described::new(id("c"));
        own_parent.parent = Some(id("c"));
        fed.take(SceneInput::Replace {
            t: 0.0,
            messages: vec![Message::Entity(own_parent)],
        });
        assert!(fed.ids().is_empty());
    }

    #[test]
    fn a_replacement_keeps_a_model_only_where_its_model_and_tint_stay() {
        let mut fed = Fed::new();
        fed.message(entity("a", Some(MODEL)));
        fed.message(entity("b", Some(MODEL)));
        let (model_a, model_b) = (fed.model("a").unwrap(), fed.model("b").unwrap());
        let Message::Entity(mut tinted) = entity("b", Some(MODEL)) else {
            unreachable!()
        };
        tinted.tint = Some(earth_scene::Tint::parse("#e8423a").unwrap());
        fed.take(SceneInput::Replace {
            t: 5.0,
            messages: vec![entity("a", Some(MODEL)), Message::Entity(tinted)],
        });
        assert_eq!(fed.model("a"), Some(model_a));
        assert_eq!(fed.despawned, [model_b]);
        assert!(fed.model("b").is_some_and(|model| model != model_b));
    }

    #[test]
    fn under_arrival_a_driver_that_starts_its_clock_over_starts_its_entity_over() {
        let mut fed = Fed::new();
        fed.message(entity("a", None));
        for message in poses("a", 0.0, 10.0) {
            fed.message(message);
        }
        let kept = fed.scene.entities[&id("a")].held().count();
        assert!(kept <= KEPT_POSES && kept > 40, "{kept}");
        fed.message(pose("a", 0.5));
        assert_eq!(
            fed.scene.entities[&id("a")].held().collect::<Vec<_>>(),
            [0.5]
        );
        fed.message(Message::Remove(Remove { id: id("a") }));
        assert!(fed.ids().is_empty());
    }

    /// A page hidden for 60 seconds keeps only the newest pose of each entity and, shown
    /// again, resumes: the moving entity is shown at that pose at once and then at its live
    /// poses, its model kept, and the still entity stays where it was put.
    #[test]
    fn under_arrival_a_resume_shows_the_newest_pose_at_once_and_keeps_models() {
        let mut fed = Fed::new();
        fed.message(entity("a", Some(MODEL)));
        fed.message(entity("s", None));
        fed.take_at(SceneInput::Message(pose("s", 0.0)), 0.05);
        for message in poses("a", 0.0, 10.0) {
            let Message::Pose(sample) = &message else {
                unreachable!()
            };
            let at = sample.t + 0.05;
            fed.take_at(SceneInput::Message(message), at);
            fed.scene.resolve(at, SceneClock::Arrival);
        }
        let model = fed.model("a");
        assert!(model.is_some());
        fed.take_at(SceneInput::Resume, 70.0);
        fed.take_at(SceneInput::Message(pose("a", 69.9)), 70.0);
        fed.scene.resolve(70.0, SceneClock::Arrival);
        assert!(fed.off("a", 69.9) < 0.01, "{}", fed.off("a", 69.9));
        for message in poses("a", 70.0, 71.0) {
            let Message::Pose(sample) = &message else {
                unreachable!()
            };
            fed.take_at(SceneInput::Message(message.clone()), sample.t + 0.05);
        }
        // Shown the least delay behind the fastest arrival: 70.85 at page time 71.0.
        fed.scene.resolve(71.0, SceneClock::Arrival);
        assert!(fed.off("a", 70.85) < 0.01, "{}", fed.off("a", 70.85));
        assert_eq!(fed.model("a"), model);
        assert!(fed.despawned.is_empty());
        assert!(fed.off("s", 0.0) < 1e-6);
    }
}
