//! `edit_scene`: a Rhai script run against a copy of a scene as the person who calls it,
//! with Earth's Rhai and `entities()`, `get(id)`, `put(entity)`, `remove(id)` and
//! `fetch(url)`. Entities cross as Earth's `Entity` values, each with
//! its `Pose`, never as maps. The script changes its copy; when it ends without an
//! error the scene takes every change together, or none of them, and every page is told.
use std::{
    num::NonZeroU32,
    sync::{Arc, Mutex, PoisonError},
};

use earth_scene::{
    Entity, EntityId, Place, Pose, SceneName,
    script::{self, ScriptEntity, ScriptPose},
};
use rhai::{Dynamic, Engine, OptimizationLevel, module_resolvers::StaticModuleResolver};
use serde_json::Value;
use veoveo_hub_sdk::{
    HubInternalIdentity,
    hosting::ForwardedBearer,
    rhai::{
        Diagnostic, DiagnosticPhase, Effect, EntryPoint, ModuleImports, RhaiContext,
        RhaiConvention, ScriptValidation,
    },
};
use veoveo_types::TenantId;

use crate::{
    contract::{MAX_SCRIPT_BYTES, SceneEdit},
    fetch::Fetcher,
    scenes::{Change, Placed, Scenes, now_s},
};

/// The most operations an edit's script may take.
const MAX_OPERATIONS: u64 = 1_000_000;
/// The most bytes an edit fetches, all URLs together.
const MAX_FETCH_BYTES: usize = 16 * 1024 * 1024;
/// Fetches a URL for a script: the URL and the bytes left, to the body as text or why not.
pub type Fetch = Arc<dyn Fn(&str, usize) -> Result<String, String> + Send + Sync>;

