//! The MCP surface through the SDK's in-process Hub: discovery, permission refusals,
//! `open_view`'s link, the App and the skills' manifest. The test user is `user-1` of
//! `tenant-a`. The globe and the forwarder on the app origin are the deployed probes'.
use std::time::Duration;

use serde_json::{Value, json};
use veoveo_hub_sdk::{
    hosting::{
        Hosted,
        testing::{self, TestHub},
    },
    registration::AppOrigin,
    rhai::{EntryPoint, ImportMode, RhaiContext, RhaiConvention},
};
use veoveo_mcp_earth::{
    contract::EarthPermission::{self, GlobeControl, GlobeView, SceneEdit},
    mcp::EarthMcp,
};

const ORIGIN: &str = "https://earth.apps.veoveo.example";

/// A Hub that grants `granted` in front of the server, whose app origin is `origin`.
fn hub(granted: &[EarthPermission], origin: Option<&str>) -> TestHub {
    let app = veoveo_mcp_earth::mcp::app_document().expect("the App's document");
    let origin = origin.map(|origin| AppOrigin::parse(origin).expect("an app origin"));
    TestHub::new(
        testing::for_domain::<EarthMcp>()
            .handler(move || Hosted::new(EarthMcp::new(app.clone(), origin.clone())))
            .build(),
    )
    .granting(granted.iter().map(|permission| permission.name()))
}

fn tool_names(response: &Value) -> Vec<String> {
    response["result"]["tools"]
        .as_array()
        .unwrap_or_else(|| panic!("{response}"))
        .iter()
        .filter_map(|tool| tool["name"].as_str().map(str::to_owned))
        .collect()
}

#[tokio::test]
async fn the_tool_is_listed_with_its_permission() {
    tokio::time::timeout(Duration::from_secs(60), async {
        let viewer = hub(&[GlobeView], Some(ORIGIN));
        assert_eq!(
            tool_names(&viewer.rpc("tools/list", json!({})).await),
            [
                "find_place",
                "open_simulation",
                "open_view",
                "validate_scene_script"
            ]
        );

        let change = json!({
            "name": "edit_scene", "arguments": {"scene": "view", "script": "entities()"}
        });
        let refused = viewer.rpc("tools/call", change.clone()).await;
        assert!(refused["error"].is_object(), "{refused}");
        let controller = hub(&[GlobeView, GlobeControl], Some(ORIGIN));
        let tools = tool_names(&controller.rpc("tools/list", json!({})).await);
        assert!(tools.iter().any(|name| name == "reroute_simulation"));
        assert!(!tools.iter().any(|name| name == "edit_scene"));
        let refused = controller.rpc("tools/call", change).await;
        assert!(refused["error"].is_object(), "{refused}");

        let editor = hub(&[SceneEdit], Some(ORIGIN));
        assert_eq!(
            tool_names(&editor.rpc("tools/list", json!({})).await),
            ["edit_scene"]
        );

        let nothing = hub(&[], Some(ORIGIN));
        let refused = nothing
            .rpc(
                "tools/call",
                json!({"name": "open_view", "arguments": {"lat": 1, "lon": 2}}),
            )
            .await;
        assert!(refused["error"].is_object(), "{refused}");
    })
    .await
    .expect("the test finished in time");
}

