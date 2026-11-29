//! Models from Lore, against the SDK's in-process Hub: the app origin's route exchanges
//! the person's forwarded token for a Hub token, reads the Hub's files route with it, and
//! serves the file as a glTF binary that no browser runs. Lore's refusal passes on, and a
//! file of any other kind reaches nothing.
use std::sync::{Arc, Mutex};

use axum::{
    Extension, Router,
    body::{Body, to_bytes},
    extract::Path,
    http::{StatusCode, header},
    response::IntoResponse,
    routing::get,
};
use chrono::{TimeDelta, Utc};
use tower::ServiceExt as _;
use veoveo_hub_sdk::{
    ExchangedIdentity, ForwardedRequest, HubInternalTokenIssuer, HubProfileId, HubRequestContext,
    OAuthClientId, ProtectedResourceId, TokenIssuer,
    hosting::{
        Hosted,
        testing::{self, TestHub, TestMesh},
    },
    identity::AccessTokenSubject,
    registration::ResourceIndicator,
};
use veoveo_mcp_earth::{contract::EarthPermission, lore::LoreFiles, mcp::EarthMcp};

const MODEL: &[u8] = b"glTF\x02\x00\x00\x00 a model's bytes";

/// The test user's forwarded token for Earth, with the request context the Hub signs into
/// it, which the token exchange requires, as the mesh's own test user carries.
fn person_token() -> String {
    let actor = testing::principal();
    let authority = testing::authority();
    let now = Utc::now();
    let context = HubRequestContext {
        execution: testing::execution_context(),
        audit: veoveo_audit_contract::AuditRequest::background(),
        access_token: AccessTokenSubject {
            issuer: actor.issuer.clone(),
            subject: actor.subject.clone(),
            oauth_client_id: OAuthClientId::parse(testing::TEST_CLIENT).unwrap(),
            session_family: None,
            audience: ProtectedResourceId::parse(testing::TEST_RESOURCE).unwrap(),
            invocation_mode: authority.provenance.mode(),
            initiator: Some(actor.id.clone()),
            delegation_id: None,
            scopes: actor.scopes.clone(),
            jwt_id: None,
            issued_at: now,
            not_before: None,
            expires_at: now + TimeDelta::hours(1),
        },
        principal: actor.clone(),
    };
    HubInternalTokenIssuer::new(
        TokenIssuer::parse(testing::TEST_ISSUER).unwrap(),
        testing::signing_key(),
    )
    .unwrap()
    .issue(ForwardedRequest {
        deployment: testing::deployment_id(),
        profile: HubProfileId::parse(testing::MESH_PROFILE).unwrap(),
        server: veoveo_mcp_earth::server(),
        audience: ResourceIndicator::parse(testing::TEST_RESOURCE).unwrap(),
        client: OAuthClientId::parse(testing::TEST_CLIENT).unwrap(),
        actor,
        authority,
        permissions: [EarthPermission::GlobeView.name()].into_iter().collect(),
        request_context: Some(context),
        acting_server: None,
        acting_task: None,
        delegation_context: None,
        expires_at: now + TimeDelta::minutes(5),
    })
    .unwrap()
    .bearer_token
}

#[tokio::test]
async fn a_model_is_read_from_lore_as_the_person_and_served_as_gltf() {
    tokio::time::timeout(std::time::Duration::from_secs(60), async {
        let _ = rustls::crypto::ring::default_provider().install_default();
        let mut mesh = TestMesh::bind().await;
        let calls = mesh.register((*veoveo_mcp_earth::mcp::AUTHORIZATION).clone());
        let asked: Arc<Mutex<Vec<String>>> = Arc::default();
        let seen = asked.clone();
        mesh.hub_route(Router::new().route(
            "/lore/{profile}/repositories/{id}/files/{branch}/{*path}",
            get(
                move |Path((profile, id, branch, path)): Path<(String, String, String, String)>,
                      Extension(identity): Extension<ExchangedIdentity>| {
                    let seen = seen.clone();
                    async move {
                        seen.lock().unwrap().push(format!(
                            "{profile} {id} {branch} {path} {}",
                            identity.profile
                        ));
                        match path.as_str() {
                            "models/rq-180.glb" => {
                                ([(header::ETAG, "\"blake3:abc\"")], MODEL).into_response()
                            }
                            _ => (
                                StatusCode::FORBIDDEN,
                                r#"{"title":"Forbidden","detail":"no grant"}"#,
                            )
                                .into_response(),
                        }
                    }
                },
            ),
        ));
        let base = mesh.base().clone();
        let _mesh = mesh.granting([EarthPermission::GlobeView.name()]).start();
        let lore = LoreFiles::new(base, Some(calls.clone())).unwrap();
        let server = || {
            let app = veoveo_mcp_earth::mcp::app_document().unwrap();
            testing::for_domain::<EarthMcp>()
                .handler(move || Hosted::new(EarthMcp::new(app.clone(), None)))
                .calls(calls.clone())
                .authenticated_routes(lore.clone().router())
                .build()
        };
        // One server mints the test user's tokens; the other answers, headers and all.
        let hub = TestHub::new(server()).granting([EarthPermission::GlobeView.name()]);
        let router = server().into_router();
        let get = |path: &str, token: Option<String>| {
            let mut request = hub.request(path);
            if let Some(token) = token {
                request = request.header(header::AUTHORIZATION, format!("Bearer {token}"));
            }
            request.body(Body::empty()).unwrap()
        };

        let response = router
            .clone()
            .oneshot(get(
                "/lore/earth-content/main/models/rq-180.glb",
                Some(person_token()),
            ))
            .await
            .unwrap();
        let status = response.status();
        let headers = response.headers().clone();
        if status != StatusCode::OK {
            let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
            panic!("{status}: {}", String::from_utf8_lossy(&body));
        }
        assert_eq!(headers[header::CONTENT_TYPE], "model/gltf-binary");
        assert_eq!(headers[header::ETAG], "\"blake3:abc\"");
        assert_eq!(headers[header::X_CONTENT_TYPE_OPTIONS], "nosniff");
        assert_eq!(headers[header::CONTENT_SECURITY_POLICY], "sandbox");
        assert_eq!(headers[header::CACHE_CONTROL], "private, no-cache");
        let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
        assert_eq!(&body[..], MODEL);
        assert_eq!(
            asked.lock().unwrap().as_slice(),
            [format!(
                "{0} earth-content main models/rq-180.glb {0}",
                testing::MESH_PROFILE
            )],
            "read under the person's profile with a token the Hub exchanged for them"
        );

        let (status, body) = hub
            .send(get(
                "/lore/earth-content/main/secret.glb",
                Some(person_token()),
            ))
            .await;
        assert_eq!(status, StatusCode::FORBIDDEN, "Lore's refusal passes on");
        assert!(body.contains("no grant"), "{body}");

        let (status, _) = hub
            .send(get(
                "/lore/earth-content/main/page.html",
                Some(person_token()),
            ))
            .await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        let (status, _) = hub
            .send(get("/lore/earth-content/main/models/rq-180.glb", None))
            .await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
        assert_eq!(asked.lock().unwrap().len(), 2, "nothing else reached Lore");
    })
    .await
    .expect("the model test finished in time");
}
