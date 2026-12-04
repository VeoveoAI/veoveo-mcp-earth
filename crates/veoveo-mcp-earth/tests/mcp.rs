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
};
use veoveo_mcp_earth::{
    contract::EarthPermission::{self, GlobeView},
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
            ["edit_scene", "find_place", "open_view"]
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
            "https://earth.apps.veoveo.example/?lat=48.858400&lon=2.294500&range=600.0&heading=300.0&pitch=-25.0&scene=paris-1",
            "{opened}"
        );
        assert_eq!(link["app"], "ui://earth/globe");
        assert_eq!(link["view"]["range"], 600.0);
        assert!(link["view"].get("alt").is_none(), "{link}");
        assert_eq!(link["scene"], "paris-1");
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
async fn the_app_opens_the_globe_with_a_link() {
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
            "open_view",
        ] {
            assert!(html.contains(needle), "{needle}");
        }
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
