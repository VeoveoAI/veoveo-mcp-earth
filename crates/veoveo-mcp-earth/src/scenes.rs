//! The scenes: live sets of entities that drivers feed and pages show, each kept in memory
//! under its tenant and name while a connection holds it open. `GET /scenes/{name}` on the
//! app origin is its WebSocket of JSON text messages, as `earth-scene` defines them. The
//! server checks each message, keeps each entity's newest description and pose and the
//! scene's camera scripts, and passes every message on to the scene's other connections.
//! A connection that cannot keep up misses poses, never a description or a removal.
use std::{
    collections::{BTreeMap, HashMap},
    sync::{
        Arc, Mutex, PoisonError,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

use axum::{
    Extension, Router,
    extract::{
        Path, State,
        ws::{Message as Frame, WebSocket, WebSocketUpgrade},
    },
    http::StatusCode,
    response::{IntoResponse, Response},
    routing::get,
};
use earth_scene::{
    Camera, CameraName, Entity, EntityId, MAX_ENTITIES, MAX_MESSAGE_BYTES, MAX_POSES_PER_SECOND,
    Message, Place, Pose, Refusal, Remove, SceneName,
};
use futures::{SinkExt as _, StreamExt as _};
use tokio::sync::{Notify, mpsc};
use veoveo_hub_sdk::HubInternalIdentity;
use veoveo_types::TenantId;

/// The messages waiting for one connection beyond its newest poses: descriptions,
/// removals, cameras and refusals. A connection with this many unsent is dropped.
const CONTROL_QUEUE: usize = 1024;
/// How often the server pings an open connection, well inside a proxy's idle timeout.
const PING: Duration = Duration::from_secs(30);

type SceneKey = (TenantId, SceneName);
type ConnectionId = u64;

/// Every open scene of this process.
#[derive(Clone, Default)]
pub struct Scenes {
    open: Arc<Mutex<HashMap<SceneKey, Arc<Scene>>>>,
    next: Arc<AtomicU64>,
}

#[derive(Default)]
struct Scene {
    state: Mutex<SceneState>,
}

#[derive(Default)]
struct SceneState {
    connections: HashMap<ConnectionId, Outbox>,
    entities: HashMap<EntityId, Kept>,
    cameras: BTreeMap<CameraName, Camera>,
    /// The order the next new entity takes, so a joining page hears parents first.
    order: u64,
}

/// One entity as the scene keeps it.
struct Kept {
    owner: ConnectionId,
    order: u64,
    entity: Entity,
    pose: Option<Pose>,
    /// How many more poses may be kept now, as of `allowance_at`: it refills at
    /// `MAX_POSES_PER_SECOND` up to one second's worth, so poses that arrive together count.
    allowance: f64,
    allowance_at: Option<Instant>,
}

/// What waits to be sent to one connection: messages in order, and each entity's newest
/// pose, which replaces one not yet sent.
#[derive(Clone)]
struct Outbox {
    control: mpsc::Sender<String>,
    poses: Arc<Mutex<BTreeMap<EntityId, String>>>,
    wake: Arc<Notify>,
    /// Told when the connection has fallen too far behind, which closes it.
    dropped: Arc<Notify>,
}

impl Outbox {
    /// Queue a message in order; false when the connection has fallen too far behind.
    fn send(&self, text: String) -> bool {
        self.control.try_send(text).is_ok()
    }

    /// Queue an entity's newest pose, replacing one not yet sent.
    fn pose(&self, id: &EntityId, text: String) {
        lock(&self.poses).insert(id.clone(), text);
        self.wake.notify_one();
    }

    /// Forget an entity's unsent pose, as its removal goes out.
    fn forget(&self, id: &EntityId) {
        lock(&self.poses).remove(id);
    }
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Scenes {
    /// The router of `GET /scenes/{name}`.
    pub fn router(self) -> Router {
        Router::new()
            .route("/scenes/{name}", get(join))
            .with_state(self)
    }

    /// Join the scene under `key`, opening it when no connection holds it: the connection's
    /// id, the scene, and what waits to be sent to it.
    fn join(&self, key: &SceneKey) -> (ConnectionId, Arc<Scene>, mpsc::Receiver<String>, Outbox) {
        let id = self.next.fetch_add(1, Ordering::Relaxed);
        let (control, receiver) = mpsc::channel(CONTROL_QUEUE);
        let outbox = Outbox {
            control,
            poses: Arc::default(),
            wake: Arc::default(),
            dropped: Arc::default(),
        };
        let mut open = lock(&self.open);
        let scene = open.entry(key.clone()).or_default().clone();
        let mut state = lock(&scene.state);
        state.welcome(&outbox);
        state.connections.insert(id, outbox.clone());
        drop(state);
        (id, scene, receiver, outbox)
    }

    /// Leave the scene: the connection's entities leave with it, and a scene no connection
    /// holds is forgotten.
    fn leave(&self, key: &SceneKey, scene: &Arc<Scene>, id: ConnectionId) {
        let mut open = lock(&self.open);
        let mut state = lock(&scene.state);
        state.connections.remove(&id);
        let owned: Vec<EntityId> = state
            .entities
            .iter()
            .filter(|(_, kept)| kept.owner == id)
            .map(|(entity, _)| entity.clone())
            .collect();
        for entity in owned {
            if state.entities.contains_key(&entity) {
                state.remove(&entity, None);
            }
        }
        let empty = state.connections.is_empty();
        drop(state);
        if empty && open.get(key).is_some_and(|kept| Arc::ptr_eq(kept, scene)) {
            open.remove(key);
        }
    }

    /// The connection's life: what it sends is checked and passed on, and what the scene
    /// sends it goes out, until either side closes.
    async fn connect(self, socket: WebSocket, key: SceneKey) {
        let (id, scene, mut control, outbox) = self.join(&key);
        tracing::debug!(scene = %key.1, connection = id, "a scene's connection opened");
        let (mut sink, mut stream) = socket.split();
        let poses = outbox.poses.clone();
        let wake = outbox.wake.clone();
        let dropped = outbox.dropped.clone();
        let writer = tokio::spawn(async move {
            let mut ping = tokio::time::interval(PING);
            ping.tick().await;
            loop {
                tokio::select! {
                    biased;
                    text = control.recv() => match text {
                        Some(text) => {
                            if sink.send(Frame::Text(text.into())).await.is_err() {
                                break;
                            }
                        }
                        None => break,
                    },
                    () = wake.notified() => {
                        let newest = std::mem::take(&mut *lock(&poses));
                        for text in newest.into_values() {
                            if sink.send(Frame::Text(text.into())).await.is_err() {
                                return;
                            }
                        }
                    }
                    _ = ping.tick() => {
                        if sink.send(Frame::Ping(Vec::new().into())).await.is_err() {
                            break;
                        }
                    }
                    () = dropped.notified() => break,
                }
            }
            let _ = sink.close().await;
        });
        while let Some(Ok(frame)) = stream.next().await {
            match frame {
                Frame::Text(text) => {
                    let refusal = lock(&scene.state).receive(id, text.as_str());
                    if let Some(detail) = refusal {
                        let refusal = Message::Error(Refusal { detail }).text();
                        if !outbox.send(refusal) {
                            break;
                        }
                    }
                }
                Frame::Binary(_) => {
                    let refusal = Message::Error(Refusal {
                        detail: "a scene's messages are JSON text".to_owned(),
                    });
                    if !outbox.send(refusal.text()) {
                        break;
                    }
                }
                Frame::Close(_) => break,
                Frame::Ping(_) | Frame::Pong(_) => {}
            }
            if writer.is_finished() {
                break;
            }
        }
        self.leave(&key, &scene, id);
        writer.abort();
        tracing::debug!(scene = %key.1, connection = id, "a scene's connection closed");
    }
}

impl SceneState {
    /// What a joining connection hears first: the cameras, every entity with parents
    /// before children, then each one's newest pose.
    fn welcome(&self, outbox: &Outbox) {
        for camera in self.cameras.values() {
            outbox.send(Message::Camera(camera.clone()).text());
        }
        let mut entities: Vec<&Kept> = self.entities.values().collect();
        entities.sort_by_key(|kept| kept.order);
        for kept in &entities {
            outbox.send(Message::Entity(kept.entity.clone()).text());
        }
        for kept in entities {
            if let Some(pose) = &kept.pose {
                outbox.pose(&kept.entity.id, Message::Pose(pose.clone()).text());
            }
        }
    }

    /// Pass `text` to every connection but `from`. One that has fallen too far behind
    /// loses its place, and its writer ends with its queue.
    fn broadcast(&mut self, from: ConnectionId, text: &str) {
        self.connections.retain(|id, outbox| {
            if *id == from || outbox.send(text.to_owned()) {
                return true;
            }
            tracing::info!(connection = id, "a scene's connection fell too far behind");
            outbox.dropped.notify_one();
            false
        });
    }

    /// One message from connection `from`: none when it is taken, or why it is refused.
    fn receive(&mut self, from: ConnectionId, text: &str) -> Option<String> {
        let message = match Message::parse(text) {
            Ok(message) => message,
            Err(error) => return Some(error.to_string()),
        };
        match message {
            Message::Entity(entity) => self.describe(from, entity),
            Message::Pose(pose) => self.place(from, pose),
            Message::Remove(Remove { id }) => match self.entities.get(&id) {
                None => Some(format!("the scene holds no entity `{id}`")),
                Some(kept) if kept.owner != from => {
                    Some(format!("`{id}` belongs to another connection"))
                }
                Some(_) => {
                    self.remove(&id, Some(from));
                    None
                }
            },
            Message::Camera(camera) => {
                let text = Message::Camera(camera.clone()).text();
                self.cameras.insert(camera.name.clone(), camera);
                self.broadcast(from, &text);
                None
            }
            Message::Error(_) => Some("only the server sends an `error`".to_owned()),
        }
    }

    fn describe(&mut self, from: ConnectionId, entity: Entity) -> Option<String> {
        match self.entities.get(&entity.id) {
            Some(kept) if kept.owner != from => {
                return Some(format!("`{}` belongs to another connection", entity.id));
            }
            None if self.entities.len() >= MAX_ENTITIES => {
                return Some(format!("a scene holds at most {MAX_ENTITIES} entities"));
            }
            _ => {}
        }
        if let Some(parent) = &entity.parent {
            if !self.entities.contains_key(parent) {
                return Some(format!("the scene holds no parent `{parent}`"));
            }
            // No entity is its own ancestor.
            let mut ancestor = Some(parent.clone());
            while let Some(current) = ancestor {
                if current == entity.id {
                    return Some(format!("`{}` would be its own ancestor", entity.id));
                }
                ancestor = self
                    .entities
                    .get(&current)
                    .and_then(|kept| kept.entity.parent.clone());
            }
        }
        let text = Message::Entity(entity.clone()).text();
        match self.entities.get_mut(&entity.id) {
            Some(kept) => {
                // A pose stays meaningful only while the entity's parent does.
                if kept.entity.parent != entity.parent {
                    kept.pose = None;
                }
                kept.entity = entity;
            }
            None => {
                self.order += 1;
                self.entities.insert(
                    entity.id.clone(),
                    Kept {
                        owner: from,
                        order: self.order,
                        entity,
                        pose: None,
                        allowance: 0.0,
                        allowance_at: None,
                    },
                );
            }
        }
        self.broadcast(from, &text);
        None
    }

    fn place(&mut self, from: ConnectionId, pose: Pose) -> Option<String> {
        let Some(kept) = self.entities.get_mut(&pose.id) else {
            return Some(format!("the scene holds no entity `{}`", pose.id));
        };
        if kept.owner != from {
            return Some(format!("`{}` belongs to another connection", pose.id));
        }
        let matches = matches!(
            (pose.place(), &kept.entity.parent),
            (Ok(Place::Earth { .. }), None) | (Ok(Place::Parent { .. }), Some(_))
        );
        if !matches {
            return Some(format!(
                "`{}` is placed by {}",
                pose.id,
                if kept.entity.parent.is_some() {
                    "`x`, `y` and `z` along its parent's axes"
                } else {
                    "`lat`, `lon` and `alt`"
                }
            ));
        }
        let now = Instant::now();
        let rate = f64::from(MAX_POSES_PER_SECOND);
        let allowance = kept.allowance_at.map_or(rate, |at| {
            (kept.allowance + now.duration_since(at).as_secs_f64() * rate).min(rate)
        });
        kept.allowance_at = Some(now);
        if allowance < 1.0 {
            kept.allowance = allowance;
            return None;
        }
        kept.allowance = allowance - 1.0;
        kept.pose = Some(pose.clone());
        let id = pose.id.clone();
        let text = Message::Pose(pose).text();
        for (connection, outbox) in &self.connections {
            if *connection != from {
                outbox.pose(&id, text.clone());
            }
        }
        None
    }

    /// Remove `id` and every entity under it; the others but `from` hear that `id` left.
    fn remove(&mut self, id: &EntityId, from: Option<ConnectionId>) {
        let mut gone = vec![id.clone()];
        let mut index = 0;
        while index < gone.len() {
            let parent = gone[index].clone();
            gone.extend(
                self.entities
                    .iter()
                    .filter(|(_, kept)| kept.entity.parent.as_ref() == Some(&parent))
                    .map(|(child, _)| child.clone()),
            );
            index += 1;
        }
        for entity in &gone {
            self.entities.remove(entity);
            for outbox in self.connections.values() {
                outbox.forget(entity);
            }
        }
        let text = Message::Remove(Remove { id: id.clone() }).text();
        self.broadcast(from.unwrap_or(ConnectionId::MAX), &text);
    }
}

async fn join(
    State(scenes): State<Scenes>,
    Path(name): Path<String>,
    identity: Option<Extension<HubInternalIdentity>>,
    upgrade: WebSocketUpgrade,
) -> Response {
    let Some(Extension(identity)) = identity else {
        return (
            StatusCode::UNAUTHORIZED,
            "A scene is joined as the person who joins it.",
        )
            .into_response();
    };
    let Ok(name) = SceneName::parse(name) else {
        return (
            StatusCode::NOT_FOUND,
            "A scene's name is 1 to 64 lowercase letters, digits or `-`.",
        )
            .into_response();
    };
    let key = (identity.authority.tenant.clone(), name);
    upgrade
        .max_message_size(MAX_MESSAGE_BYTES)
        .max_frame_size(MAX_MESSAGE_BYTES)
        .on_upgrade(move |socket| scenes.connect(socket, key))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn outbox() -> (Outbox, mpsc::Receiver<String>) {
        let (control, receiver) = mpsc::channel(CONTROL_QUEUE);
        (
            Outbox {
                control,
                poses: Arc::default(),
                wake: Arc::default(),
                dropped: Arc::default(),
            },
            receiver,
        )
    }

    fn drained(receiver: &mut mpsc::Receiver<String>) -> Vec<String> {
        std::iter::from_fn(|| receiver.try_recv().ok()).collect()
    }

    #[test]
    fn an_entity_belongs_to_the_connection_that_described_it() {
        let mut state = SceneState::default();
        let (driver, _) = outbox();
        let (page, mut heard) = outbox();
        state.connections.insert(1, driver);
        state.connections.insert(2, page.clone());
        assert_eq!(state.receive(1, r#"{"type":"entity","id":"rq180"}"#), None);
        assert_eq!(
            state.receive(
                1,
                r#"{"type":"pose","id":"rq180","t":0,"lat":59,"lon":18,"alt":600}"#
            ),
            None
        );
        assert_eq!(drained(&mut heard), [r#"{"type":"entity","id":"rq180"}"#]);
        assert_eq!(lock(&page.poses).len(), 1, "the page holds the newest pose");
        assert!(
            state
                .receive(2, r#"{"type":"remove","id":"rq180"}"#)
                .unwrap()
                .contains("another connection")
        );
        assert!(
            state
                .receive(1, r#"{"type":"pose","id":"rq180","t":1,"x":1}"#)
                .unwrap()
                .contains("`lat`, `lon` and `alt`")
        );
        assert!(
            state
                .receive(1, r#"{"type":"entity","id":"pod","parent":"nowhere"}"#)
                .is_some()
        );
        assert!(
            state
                .receive(1, r#"{"type":"error","detail":"x"}"#)
                .is_some()
        );
    }

    #[test]
    fn a_removal_takes_the_children_and_their_unsent_poses() {
        let mut state = SceneState::default();
        let (page, mut heard) = outbox();
        state.connections.insert(2, page.clone());
        for text in [
            r#"{"type":"entity","id":"rq180"}"#,
            r#"{"type":"entity","id":"gimbal","parent":"rq180"}"#,
            r#"{"type":"pose","id":"gimbal","t":0,"y":-1}"#,
        ] {
            assert_eq!(state.receive(1, text), None, "{text}");
        }
        assert_eq!(
            state.receive(1, r#"{"type":"entity","id":"rq180","parent":"gimbal"}"#),
            Some("`rq180` would be its own ancestor".to_owned())
        );
        assert_eq!(state.receive(1, r#"{"type":"remove","id":"rq180"}"#), None);
        assert!(state.entities.is_empty());
        assert!(lock(&page.poses).is_empty());
        assert_eq!(
            drained(&mut heard).last().map(String::as_str),
            Some(r#"{"type":"remove","id":"rq180"}"#)
        );
    }

    #[test]
    fn poses_that_arrive_together_are_kept_up_to_a_seconds_allowance() {
        let mut state = SceneState::default();
        let (page, _) = outbox();
        state.connections.insert(2, page.clone());
        state.receive(1, r#"{"type":"entity","id":"a"}"#);
        let id = EntityId::parse("a").unwrap();
        let send = |state: &mut SceneState, t: u32| {
            let text = format!(r#"{{"type":"pose","id":"a","t":{t},"lat":0,"lon":0}}"#);
            assert_eq!(state.receive(1, &text), None);
        };
        for t in 0..3 {
            send(&mut state, t);
        }
        let newest = |state: &SceneState| state.entities[&id].pose.as_ref().unwrap().t;
        assert_eq!(
            newest(&state),
            2.0,
            "three poses delivered together are all kept"
        );
        for t in 3..100 {
            send(&mut state, t);
        }
        let limit = MAX_POSES_PER_SECOND - 1;
        assert_eq!(
            newest(&state),
            f64::from(limit),
            "a second's worth is kept and the rest dropped"
        );
        // Half a second later, half a second's worth more.
        let kept = state.entities.get_mut(&id).unwrap();
        kept.allowance_at = kept.allowance_at.map(|at| at - Duration::from_millis(500));
        send(&mut state, 100);
        assert_eq!(newest(&state), 100.0);
    }

    #[test]
    fn a_joining_page_hears_cameras_then_parents_before_children() {
        let mut state = SceneState::default();
        for text in [
            r#"{"type":"entity","id":"z-root"}"#,
            r#"{"type":"entity","id":"a-child","parent":"z-root"}"#,
            r#"{"type":"camera","name":"ahead","script":"fn title() { \"Ahead\" }"}"#,
        ] {
            assert_eq!(state.receive(1, text), None, "{text}");
        }
        let (page, mut heard) = outbox();
        state.welcome(&page);
        let heard = drained(&mut heard);
        assert!(heard[0].contains(r#""type":"camera""#));
        assert!(heard[1].contains("z-root") && heard[2].contains("a-child"));
    }
}
