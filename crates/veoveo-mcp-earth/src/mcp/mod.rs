//! One typed route table binds requests, outputs, discovery and current permissions.
mod app;
mod declarations;
mod requirements;
mod setup;

use rmcp::{ErrorData, RoleServer, service::RequestContext};
use std::sync::LazyLock;
use veoveo_hub_sdk::{
    apps::{AppHtml, AppUri, UiVisibility},
    calls::ToolCall,
    hosting::{
        AppBuilder, ClientContext, DomainServer, ReadCache, ResourceBuilder, RoutePolicy, Routes,
        ToolError,
    },
    registration::AppOrigin,
    server_contract::McpServerSetup,
};

use crate::{
    contract::{
        EarthPermission, EditSceneRequest, FindPlaceRequest, FoundPlaces, OpenSimulation,
        OpenViewRequest, RerouteSimulation, SceneEdit, SimulationLink, SimulationSource, ViewLink,
        script::{ReadScriptContext, ValidateScript},
    },
    edit,
    fetch::Fetcher,
    places::Geocoder,
    scenes::Scenes,
};

pub use app::{APP_URI, app_document};
pub use declarations::{REGISTRATION, registration};
pub use requirements::AUTHORIZATION;
pub use setup::EarthContract;
use setup::SERVER_SETUP;

/// The App's programmatic resource name.
const APP_NAME: &str = "globe";

pub fn force_setup() {
    LazyLock::force(&SERVER_SETUP);
}

#[derive(Clone)]
pub struct EarthMcp {
    app: AppHtml,
    origin: Option<AppOrigin>,
    geocoder: Option<Geocoder>,
    scenes: Option<(Scenes, Fetcher)>,
}

impl EarthMcp {
    /// The server's domain: the App's document and the app origin the Hub named, under
    /// which `open_view` writes the globe's link.
    pub fn new(app: AppHtml, origin: Option<AppOrigin>) -> Self {
        Self {
            app,
            origin,
            geocoder: None,
            scenes: None,
        }
    }

    /// The scenes `edit_scene` edits, the app origin's own, and the fetcher its scripts'
    /// `fetch` uses; without them it answers an error.
    pub fn with_scenes(mut self, scenes: Scenes, fetcher: Fetcher) -> Self {
        self.scenes = Some((scenes, fetcher));
        self
    }

    async fn edit_scene(
        &self,
        request: EditSceneRequest,
        context: RequestContext<RoleServer>,
    ) -> Result<SceneEdit, ToolError> {
        let (scenes, fetcher) = self
            .scenes
            .clone()
            .ok_or_else(|| ToolError::Rejected("this server holds no scenes".to_owned()))?;
        let scene = earth_scene::SceneName::parse(request.scene)
            .map_err(|error| ToolError::Rejected(error.to_string()))?;
        let identity = veoveo_hub_sdk::hosting::hub_identity(&context)?;
        let bearer = veoveo_hub_sdk::hosting::forwarded_bearer(&context).ok();
        let tenant = identity.authority.tenant.clone();
        let person = identity.actor.id.as_str().to_owned();
        let read = edit::fetcher_for(fetcher, identity, bearer);
        tokio::task::spawn_blocking(move || {
            edit::run(&scenes, (&tenant, &person), &scene, &request.script, read)
        })
        .await
        .map_err(|_| ToolError::Rejected("the edit stopped".to_owned()))?
        .map_err(ToolError::Rejected)
    }

    /// The place search `find_place` asks; without one it answers an error.
    pub fn with_geocoder(mut self, geocoder: Geocoder) -> Self {
        self.geocoder = Some(geocoder);
        self
    }

    async fn find_place(
        &self,
        request: FindPlaceRequest,
        context: RequestContext<RoleServer>,
    ) -> Result<FoundPlaces, ToolError> {
        let geocoder = self.geocoder.as_ref().ok_or_else(|| {
            ToolError::Rejected("this server has no place search configured".to_owned())
        })?;
        let identity = veoveo_hub_sdk::hosting::hub_identity(&context)?;
        let actor = veoveo_usage::UsageActor {
            tenant: identity.authority.tenant.clone(),
            principal: identity.actor.id.clone(),
        };
        geocoder
            .find(actor, &request)
            .await
            .map_err(|error| ToolError::Rejected(error.to_string()))
    }

    fn open_simulation(&self, request: OpenSimulation) -> Result<SimulationLink, ToolError> {
        let origin = self
            .origin
            .as_ref()
            .ok_or_else(|| ToolError::Rejected("Earth has no app origin".to_owned()))?;
        let query = match &request.0 {
            SimulationSource::Live { run } => format!("run={run}"),
            SimulationSource::Recording { recording, tick } => match tick {
                Some(tick) => format!("recording={recording}&tick={tick}"),
                None => format!("recording={recording}"),
            },
        };
        Ok(SimulationLink {
            source: request.0,
            url: format!("{origin}/?{query}"),
            app: APP_URI.to_owned(),
        })
    }

    async fn open_view(
        &self,
        request: OpenViewRequest,
        _: RequestContext<RoleServer>,
    ) -> Result<ViewLink, ToolError> {
        let view = request
            .view()
            .map_err(|error| ToolError::Rejected(error.to_string()))?;
        let scene = request
            .scene()
            .map_err(|error| ToolError::Rejected(error.to_string()))?;
        let origin = self.origin.as_ref().ok_or_else(|| {
            ToolError::Rejected(
                "the Hub named no app origin for this server, so the globe has no address"
                    .to_owned(),
            )
        })?;
        Ok(ViewLink {
            view,
            url: format!("{origin}/?{}", view.query(scene.as_deref())),
            scene,
            app: APP_URI.to_owned(),
        })
    }
}

