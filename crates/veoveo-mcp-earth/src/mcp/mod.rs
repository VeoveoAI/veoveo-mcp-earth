//! One typed route table binds requests, outputs, discovery and current permissions.
mod app;
mod declarations;
mod requirements;
mod setup;

use rmcp::{RoleServer, service::RequestContext};
use std::sync::LazyLock;
use veoveo_hub_sdk::{
    apps::{AppHtml, AppUri, UiVisibility},
    calls::ToolCall,
    hosting::{AppBuilder, DomainServer, RoutePolicy, Routes, ToolError},
    registration::AppOrigin,
    server_contract::McpServerSetup,
};

use crate::{
    contract::{
        EarthPermission, EditSceneRequest, FindPlaceRequest, FoundPlaces, OpenViewRequest,
        SceneEdit, ViewLink,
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
        .tool::<OpenViewRequest, _, _>(
            "Make the link that opens the Earth globe of 3D tiles at a view: the camera looks at the point `lat`, `lon` (at `alt` metres above the ellipsoid, or on the surface when omitted) from `range` metres away, facing `heading` degrees from north and looking `pitch` degrees below the horizon, showing the `scene` it names, if any. It changes nothing in the scene. A signed-in person opens `url`; the App opens it for them.",
            policy(),
            |domain, request, context| async move { domain.open_view(request, context).await },
        )
        .tool::<EditSceneRequest, _, _>(
            "Edit a scene, the entities and shapes the globe shows, with a Rhai `script`: Earth's types and shapes (`entity`, `position`, `point`, `line`, `polygon`, `circle`, `geojson`, ...) and `entities()`, `get(id)`, `put(entity)`, `remove(id)` and `fetch(url)`. The script's changes apply together when it ends without an error, and not at all otherwise; pages showing the scene see them at once. The skill `draw-earth` gives the functions.",
            policy(),
            |domain, request, context| async move { domain.edit_scene(request, context).await },
        )
        .tool::<FindPlaceRequest, _, _>(
            "Find places by name or address with the installation's place search: up to five, the likeliest first, each with its address, its point and a `view` that frames it, to pass to `open_view`. Each search is billed to the installation.",
            policy(),
            |domain, request, context| async move { domain.find_place(request, context).await },
        )
        .app(
            AppBuilder::new(app(), APP_NAME)
                .title(app::APP_TITLE)
                .description("A place on the Earth and the button that opens the globe there, where you fly over 3D tiles.")
                .policy(policy())
                .reader(|domain: EarthMcp, _| async move { Ok(domain.app.clone()) }),
        )
        .app_tools(&app(), &[OpenViewRequest::TOOL], &[UiVisibility::Model, UiVisibility::App])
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
    }
}