/// The scene as a script sees it, and what the script changed.
#[derive(Default)]
struct Draft {
    entities: Vec<Placed>,
    changes: Vec<Change>,
    put: Vec<String>,
    fetch_left: usize,
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// An entity as a script reads it: its description and its newest pose.
fn typed(placed: &Placed) -> Dynamic {
    Dynamic::from(ScriptEntity {
        entity: placed.entity.clone(),
        pose: placed
            .pose
            .as_ref()
            .and_then(|pose| ScriptPose::of(pose).ok()),
    })
}

/// An `Entity` a script puts: its description, checked with its shape's drawing, and its
/// pose message at `t`. A shape has no pose; anything else has one of the kind its parent
/// asks for.
fn put_of(value: &Dynamic, t: f64) -> script::Fallible<(Entity, Option<Pose>)> {
    let ScriptEntity { entity, pose } = script::entity_of(value)?;
    let id = entity.id.clone();
    let pose = match (&entity.shape, pose, &entity.parent) {
        (Some(_), Some(_), _) => {
            return Err(
                format!("`{id}` is a shape: its positions place it, and it has no pose").into(),
            );
        }
        (Some(_), None, _) => None,
        (None, None, _) => {
            return Err(format!(
                "`{id}` needs a place: a `pose(position)`, or `pose(x, y, z)` under its parent"
            )
            .into());
        }
        (None, Some(pose), parent) => {
            match (pose.place, parent) {
                (Place::Earth { .. }, None) | (Place::Parent { .. }, Some(_)) => {}
                (_, None) => return Err(format!("`{id}` is placed by a `pose(position)`").into()),
                (_, Some(_)) => {
                    return Err(format!(
                        "`{id}` is placed by `pose(x, y, z)` along its parent's axes"
                    )
                    .into());
                }
            }
            Some(pose.message(&id, t).map_err(|error| error.to_string())?)
        }
    };
    Ok((entity, pose))
}

/// The engine of one edit, with its draft and its fetch.
fn engine(draft: &Arc<Mutex<Draft>>, fetch: Fetch) -> Engine {
    let mut engine = Engine::new();
    engine.set_module_resolver(StaticModuleResolver::new());
    engine.set_max_operations(MAX_OPERATIONS);
    engine.set_max_expr_depths(64, 32);
    engine.set_max_call_levels(32);
    engine.set_max_string_size(MAX_FETCH_BYTES);
    engine.set_max_array_size(1_000_000);
    engine.set_max_map_size(100_000);
    engine.on_print(|_| {});
    engine.on_debug(|_, _, _| {});
    script::register(&mut engine);
    let d = draft.clone();
    engine.register_fn("entities", move || -> rhai::Array {
        lock(&d).entities.iter().map(typed).collect()
    });
    let d = draft.clone();
    engine.register_fn("get", move |id: &str| -> Dynamic {
        lock(&d)
            .entities
            .iter()
            .find(|placed| placed.entity.id.as_str() == id)
            .map_or(Dynamic::UNIT, typed)
    });
    let d = draft.clone();
    let t = now_s();
    engine.register_fn("put", move |entity: Dynamic| -> script::Fallible<()> {
        let (entity, pose) = put_of(&entity, t)?;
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
    engine.register_fn("fetch", move |url: &str| -> script::Fallible<String> {
        let left = lock(&d).fetch_left;
        let text = fetch(url, left)?;
        lock(&d).fetch_left = left.saturating_sub(text.len());
        Ok(text)
    });
    engine
}

fn inspection_engine() -> Engine {
    let draft = Arc::default();
    let mut engine = engine(
        &draft,
        Arc::new(|_, _| Err("data fetch is unavailable during validation".to_owned())),
    );
    engine.set_optimization_level(OptimizationLevel::None);
    engine
}

pub(crate) fn context() -> serde_json::Result<RhaiContext> {
    let effect = |operation: &str, description: &str| Effect {
        phase: "sceneEdit".to_owned(),
        operation: operation.to_owned(),
        description: description.to_owned(),
    };
    Ok(RhaiContext {
        convention: RhaiConvention::Rhai,
        context: "earth.scene-edit".to_owned(),
        entry_points: vec![EntryPoint {
            name: "script".to_owned(),
            parameters: Vec::new(),
            result: "Dynamic".to_owned(),
            optional: false,
        }],
        module_imports: ModuleImports::Disabled,
        max_source_bytes: NonZeroU32::new(
            MAX_SCRIPT_BYTES
                .try_into()
                .expect("script limit fits contract"),
        )
        .expect("nonzero script limit"),
        effects: vec![
            effect(
                "fetch",
                "Read data over bounded HTTP(S) with caller authority on the configured Hub origin.",
            ),
            effect("put", "Stage an authorized scene entity or shape."),
            effect("remove", "Stage removal of an entity the caller owns."),
        ],
        bindings: serde_json::from_str(&inspection_engine().gen_fn_metadata_to_json(false)?)?,
    })
}

pub(crate) fn validate(source: &str) -> ScriptValidation {
    let diagnostic = if source.len() > MAX_SCRIPT_BYTES {
        Some((
            "scene edit script exceeds 64 KiB".to_owned(),
            rhai::Position::NONE,
        ))
    } else {
        inspection_engine()
            .compile(source)
            .err()
            .map(|error| (error.to_string(), error.position()))
    };
    ScriptValidation {
        valid: diagnostic.is_none(),
        diagnostics: diagnostic
            .into_iter()
            .map(|(message, position)| Diagnostic {
                phase: DiagnosticPhase::Compile,
                message,
                line: position.line(),
                column: position.position(),
            })
            .collect(),
    }
}

/// Run `source` against `scene` as `person` of `tenant` and apply what it changed: the
/// edit, or why nothing changed.
pub fn run(
    scenes: &Scenes,
    (tenant, person): (&TenantId, &str),
    scene: &SceneName,
    source: &str,
    fetch: Fetch,
) -> Result<SceneEdit, String> {
    if source.len() > MAX_SCRIPT_BYTES {
        return Err("a script is at most 64 KiB".to_owned());
    }
    let draft = Arc::new(Mutex::new(Draft {
        entities: scenes.entities(tenant, scene, person),
        fetch_left: MAX_FETCH_BYTES,
        ..Draft::default()
    }));
    let engine = engine(&draft, fetch);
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

/// A fetch for one tool call: as the call's person, through the runtime the call runs on,
/// from the blocking thread the script runs on.
pub fn fetcher_for(
    fetcher: Fetcher,
    identity: HubInternalIdentity,
    bearer: Option<ForwardedBearer>,
) -> Fetch {
    let runtime = tokio::runtime::Handle::current();
    Arc::new(move |url, left| runtime.block_on(fetcher.text(&identity, bearer.as_ref(), url, left)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn context_lists_the_real_bindings_and_validation_does_not_apply_effects() {
        let descriptor = context().unwrap();
        let metadata = descriptor.bindings.to_string();
        assert!(
            metadata.contains("fetch") && metadata.contains("put") && metadata.contains("Entity")
        );
        assert!(
            validate("fetch(\"https://unused.invalid/source\"); throw \"not executed\";").valid
        );
        let invalid = validate("let valid = 1;\nif (");
        assert!(!invalid.valid);
        assert!(invalid.diagnostics[0].line.is_some());
    }

    #[test]
    fn scene_edits_cannot_import_an_inert_local_module() {
        let directory = tempfile::tempdir().unwrap();
        let fixture = directory.path().join("inert.rhai");
        std::fs::write(&fixture, "export const harmless = 1;").unwrap();
        let module = fixture.with_extension("");
        let source = format!(
            "import {:?} as inert; inert::harmless",
            module.to_str().unwrap()
        );
        let result = engine(&Arc::default(), no_fetch()).eval::<Dynamic>(&source);
        assert!(result.unwrap_err().to_string().contains("Module not found"));
    }

    fn tenant() -> TenantId {
        TenantId::parse("tenant-a").unwrap()
    }

    fn scene() -> SceneName {
        SceneName::parse("edits").unwrap()
    }

    fn no_fetch() -> Fetch {
        Arc::new(|_, _| Err("no fetch in this test".to_owned()))
    }

    fn edit(scenes: &Scenes, person: &str, source: &str) -> Result<SceneEdit, String> {
        run(scenes, (&tenant(), person), &scene(), source, no_fetch())
    }

    #[test]
    fn a_script_s_puts_and_removals_apply_together_and_read_back() {
        let scenes = Scenes::default();
        let done = edit(
            &scenes,
            "ana",
            r##"
            let zone = entity("zone");
            zone.label = "Zone";
            zone.tint = "#e8423a";
            zone.shape = polygon([position(59.3, 18.0), position(59.3, 18.1), position(59.35, 18.1)]).ground();
            put(zone);
            let route = entity("route");
            route.shape = line([position(59.32, 18.05, 600), position(59.33, 18.09, 650)]);
            put(route);
            let tower = entity("tower");
            tower.label = "Tower";
            tower.pose = pose(position(59.33, 18.06, 40));
            put(tower);
            let lamp = entity("lamp");
            lamp.parent = "tower";
            lamp.pose = pose(0, 2, 0);
            put(lamp);
            remove("route");
            [entities().len(), type_of(get("tower")), get("tower").pose.position.lat, get("route")]
            "##,
        )
        .unwrap();
        assert_eq!(done.put, ["zone", "route", "tower", "lamp"]);
        assert_eq!(done.removed, ["route"]);
        assert_eq!(done.value, serde_json::json!([3, "Entity", 59.33, null]));
        let seen = scenes.entities(&tenant(), &scene(), "ana");
        let ids: Vec<&str> = seen.iter().map(|p| p.entity.id.as_str()).collect();
        assert_eq!(ids, ["zone", "tower", "lamp"]);
        assert!(seen.iter().all(|placed| placed.mine));
        assert!(seen[0].pose.is_none() && seen[1].pose.is_some());
        // A later edit reads the first's entities as Entities and changes them.
        let again = edit(
            &scenes,
            "ana",
            r#"let z = get("zone"); z.label = "Zone A"; put(z); remove("tower"); z.shape.kind"#,
        )
        .unwrap();
        assert_eq!(again.removed, ["tower", "lamp"]);
        assert_eq!(again.value, serde_json::json!("Polygon"));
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
            r#"let a = entity("a"); a.pose = pose(position(59.3, 18.0, 10)); put(a)"#,
        )
        .unwrap();
        let before = scenes.entities(&tenant(), &scene(), "ana");
        for (source, cause) in [
            (
                r#"let b = entity("b"); b.pose = pose(position(59.3, 18.0)); put(b); throw "stop""#,
                "stop",
            ),
            (
                r#"let b = entity("b"); b.pose = pose(position(59.3, 18.0)); put(b);
                   let c = entity("c"); c.shape = line([position(59.3, 18.0), position(59.3, 18.1)]); put(c)"#,
                "altitude",
            ),
            (r#"put(entity("d"))"#, "needs a place"),
            (
                r#"let e = entity("e"); e.shape = point(position(59.3, 18.0, 1)); e.pose = pose(position(1, 1)); put(e)"#,
                "no pose",
            ),
            (
                r#"let f = entity("f"); f.parent = "nowhere"; f.pose = pose(1, 0, 0); put(f)"#,
                "no parent",
            ),
            (r#"remove("nothing")"#, "no entity"),
            (
                r#"let g = entity("g"); g.pose = pose(position(91, 0)); put(g)"#,
                "latitude",
            ),
            (r#"put(#{id: "h"})"#, "an Entity"),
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
        let error = edit(&scenes, "ana", "let a = 1;\nput(entity(\"x\"));").unwrap_err();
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
            r#"let a = entity("a"); a.pose = pose(position(59.3, 18.0, 10)); put(a)"#,
        )
        .unwrap();
        for source in [
            r#"let a = entity("a"); a.pose = pose(position(59.4, 18.0, 10)); put(a)"#,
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
    fn a_dataset_s_features_are_put_by_their_names_and_a_bad_one_is_left_out() {
        let scenes = Scenes::default();
        let places = include_str!("../../earth-scene/tests/data/places-nordic.geojson");
        let read: Fetch = Arc::new(move |_, _| Ok(places.to_owned()));
        let done = run(
            &scenes,
            (&tenant(), "ana"),
            &scene(),
            r#"
            let put_ids = [];
            let left_out = [];
            for f in geojson(fetch("https://example.org/places.geojson")) {
                let place = entity(slug(f.properties.name));
                place.label = f.properties.name;
                place.shape = f.geometry.ground();
                if place.shape.problem == () { put(place); put_ids.push(place.id); }
                else { left_out.push([f.index, place.shape.problem]); }
            }
            let in_the_air = entity("no-height");
            in_the_air.shape = geojson(fetch("https://example.org/places.geojson"))[0].geometry;
            left_out.push(in_the_air.shape.problem != ());
            [put_ids, left_out]
            "#,
            read,
        )
        .unwrap();
        assert_eq!(done.put.len(), 5, "{done:?}");
        assert!(done.put.contains(&"Reykjav-k".to_owned()), "{done:?}");
        assert_eq!(done.value[1], serde_json::json!([true]));
        let seen = scenes.entities(&tenant(), &scene(), "ana");
        assert_eq!(seen[0].entity.label.as_deref(), Some("Reykjavík"));
    }

    /// A fetch that answers Natural Earth's two public files with the test's extracts of them.
    fn natural_earth() -> Fetch {
        Arc::new(|url, _| {
            Ok(match url {
                "https://raw.githubusercontent.com/nvkelso/natural-earth-vector/v5.1.2/geojson/ne_110m_populated_places_simple.geojson" => {
                    include_str!("../../earth-scene/tests/data/places-nordic.geojson")
                }
                "https://raw.githubusercontent.com/nvkelso/natural-earth-vector/v5.1.2/geojson/ne_110m_admin_0_countries.geojson" => {
                    include_str!("../../earth-scene/tests/data/countries-fiji-russia-sweden.geojson")
                }
                other => return Err(format!("no fixture for `{other}`")),
            }
            .to_owned())
        })
    }

    #[test]
    fn every_example_in_the_readme_runs_and_quotes_its_file() {
        let readme = include_str!("../../../README.md");
        let blocks: Vec<&str> = readme
            .split("```rhai\n")
            .skip(1)
            .map(|block| block.split("```").next().unwrap_or_default())
            .collect();
        assert_eq!(blocks.len(), 4, "the README's scripts");
        // The flight and the camera are their files as they are.
        assert!(blocks.contains(&include_str!("../../earth-drive/flights/circle.rhai")));
        assert!(blocks.contains(&include_str!("../../earth-viewer/cameras/follow.rhai")));
        let scenes = Scenes::default();
        let edits: Vec<&&str> = blocks
            .iter()
            .filter(|block| block.contains("put("))
            .collect();
        assert_eq!(edits.len(), 2);
        for edit in edits {
            let done = run(&scenes, (&tenant(), "ana"), &scene(), edit, natural_earth())
                .unwrap_or_else(|error| panic!("{edit}\n{error}"));
            assert!(!done.put.is_empty(), "{edit}");
        }
        assert!(
            !readme.to_lowercase().contains("google's"),
            "the README names no tiles vendor"
        );
    }

    #[test]
    fn every_example_in_the_draw_earth_skill_runs_as_written() {
        let skill = include_str!("../skills/draw-earth/SKILL.md");
        let examples: Vec<&str> = skill
            .split("```rhai\n")
            .skip(1)
            .map(|block| block.split("```").next().unwrap_or_default())
            .collect();
        assert_eq!(examples.len(), 4, "the skill's examples");
        // A skill holds nothing of another server or of one installation.
        let id_like = skill
            .split(|c: char| !c.is_ascii_hexdigit())
            .any(|word| word.len() == 32);
        assert!(!id_like, "the skill names a repository's id");
        let words: Vec<String> = skill
            .split(|c: char| !c.is_ascii_alphanumeric())
            .map(str::to_ascii_lowercase)
            .collect();
        for word in ["lore", "hub"] {
            assert!(!words.iter().any(|w| w == word), "the skill names {word}");
        }
        let read = natural_earth();
        let scenes = Scenes::default();
        for example in examples {
            let done = run(&scenes, (&tenant(), "ana"), &scene(), example, read.clone())
                .unwrap_or_else(|error| panic!("{example}\n{error}"));
            assert!(!done.put.is_empty(), "{example}");
        }
        let ids: Vec<String> = scenes
            .entities(&tenant(), &scene(), "ana")
            .iter()
            .map(|placed| placed.entity.id.to_string())
            .collect();
        for id in ["old-town", "arlanda-ctr", "city-hall", "Stockholm", "SWE"] {
            assert!(ids.contains(&id.to_owned()), "{id} in {ids:?}");
        }
        assert!(
            !ids.contains(&"route-a".to_owned()),
            "the last example removed it"
        );
    }

    #[test]
    fn a_script_over_its_operations_is_stopped() {
        let scenes = Scenes::default();
        let error = edit(&scenes, "ana", "let n = 0; loop { n += 1; }").unwrap_err();
        assert!(error.to_lowercase().contains("operations"), "{error}");
    }

    #[test]
    fn fetches_count_against_their_bound() {
        let scenes = Scenes::default();
        let asked = Arc::new(Mutex::new(Vec::new()));
        let seen = asked.clone();
        let read: Fetch = Arc::new(move |url, left| {
            lock(&seen).push((url.to_owned(), left));
            Ok("x".repeat(1_000))
        });
        let done = run(
            &scenes,
            (&tenant(), "ana"),
            &scene(),
            r#"let a = fetch("https://example.org/a.geojson"); let b = fetch("https://example.org/b.geojson"); a.len() + b.len()"#,
            read,
        )
        .unwrap();
        assert_eq!(done.value, serde_json::json!(2_000));
        let asked = lock(&asked);
        assert_eq!(
            asked[0],
            ("https://example.org/a.geojson".to_owned(), MAX_FETCH_BYTES)
        );
        assert_eq!(asked[1].1, MAX_FETCH_BYTES - 1_000);
        // A fetch's failure is the script's, with what answered.
        let refused: Fetch =
            Arc::new(|url, _| Err(format!("`{url}` answered 403 Forbidden: denied")));
        let error = run(
            &scenes,
            (&tenant(), "ana"),
            &scene(),
            r#"fetch("https://example.org/c")"#,
            refused,
        )
        .unwrap_err();
        assert!(
            error.contains("403") && error.contains("nothing changed"),
            "{error}"
        );
    }
}
