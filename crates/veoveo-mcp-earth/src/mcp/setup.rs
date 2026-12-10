//! The server's checked contract: slug, scheme, scope, documents, skills, the fixed
//! resources it lists and the templates it declares.
use std::sync::LazyLock;

use rmcp::model::{ServerCapabilities, ServerConfig};
use veoveo_hub_sdk::{
    docs::ServerDocs,
    server_contract::{McpServerContract, McpServerSetup},
    skills::ServerSkills,
};
use veoveo_types::ResourceScheme;

use crate::contract::{EarthProvider, EarthScope};

/// The crate documents embedded at build time and served under `earth://docs`,
/// `earth://docs/{doc_id}`, `earth://contract` and the admin document routes.
pub(crate) static SERVER_DOCS: LazyLock<ServerDocs> =
    LazyLock::new(|| veoveo_hub_sdk::server_docs!("earth"));

/// The skills under `skills/`, embedded at build time by `build.rs` and served at
/// `skill://earth/…`.
pub(crate) static SERVER_SKILLS: LazyLock<ServerSkills> =
    LazyLock::new(|| veoveo_hub_sdk::server_skills!("earth"));

pub struct EarthContract;

pub(crate) static SERVER_SETUP: LazyLock<McpServerSetup<EarthContract>> =
    LazyLock::new(|| McpServerSetup::new().expect("the server's MCP contract setup"));

impl McpServerContract for EarthContract {
    type Scope = EarthScope;
    type Server = super::EarthMcp;
    type Provider = EarthProvider;

    fn scheme() -> ResourceScheme {
        ResourceScheme::parse("earth").expect("declared earth scheme")
    }
    fn scopes() -> &'static [EarthScope] {
        <EarthScope as veoveo_types::Vocabulary>::ALL
    }
    fn documents() -> &'static ServerDocs {
        &SERVER_DOCS
    }
    fn skills() -> &'static ServerSkills {
        &SERVER_SKILLS
    }
    fn server_config() -> ServerConfig {
        server_config()
    }
}

fn server_config() -> ServerConfig {
    let mut capabilities = ServerCapabilities::builder()
        .enable_tools()
        .enable_resources()
        .build();
    if let Some(registration) = super::declarations::REGISTRATION.get() {
        veoveo_hub_sdk::registration::mcp::advertise(
            &mut capabilities,
            registration,
            &super::requirements::AUTHORIZATION,
        );
    }
    let mut info = ServerConfig::default();
    info.capabilities = capabilities;
    info.server_info = rmcp::model::Implementation::new("earth", env!("CARGO_PKG_VERSION"));
    info.instructions = Some(INSTRUCTIONS.to_owned());
    info
}

/// What the server is and which skills say how to use it. A server's instructions say no
/// more: its guidance is in its skills.
const INSTRUCTIONS: &str = "Shows the Earth: a globe of 3D tiles that a person flies \
     over in their browser, links that open it at a place, and scenes of points, lines, areas \
     and volumes drawn on it with a script. Its skills say how: skill://earth/fly-earth/SKILL.md \
     sends a person to a place, and skill://earth/draw-earth/SKILL.md draws in a scene.";

#[cfg(test)]
mod tests {
    #[test]
    fn the_instructions_name_every_skill_the_server_serves() {
        let skills = &*super::SERVER_SKILLS;
        assert_eq!(skills.skills().len(), 2);
        for skill in skills.skills() {
            assert!(super::INSTRUCTIONS.contains(&skill.uri), "{}", skill.uri);
        }
    }

    #[test]
    fn the_setup_round_trips_every_resource_and_template() {
        let setup = &*super::SERVER_SETUP;
        let mut resources: Vec<_> = setup
            .resources()
            .iter()
            .map(|resource| resource.address().as_str())
            .collect();
        resources.sort_unstable();
        assert_eq!(
            resources,
            [
                "earth://contract",
                "earth://docs",
                "earth://docs/agents",
                "earth://docs/design",
                "earth://rhai/scene-edit",
                "ui://earth/globe",
            ]
        );
        let templates: Vec<_> = setup
            .resource_templates()
            .iter()
            .map(|template| template.template().as_str())
            .collect();
        assert_eq!(templates, ["earth://docs/{doc_id}"]);
    }
}
