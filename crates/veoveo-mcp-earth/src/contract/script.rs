use super::{EarthProvider, EarthResource};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use veoveo_hub_sdk::rhai::{RhaiContext, ScriptValidation};

#[derive(Clone, Debug)]
#[veoveo_hub_sdk::resource_read(provider = EarthProvider, address_type = EarthResource, content = RhaiContext,
    address = EarthResource::SceneEditScript)]
pub struct ReadScriptContext;

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[veoveo_hub_sdk::tool(provider = EarthProvider, output = ScriptValidation, name = "validate_scene_script")]
pub struct ValidateScript {
    pub script: String,
}
