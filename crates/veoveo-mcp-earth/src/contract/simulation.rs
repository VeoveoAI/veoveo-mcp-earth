use super::EarthProvider;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use veoveo_mcp_artifact::contract::ArtifactId;
use veoveo_mcp_sim::api::live::{AppliedReroute, RerouteVehicle};
use veoveo_types::TaskId;

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(untagged, deny_unknown_fields)]
pub enum SimulationSource {
    Live {
        run: TaskId,
    },
    Recording {
        recording: ArtifactId,
        /// An exact physics tick at which to open the recording held.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tick: Option<u32>,
    },
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(transparent)]
#[veoveo_hub_sdk::tool(provider = EarthProvider, output = SimulationLink, name = "open_simulation")]
pub struct OpenSimulation(pub SimulationSource);

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema, veoveo_hub_sdk::SingleOutput)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SimulationLink {
    pub source: SimulationSource,
    pub url: String,
    pub app: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(transparent)]
#[veoveo_hub_sdk::tool(provider = EarthProvider, output = AppliedReroute, name = "reroute_simulation")]
pub struct RerouteSimulation(pub RerouteVehicle);