#[tokio::test]
async fn scene_script_context_and_validation_are_caller_scoped() {
    let uri = "earth://rhai/scene-edit";
    let viewer = hub(&[GlobeView], Some(ORIGIN));
    let editor = hub(&[GlobeView, SceneEdit], Some(ORIGIN));
    let tools = editor.rpc("tools/list", json!({})).await;
    let tools = tools["result"]["tools"].as_array().unwrap();
    let edit = tools
        .iter()
        .find(|tool| tool["name"] == "edit_scene")
        .unwrap();
    assert_eq!(edit["_meta"]["ai.veoveo/rhai"]["resourceUri"], uri);
    assert_eq!(
        edit["_meta"]["ai.veoveo/rhai"]["validationTool"],
        "validate_scene_script"
    );
    let open = tools
        .iter()
        .find(|tool| tool["name"] == "open_view")
        .unwrap();
    assert!(open["_meta"]["ui"].is_object());
    let listed = viewer.rpc("resources/list", json!({})).await;
    assert!(
        listed["result"]["resources"]
            .as_array()
            .unwrap()
            .iter()
            .any(|resource| resource["uri"] == uri),
        "{listed}"
    );
    let read = viewer.rpc("resources/read", json!({"uri": uri})).await;
    let context: RhaiContext =
        serde_json::from_str(read["result"]["contents"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(context.convention, RhaiConvention::Rhai);
    assert_eq!(context.revision, 1);
    assert_eq!(context.profile.name, "earth.scene-edit");
    assert_eq!(context.profile.imports, ImportMode::Disabled);
    assert!(context.module_limits.is_none());
    let phase = &context.profile.phases["scene_edit"];
    assert_eq!(phase.limits.source_bytes.get(), 64 * 1024);
    assert_eq!(phase.limits.operations.get(), 1_000_000);
    assert_eq!(phase.entries, [EntryPoint::ScriptBody]);
    assert_eq!(
        context
            .profile
            .effects
            .iter()
            .map(|effect| effect.callable.function.name.as_str())
            .collect::<Vec<_>>(),
        ["fetch", "put", "remove"]
    );
    assert!(
        context.phases["scene_edit"]
            .bindings
            .to_string()
            .contains("fetch")
    );
    let discovered = veoveo_hub_sdk::testing::rhai(
        &editor,
        "edit_scene",
        "fetch(\"https://absent.invalid\"); throw \"never run\";",
        "let valid = 1;\nif (",
    )
    .await;
    assert_eq!(discovered, context);
    let editor_only = hub(&[SceneEdit], Some(ORIGIN));
    let listed = editor_only.rpc("tools/list", json!({})).await;
    let edit = listed["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .find(|tool| tool["name"] == "edit_scene")
        .unwrap();
    assert!(edit["_meta"]["ai.veoveo/rhai"].is_null());

    let request = json!({"name": "validate_scene_script", "arguments": {
        "script": "fetch(\"https://absent.invalid\"); throw \"never run\";"
    }});
    let validation = viewer.rpc("tools/call", request.clone()).await;
    assert_eq!(
        validation["result"]["structuredContent"]["valid"], true,
        "{validation}"
    );
    let denied = hub(&[], Some(ORIGIN));
    assert!(
        !tool_names(&denied.rpc("tools/list", json!({})).await)
            .iter()
            .any(|name| name == "edit_scene")
    );
    let listed = denied.rpc("resources/list", json!({})).await;
    assert!(
        listed["result"]["resources"]
            .as_array()
            .unwrap()
            .iter()
            .all(|resource| resource["uri"] != uri),
        "{listed}"
    );
    let refused = denied.rpc("resources/read", json!({"uri": uri})).await;
    assert!(refused["error"].is_object(), "{refused}");
    let refused = denied.rpc("tools/call", request).await;
    assert!(refused["error"].is_object(), "{refused}");
}

#[tokio::test]
async fn open_view_links_the_app_origin_at_the_view() {
    tokio::time::timeout(Duration::from_secs(60), async {
        let viewer = hub(&[GlobeView], Some(ORIGIN));
        let opened = viewer
            .rpc(
                "tools/call",
                json!({"name": "open_view", "arguments": {
                    "lat": 48.8584, "lon": 2.2945, "range": 600, "heading": 300, "pitch": -25,
                    "scene": "paris-1",
                }}),
            )
            .await;
        let link = &opened["result"]["structuredContent"];
        assert_eq!(
            link["url"],
            "https://earth.apps.veoveo.example/?lat=48.8584&lon=2.2945&range=600&heading=300&pitch=-25&scene=paris-1",
            "{opened}"
        );
        assert_eq!(link["app"], "ui://earth/globe");
        assert_eq!(link["view"]["range"], 600.0);
        assert!(link["view"].get("alt").is_none(), "{link}");
        assert_eq!(link["scene"], "paris-1");
        let precision = viewer.rpc(
            "tools/call",
            json!({"name": "open_view", "arguments": {
                "lat": 47.6205233, "lon": -122.3493219, "alt": 31.7,
                "range": 13456789.123, "heading": 37.654321, "pitch": -63.456789,
            }}),
        ).await;
        let result = &precision["result"];
        let link = &result["structuredContent"];
        let text = result["content"].as_array().unwrap().iter()
            .find(|part| part["type"] == "text").unwrap()["text"].as_str().unwrap();
        let from_text: Value = serde_json::from_str(text).unwrap();
        assert_eq!(&from_text, link);
        let query = link["url"].as_str().unwrap().split_once('?').unwrap().1;
        for pair in query.split('&') {
            let (name, value) = pair.split_once('=').unwrap();
            assert_eq!(value.parse::<f64>().unwrap(), link["view"][name].as_f64().unwrap(), "{name}: {link}");
        }
        assert_eq!(query.split('&').count(), 6);
        let plain = viewer
            .rpc(
                "tools/call",
                json!({"name": "open_view", "arguments": {"lat": 1, "lon": 2}}),
            )
            .await;
        let plain = &plain["result"]["structuredContent"];
        assert!(plain.get("scene").is_none(), "{plain}");
        assert!(!plain["url"].as_str().unwrap().contains("scene="), "{plain}");

        for arguments in [
            json!({"lat": 91, "lon": 0}),
            json!({"lat": 0, "lon": 0, "range": 0.5}),
            json!({"lat": 0, "lon": 0, "height": 600}),
            json!({"lat": 0, "lon": 0, "pitch": 10}),
            json!({"lat": 0, "lon": 0, "alt": 200000}),
            json!({"lat": 19.999997, "lon": 0, "alt": -20238.2, "range": 20020238.3, "heading": 0, "pitch": -90}),
            json!({"lat": 0, "lon": 0, "roll": 10}),
            json!({"lat": 0, "lon": 0, "markers": [{"lat": 0, "lon": 0, "label": "x"}]}),
            json!({"lat": 0, "lon": 0, "scene": "Paris"}),
        ] {
            let refused = viewer
                .rpc("tools/call", json!({"name": "open_view", "arguments": arguments}))
                .await;
            assert_eq!(refused["result"]["isError"], true, "{arguments}: {refused}");
        }

        let unregistered = hub(&[GlobeView], None);
        let refused = unregistered
            .rpc(
                "tools/call",
                json!({"name": "open_view", "arguments": {"lat": 1, "lon": 2}}),
            )
            .await;
        assert_eq!(refused["result"]["isError"], true, "{refused}");
    })
    .await
    .expect("the test finished in time");
}

#[tokio::test]
async fn simulation_view_is_readable_while_rerouting_needs_its_own_permission() {
    let viewer = hub(&[GlobeView], Some(ORIGIN));
    let run = veoveo_types::TaskId::new();
    let opened = viewer
        .rpc(
            "tools/call",
            json!({"name":"open_simulation", "arguments":{"run":run}}),
        )
        .await;
    let link = &opened["result"]["structuredContent"];
    assert_eq!(link["url"], format!("{ORIGIN}/?run={run}"), "{opened}");
    assert_eq!(link["source"]["run"], run.to_string());
    assert_eq!(link["app"], "ui://earth/globe");
    let denied = viewer
        .rpc(
            "tools/call",
            json!({"name":"reroute_simulation", "arguments":{
                "run": run, "entity":"rover-east", "destinationXzM":[4.0,-1.5],
                "commandId":"f3f7d27e-e439-4bfc-b71f-a8f701065c15"
            }}),
        )
        .await;
    assert!(denied["error"].is_object(), "{denied}");
    assert!(
        denied.to_string().contains("earth.globe.control"),
        "{denied}"
    );
    assert!(!denied.to_string().contains("effectiveTick"));
    let authorization = &*veoveo_mcp_earth::mcp::AUTHORIZATION;
    assert!(
        authorization
            .uses
            .contains(&veoveo_mcp_sim::api::SimPermission::RunsControl.name())
    );
}

#[tokio::test]
async fn recording_links_keep_an_exact_optional_tick_and_live_links_reject_it() {
    let viewer = hub(&[GlobeView], Some(ORIGIN));
    let recording = veoveo_mcp_artifact::contract::ArtifactId::new();
    for tick in [None, Some(0), Some(299)] {
        let mut arguments = json!({"recording": recording});
        let mut url = format!("{ORIGIN}/?recording={recording}");
        if let Some(tick) = tick {
            arguments["tick"] = json!(tick);
            url.push_str(&format!("&tick={tick}"));
        }
        let result = viewer
            .rpc(
                "tools/call",
                json!({"name":"open_simulation", "arguments":arguments}),
            )
            .await;
        assert_eq!(
            result["result"]["structuredContent"]["url"], url,
            "{result}"
        );
        assert_eq!(result["result"]["structuredContent"]["source"], arguments);
    }
    let result = viewer
        .rpc(
            "tools/call",
            json!({"name":"open_simulation", "arguments":{"run":veoveo_types::TaskId::new(),"tick":0}}),
        )
        .await;
    assert!(
        result["error"].is_object() || result["result"]["isError"] == true,
        "{result}"
    );
}

#[tokio::test]
async fn the_app_declares_direct_entry_and_keeps_its_inline_tool_result() {
    tokio::time::timeout(Duration::from_secs(60), async {
        let viewer = hub(&[GlobeView], Some(ORIGIN));
        let resources = viewer.rpc("resources/list", json!({})).await;
        let app = resources["result"]["resources"]
            .as_array()
            .unwrap_or_else(|| panic!("{resources}"))
            .iter()
            .find(|resource| resource["uri"] == "ui://earth/globe")
            .expect("the App is listed");
        assert_eq!(app["mimeType"], "text/html;profile=mcp-app");
        assert_eq!(
            app["_meta"]["ai.veoveo/app-entry"],
            json!({"target": "app-origin"})
        );
        let document = viewer
            .rpc("resources/read", json!({"uri": "ui://earth/globe"}))
            .await;
        let html = document["result"]["contents"][0]["text"]
            .as_str()
            .unwrap_or_else(|| panic!("{document}"));
        for needle in [
            "ui/initialize",
            "ui/open-link",
            "ui/notifications/tool-input",
            "ui/notifications/tool-result",
        ] {
            assert!(html.contains(needle), "{needle}");
        }
        assert!(!html.contains("Opening the recording"));
        let tools = viewer.rpc("tools/list", json!({})).await;
        let open = tools["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .find(|tool| tool["name"] == "open_view")
            .unwrap();
        assert_eq!(open["_meta"]["ui"]["resourceUri"], "ui://earth/globe");
    })
    .await
    .expect("the test finished in time");
}

/// Every file under `dir`, as its path relative to `root`, `/`-separated.
fn files(root: &std::path::Path, dir: &std::path::Path, found: &mut Vec<String>) {
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            files(root, &path, found);
        } else {
            let relative = path.strip_prefix(root).unwrap();
            found.push(relative.to_string_lossy().replace('\\', "/"));
        }
    }
}

#[tokio::test]
async fn the_skills_manifest_names_every_file_with_its_digest() {
    tokio::time::timeout(Duration::from_secs(60), async {
        let hub = hub(&[GlobeView], Some(ORIGIN));
        let listed = hub.rpc("skills/list", json!({})).await["result"].clone();
        let skills = listed["skills"]
            .as_array()
            .unwrap_or_else(|| panic!("{listed}"));
        let mut uris: Vec<&str> = skills.iter().filter_map(|s| s["uri"].as_str()).collect();
        uris.sort_unstable();
        assert_eq!(
            uris,
            [
                "skill://earth/draw-earth/SKILL.md",
                "skill://earth/fly-earth/SKILL.md"
            ]
        );
        for skill in skills {
            let name = skill["frontmatter"]["name"].as_str().unwrap();
            assert_eq!(skill["uri"], format!("skill://earth/{name}/SKILL.md"));
            let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("skills")
                .join(name);
            let mut on_disk = Vec::new();
            files(&root, &root, &mut on_disk);
            on_disk.sort();
            let manifest = skill["resources"].as_array().expect("a full manifest");
            let prefix = format!("skill://earth/{name}/");
            let mut listed: Vec<String> = manifest
                .iter()
                .map(|file| {
                    file["uri"]
                        .as_str()
                        .unwrap()
                        .strip_prefix(&prefix)
                        .unwrap()
                        .to_owned()
                })
                .collect();
            listed.sort();
            assert_eq!(listed, on_disk);
            for file in manifest {
                let read = hub.rpc("resources/read", json!({"uri": file["uri"]})).await;
                let text = read["result"]["contents"][0]["text"]
                    .as_str()
                    .unwrap_or_else(|| panic!("{read}"));
                assert_eq!(text.len() as u64, file["size"].as_u64().unwrap());
                assert_eq!(
                    rmcp::model::sha256_digest(text.as_bytes()),
                    file["digest"].as_str().unwrap()
                );
            }
        }
    })
    .await
    .expect("the test finished in time");
}