fn policy() -> RoutePolicy {
    RoutePolicy::permission(EarthPermission::GlobeView).expect("Earth's permission")
}

fn app() -> AppUri {
    AppUri::parse(APP_URI).expect("the App's address")
}

static ROUTES: LazyLock<Routes<EarthMcp>> = LazyLock::new(|| {
    Routes::<EarthMcp>::builder(policy())
        .app_origin(policy())
        // The app origin reads models from Lore as each request's person.
        .calls_hub()
        .uses(veoveo_mcp_artifact::contract::ArtifactPermission::ArtifactsRead.name())
        .uses(veoveo_mcp_sim::api::SimPermission::RunsRead.name())
        .uses(veoveo_mcp_sim::api::SimPermission::RunsControl.name())
        .singleton(
            ReadScriptContext,
            ResourceBuilder::new("Earth scene-edit Rhai context")
                .reader(|_: EarthMcp, _, _| async move {
                    edit::context().map_err(|_| {
                        ErrorData::internal_error("Rhai context is unavailable", None)
                    })
                })
                .policy(policy())
                .cache(ReadCache::Private),
        )
        .tool::<ValidateScript, _, _>(
            "Compile an Earth scene-edit script without evaluating it. The bindings are at earth://rhai/scene-edit.",
            policy(),
            |_, request, _| async move { edit::validate(&request.0).map_err(|_|ToolError::from(ErrorData::internal_error("Rhai validation is unavailable",None))) },
        )
        .tool::<OpenSimulation, _, _>(
            "Return an Earth link for a geographic Sim run or its retained pose recording. A recording can open held at an exact tick.",
            policy(),
            |domain, request, _| async move { domain.open_simulation(request) },
        )
        .tool::<RerouteSimulation, _, _>(
            "Reroute a rover in your active Sim run and return the effective physics tick.",
            RoutePolicy::permission(EarthPermission::GlobeControl).expect("Earth control permission"),
            |_, request, context| async move {
                Ok::<_, ToolError>(crate::simulation::command(context.client()?, request.0).await?)
            },
        )
        .tool::<OpenViewRequest, _, _>(
            "Make the link that opens the Earth globe of 3D tiles at a view: the camera looks at the point `lat`, `lon` (at `alt` metres above the ellipsoid, or on the surface when omitted) from `range` metres away, facing `heading` degrees from north and looking `pitch` degrees below the horizon, showing the `scene` it names, if any. A signed-in person opens `url`.",
            policy(),
            |domain, request, context| async move { domain.open_view(request, context).await },
        )
        .tool::<EditSceneRequest, _, _>(
            "Edit a scene's entities and shapes with a Rhai script. Changes apply together when the script succeeds, and pages showing the scene see the changes at once. The script context at earth://rhai/scene-edit lists the available bindings. The skill draw-earth provides examples.",
            RoutePolicy::permission(EarthPermission::SceneEdit).expect("Earth scene edit permission"),
            |domain, request, context| async move { domain.edit_scene(request, context).await },
        )
        .rhai::<EditSceneRequest, _, ValidateScript>(ReadScriptContext)
        .tool::<FindPlaceRequest, _, _>(
            "Find places by name or address with the installation's place search: up to five, the likeliest first, each with its address, its point and a `view` that frames it, to pass to `open_view`. Each search is billed to the installation.",
            policy(),
            |domain, request, context| async move { domain.find_place(request, context).await },
        )
        .app(
            AppBuilder::new(app(), APP_NAME)
                .title(app::APP_TITLE)
                .description("Fly over the Earth in 3D and view geographic scenes and simulations.")
                .app_origin_entry()
                .policy(policy())
                .reader(|domain: EarthMcp, _| async move { Ok(domain.app.clone()) }),
        )
        .app_tools(&app(), &[OpenViewRequest::TOOL, OpenSimulation::TOOL], &[UiVisibility::Model, UiVisibility::App])
        .app_tools(&app(), &[RerouteSimulation::TOOL], &[UiVisibility::App])
        .build()
});

impl DomainServer for EarthMcp {
    type Contract = EarthContract;
    fn setup() -> &'static McpServerSetup<EarthContract> {
        &SERVER_SETUP
    }
    fn routes() -> &'static Routes<Self> {
        &ROUTES
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_setup_and_documents_admit() {
        LazyLock::force(&SERVER_SETUP);
        assert!(setup::SERVER_DOCS.agent_manual().is_some());
    }

    #[test]
    fn the_routes_declare_the_app_origin_and_no_public_route() {
        let surfaces = ROUTES.surfaces().expect("the app origin's surfaces");
        assert!(surfaces.app_origin);
        assert!(surfaces.viewer.is_none());
        let authorization = serde_json::to_value(ROUTES.authorization()).unwrap();
        assert_eq!(
            authorization["requirements"]["appOrigin"]["permission"], "earth.globe.view",
            "{authorization}"
        );
        assert_eq!(
            authorization["requirements"]["tools"]["edit_scene"]["permission"], "earth.scene.edit",
            "{authorization}"
        );
        assert_eq!(
            authorization["requirements"]["tools"]["reroute_simulation"]["permission"],
            "earth.globe.control",
            "{authorization}"
        );
        let permissions = authorization["permissions"].as_array().unwrap();
        let edit = permissions
            .iter()
            .find(|permission| permission["permission"] == "earth.scene.edit")
            .unwrap();
        assert_eq!(edit["access"], "write");
        assert_eq!(edit["resource"], "earth.scene");
        assert!(
            edit.get("risks")
                .is_none_or(|risks| risks == &serde_json::json!([]))
        );
    }
}
