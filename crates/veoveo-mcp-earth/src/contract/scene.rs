//! `edit_scene`: a Rhai script run against a scene as the person who calls it, and what it
//! changed. The script's functions are the design's Earth's Rhai and Editing A Scene.
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// The longest script, in bytes.
pub const MAX_SCRIPT_BYTES: usize = 64 * 1024;

/// The arguments of `edit_scene`: the scene, and the script that edits it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[veoveo_hub_sdk::tool(provider = super::EarthProvider, output = SceneEdit, name = "edit_scene")]
pub struct EditSceneRequest {
    /// The scene's name: 1 to 64 lowercase letters, digits or `-`. A scene no one has
    /// opened starts empty.
    #[schemars(length(min = 1, max = 64), regex(pattern = r"^[a-z0-9-]{1,64}$"))]
    pub scene: String,
    /// Rhai, at most 64 KiB: Earth's measures and shapes, and `entities()`, `get(id)`,
    /// `put(entity)`, `remove(id)` and `lore(repository, branch, path)` on the scene. Its
    /// changes apply together when it ends without an error, and not at all otherwise.
    #[schemars(length(min = 1, max = 65536))]
    pub script: String,
}

/// What `edit_scene` returns: the scene, the ids the script put and removed, and its last
/// value as JSON.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[derive(veoveo_hub_sdk::SingleOutput)]
pub struct SceneEdit {
    pub scene: String,
    /// The ids the script put, in the order it put them.
    pub put: Vec<String>,
    /// The ids the script removed, children included.
    pub removed: Vec<String>,
    /// The script's last value; `null` when it has none.
    pub value: serde_json::Value,
}
