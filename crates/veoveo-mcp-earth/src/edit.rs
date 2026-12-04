//! `edit_scene`: a Rhai script run against a copy of a scene as the person who calls it,
//! with Earth's Rhai and `entities()`, `get(id)`, `put(entity)`, `remove(id)` and
//! `lore(repository, branch, path)`. The script changes its copy; when it ends without an
//! error the scene takes every change together, or none of them, and every page is told.
use std::sync::{Arc, Mutex, PoisonError};

use earth_scene::{Entity, EntityId, Message, Place, Pose, SceneName, script};
use rhai::{Dynamic, Engine, Map};
use serde_json::Value;
use veoveo_hub_sdk::{HubInternalIdentity, hosting::ForwardedBearer};
use veoveo_types::TenantId;

use crate::{
    contract::{MAX_SCRIPT_BYTES, SceneEdit},
    lore::LoreFiles,
    scenes::{Change, Placed, Scenes, now_s},
};

/// The most operations an edit's script may take.
const MAX_OPERATIONS: u64 = 1_000_000;
/// The most bytes an edit reads from Lore, all files together.
const MAX_LORE_BYTES: usize = 16 * 1024 * 1024;
/// A pose's fields in an entity's map.
const POSE_FIELDS: [&str; 9] = [
    "lat", "lon", "alt", "heading", "pitch", "roll", "x", "y", "z",
];

/// Reads a text file from Lore for a script: `(repository, branch, path)` and the bytes
/// left, to the text or why not.
pub type ReadText = Arc<dyn Fn((&str, &str, &str), usize) -> Result<String, String> + Send + Sync>;

/// The scene as a script sees it, and what the script changed.
#[derive(Default)]
struct Draft {
    entities: Vec<Placed>,
    changes: Vec<Change>,
    put: Vec<String>,
    lore_left: usize,
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// An entity as a script reads it: its description's fields and its pose's.
fn map_of(placed: &Placed) -> Dynamic {
    let mut fields = match serde_json::to_value(&placed.entity) {
        Ok(Value::Object(fields)) => fields,
        _ => serde_json::Map::new(),
    };
    if let Some(pose) = &placed.pose
        && let Ok(Value::Object(pose)) = serde_json::to_value(pose)
    {
        for (key, value) in pose {
            if POSE_FIELDS.contains(&key.as_str()) {
                fields.insert(key, value);
            }
        }
    }
    script::dynamic(&Value::Object(fields))
}

/// An entity's map read as its description and, unless it is a shape, its pose at `t`.
fn entity_of(map: &Map, t: f64) -> Result<(Entity, Option<Pose>), String> {
    let Value::Object(fields) =
        script::json(&Dynamic::from_map(map.clone())).map_err(|e| e.to_string())?
    else {
        return Err("an entity is a map".to_owned());
    };
    let (pose_fields, mut entity_fields): (Vec<_>, Vec<_>) = fields
        .into_iter()
        .partition(|(key, _)| POSE_FIELDS.contains(&key.as_str()));
    entity_fields.insert(0, ("type".to_owned(), Value::from("entity")));
    let entity =
        match Message::parse(&Value::Object(entity_fields.into_iter().collect()).to_string())
            .map_err(|error| error.to_string())?
        {
            Message::Entity(entity) => entity,
            _ => return Err("an entity is a map".to_owned()),
        };
    if entity.shape.is_some() {
        if !pose_fields.is_empty() {
            return Err(format!(
                "`{}` is a shape: its positions place it, and it has no pose",
                entity.id
            ));
        }
        return Ok((entity, None));
    }
    if pose_fields.is_empty() {
        return Err(format!(
            "`{}` needs a place: `lat` and `lon` (and `alt`), or `x`, `y` and `z` under its parent",
            entity.id
        ));
    }
    let mut pose: serde_json::Map<String, Value> = pose_fields.into_iter().collect();
    pose.insert("type".to_owned(), Value::from("pose"));
    pose.insert("id".to_owned(), Value::from(entity.id.as_str()));
    pose.insert("t".to_owned(), Value::from(t));
    let pose = match Message::parse(&Value::Object(pose).to_string())
        .map_err(|error| error.to_string())?
    {
        Message::Pose(pose) => pose,
        _ => return Err("a pose is a map".to_owned()),
    };
    match (pose.place(), &entity.parent) {
        (Ok(Place::Earth { .. }), None) | (Ok(Place::Parent { .. }), Some(_)) => {}
        (_, None) => {
            return Err(format!(
                "`{}` is placed by `lat`, `lon` and `alt`",
                entity.id
            ));
        }
        (_, Some(_)) => {
            return Err(format!(
                "`{}` is placed by `x`, `y` and `z` along its parent's axes",
                entity.id
            ));
        }
    }
    Ok((entity, Some(pose)))
}

/// The engine of one edit, with its draft and its reader of Lore.
fn engine(draft: &Arc<Mutex<Draft>>, read: ReadText) -> Engine {
    let mut engine = Engine::new();
    engine.set_max_operations(MAX_OPERATIONS);
    engine.set_max_expr_depths(64, 32);
    engine.set_max_call_levels(32);
    engine.set_max_string_size(MAX_LORE_BYTES);
    engine.set_max_array_size(1_000_000);
    engine.set_max_map_size(100_000);
    engine.on_print(|_| {});
    engine.on_debug(|_, _, _| {});
    script::register(&mut engine);
    let d = draft.clone();
    engine.register_fn("entities", move || -> rhai::Array {
        lock(&d).entities.iter().map(map_of).collect()
    });
    let d = draft.clone();
    engine.register_fn("get", move |id: &str| -> Dynamic {
        lock(&d)
            .entities
            .iter()
            .find(|placed| placed.entity.id.as_str() == id)
            .map_or(Dynamic::UNIT, map_of)
    });
    let d = draft.clone();
    let t = now_s();
    engine.register_fn("put", move |entity: Map| -> script::Fallible<()> {
        let (entity, pose) = entity_of(&entity, t)?;
        let mut draft = lock(&d);
        if let Some(parent) = &entity.parent
            && !draft
                .entities
                .iter()
                .any(|placed| &placed.entity.id == parent)
        {
            return Err(format!("the scene holds no parent `{parent}`").into());
        }
        let id = entity.id.clone();
        match draft
            .entities
            .iter_mut()
            .find(|placed| placed.entity.id == id)
        {
            Some(placed) if !placed.mine => {
                return Err(
                    format!("`{id}` is not yours: another connection or person placed it").into(),
                );
            }
            Some(placed) => {
                placed.entity = entity.clone();
                placed.pose = pose.clone();
            }
            None => draft.entities.push(Placed {
                entity: entity.clone(),
                pose: pose.clone(),
                mine: true,
            }),
        }
        if !draft.put.iter().any(|put| put == id.as_str()) {
            draft.put.push(id.to_string());
        }
        draft.changes.push(Change::Put {
            entity: Box::new(entity),
            pose,
        });
        Ok(())
    });
    let d = draft.clone();
    engine.register_fn("remove", move |id: &str| -> script::Fallible<()> {
        let mut draft = lock(&d);
        let id = EntityId::parse(id).map_err(|error| error.to_string())?;
        match draft.entities.iter().find(|placed| placed.entity.id == id) {
            None => return Err(format!("the scene holds no entity `{id}`").into()),
            Some(placed) if !placed.mine => {
                return Err(
                    format!("`{id}` is not yours: another connection or person placed it").into(),
                );
            }
            Some(_) => {}
        }
        let mut gone = vec![id.clone()];
        let mut index = 0;
        while index < gone.len() {
            let parent = gone[index].clone();
            gone.extend(
                draft
                    .entities
                    .iter()
                    .filter(|placed| placed.entity.parent.as_ref() == Some(&parent))
                    .map(|placed| placed.entity.id.clone()),
            );
            index += 1;
        }
        draft
            .entities
            .retain(|placed| !gone.contains(&placed.entity.id));
        draft.changes.push(Change::Remove(id));
        Ok(())
    });
    let d = draft.clone();
    engine.register_fn(
        "lore",
        move |repository: &str, branch: &str, path: &str| -> script::Fallible<String> {
            let left = lock(&d).lore_left;
            let text = read((repository, branch, path), left)?;
            lock(&d).lore_left = left.saturating_sub(text.len());
            Ok(text)
        },
    );
    engine
}

/// Run `source` against `scene` as `person` of `tenant` and apply what it changed: the
/// edit, or why nothing changed.
pub fn run(
    scenes: &Scenes,
    (tenant, person): (&TenantId, &str),
    scene: &SceneName,
    source: &str,
    read: ReadText,
) -> Result<SceneEdit, String> {
    if source.len() > MAX_SCRIPT_BYTES {
        return Err("a script is at most 64 KiB".to_owned());
    }
    let draft = Arc::new(Mutex::new(Draft {
        entities: scenes.entities(tenant, scene, person),
        lore_left: MAX_LORE_BYTES,
        ..Draft::default()
    }));
    let engine = engine(&draft, read);
    let ast = engine
        .compile(source)
        .map_err(|error| format!("the script does not compile: {error}"))?;
    let value: Dynamic = engine
        .eval_ast(&ast)
        .map_err(|error| format!("the script failed, and nothing changed: {error}"))?;
    let Draft { changes, put, .. } = std::mem::take(&mut *lock(&draft));
    let removed = scenes
        .apply(tenant, scene, person, changes)
        .map_err(|refusal| format!("the scene refused the edit, and nothing changed: {refusal}"))?;
    Ok(SceneEdit {
        scene: scene.to_string(),
        put,
        removed: removed.iter().map(ToString::to_string).collect(),
        value: script::json(&value).unwrap_or(Value::Null),
    })
}

/// A reader of Lore for one tool call: the call's person, through the runtime the call
/// runs on, from the blocking thread the script runs on.
pub fn lore_reader(
    lore: Option<LoreFiles>,
    identity: HubInternalIdentity,
    bearer: Option<ForwardedBearer>,
) -> ReadText {
    let runtime = tokio::runtime::Handle::current();
    Arc::new(move |(repository, branch, path), left| {
        let (Some(lore), Some(bearer)) = (&lore, &bearer) else {
            return Err("this instance reads nothing from Lore".to_owned());
        };
        runtime.block_on(lore.read_text(&identity, bearer, (repository, branch, path), left))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tenant() -> TenantId {
        TenantId::parse("tenant-a").unwrap()
    }

    fn scene() -> SceneName {
        SceneName::parse("edits").unwrap()
    }

    fn no_lore() -> ReadText {
        Arc::new(|_, _| Err("no Lore in this test".to_owned()))
    }

    fn edit(scenes: &Scenes, person: &str, source: &str) -> Result<SceneEdit, String> {
        run(scenes, (&tenant(), person), &scene(), source, no_lore())
    }

    #[test]
    fn a_script_s_puts_and_removals_apply_together_and_read_back() {
        let scenes = Scenes::default();
        let done = edit(
            &scenes,
            "ana",
            r##"
            put(#{id: "zone", label: "Zone", tint: "#e8423a",
                  shape: ground(polygon([[18.0, 59.3], [18.1, 59.3], [18.1, 59.35]]))});
            put(#{id: "route", shape: line([#{lat: 59.32, lon: 18.05, alt: 600}, [18.09, 59.33, 650]])});
            put(#{id: "tower", lat: 59.33, lon: 18.06, alt: 40, label: "Tower"});
            put(#{id: "lamp", parent: "tower", x: 0, y: 2, z: 0});
            remove("route");
            let tower = get("tower");
            [entities().len(), tower.lat, get("route")]
            "##,
        )
        .unwrap();
        assert_eq!(done.put, ["zone", "route", "tower", "lamp"]);
        assert_eq!(done.removed, ["route"]);
        assert_eq!(done.value, serde_json::json!([3, 59.33, null]));
        let seen = scenes.entities(&tenant(), &scene(), "ana");
        let ids: Vec<&str> = seen.iter().map(|p| p.entity.id.as_str()).collect();
        assert_eq!(ids, ["zone", "tower", "lamp"]);
        assert!(seen.iter().all(|placed| placed.mine));
        assert!(seen[0].pose.is_none() && seen[1].pose.is_some());
        // A later edit reads the first's entities and changes them.
        let again = edit(
            &scenes,
            "ana",
            r#"let z = get("zone"); z.label = "Zone A"; put(z); remove("tower"); 1"#,
        )
        .unwrap();
        assert_eq!(again.removed, ["tower", "lamp"]);
        assert_eq!(
            scenes.entities(&tenant(), &scene(), "ana")[0]
                .entity
                .label
                .as_deref(),
            Some("Zone A")
        );
    }

    #[test]
    fn a_failing_script_or_a_refused_change_leaves_the_scene_as_it_was() {
        let scenes = Scenes::default();
        edit(
            &scenes,
            "ana",
            r#"put(#{id: "a", lat: 59.3, lon: 18.0, alt: 10})"#,
        )
        .unwrap();
        let before = scenes.entities(&tenant(), &scene(), "ana");
        for (source, cause) in [
            (
                r#"put(#{id: "b", lat: 59.3, lon: 18.0}); throw "stop""#,
                "stop",
            ),
            (
                r#"put(#{id: "b", lat: 59.3, lon: 18.0});
                put(#{id: "c", shape: line([[18.0, 59.3], [18.1, 59.3]])})"#,
                "altitude",
            ),
            (r#"put(#{id: "d"})"#, "needs a place"),
            (
                r#"put(#{id: "e", shape: line([[18.0, 59.3, 1], [18.1, 59.3, 1]]), lat: 1, lon: 1})"#,
                "no pose",
            ),
            (r#"put(#{id: "f", parent: "nowhere", x: 1})"#, "no parent"),
            (r#"remove("nothing")"#, "no entity"),
            (r#"put(#{id: "g", lat: 91, lon: 0})"#, "out of its bounds"),
        ] {
            let error = edit(&scenes, "ana", source).unwrap_err();
            assert!(error.contains(cause), "{source}: {error}");
            assert!(error.contains("nothing changed"), "{error}");
            assert_eq!(
                scenes.entities(&tenant(), &scene(), "ana"),
                before,
                "{source}"
            );
        }
    }

    #[test]
    fn an_error_names_the_script_s_line_and_column() {
        let scenes = Scenes::default();
        let error = edit(&scenes, "ana", "let a = 1;\nput(#{id: \"x\"});").unwrap_err();
        assert!(error.contains("line 2"), "{error}");
        let error = edit(&scenes, "ana", "let a = ;").unwrap_err();
        assert!(
            error.contains("does not compile") && error.contains("line 1"),
            "{error}"
        );
    }

    #[test]
    fn another_person_cannot_change_the_caller_s_entities() {
        let scenes = Scenes::default();
        edit(
            &scenes,
            "ana",
            r#"put(#{id: "a", lat: 59.3, lon: 18.0, alt: 10})"#,
        )
        .unwrap();
        for source in [
            r#"put(#{id: "a", lat: 59.4, lon: 18.0, alt: 10})"#,
            r#"remove("a")"#,
        ] {
            let error = edit(&scenes, "ben", source).unwrap_err();
            assert!(error.contains("not yours"), "{error}");
        }
        let seen = scenes.entities(&tenant(), &scene(), "ben");
        assert_eq!(seen.len(), 1);
        assert!(!seen[0].mine, "ben reads ana's entity but does not own it");
    }

    #[test]
    fn a_script_over_its_operations_is_stopped() {
        let scenes = Scenes::default();
        let error = edit(&scenes, "ana", "let n = 0; loop { n += 1; }").unwrap_err();
        assert!(error.to_lowercase().contains("operations"), "{error}");
    }

    #[test]
    fn lore_reads_count_against_their_bound() {
        let scenes = Scenes::default();
        let asked = Arc::new(Mutex::new(Vec::new()));
        let seen = asked.clone();
        let read: ReadText = Arc::new(move |(repository, branch, path), left| {
            lock(&seen).push((
                repository.to_owned(),
                branch.to_owned(),
                path.to_owned(),
                left,
            ));
            Ok("x".repeat(1_000))
        });
        let done = run(
            &scenes,
            (&tenant(), "ana"),
            &scene(),
            r#"let a = lore("repo", "main", "a.geojson"); let b = lore("repo", "main", "b.geojson"); a.len() + b.len()"#,
            read,
        )
        .unwrap();
        assert_eq!(done.value, serde_json::json!(2_000));
        let asked = lock(&asked);
        assert_eq!(asked[0].3, MAX_LORE_BYTES);
        assert_eq!(asked[1].3, MAX_LORE_BYTES - 1_000);
    }
}
