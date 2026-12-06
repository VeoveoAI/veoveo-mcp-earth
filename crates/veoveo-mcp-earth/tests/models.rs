//! Models, against the SDK's in-process Hub and a local stand-in for another host: the app
//! origin's route reads a model on the Hub with a Hub token exchanged for the person's
//! forwarded token, without following the Hub's redirects, and a model anywhere else without
//! a token, following its redirects. Each is served as a glTF binary that no browser runs,
//! with the source's `ETag` and 304; a refusal's status passes on.
use std::sync::{Arc, Mutex};

use axum::{
    Extension, Router,
    body::{Body, to_bytes},
    extract::Path,
    http::{HeaderMap, StatusCode, Uri, header},
    response::{IntoResponse, Redirect},
    routing::get,
};
use chrono::{TimeDelta, Utc};
use earth_scene::Model;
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
use veoveo_mcp_earth::{contract::EarthPermission, mcp::EarthMcp, models::Models};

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

/// What a stand-in host saw: each request's path and query, and its Authorization.
type Seen = Arc<Mutex<Vec<(String, Option<String>)>>>;

/// The bytes at the model's path, with an `ETag`, and 304 for that tag.
fn model_answer(headers: &HeaderMap, tag: &'static str) -> axum::response::Response {
    if headers
        .get(header::IF_NONE_MATCH)
        .is_some_and(|value| value == tag)
    {
        return (StatusCode::NOT_MODIFIED, [(header::ETAG, tag)]).into_response();
    }
    ([(header::ETAG, tag)], MODEL).into_response()
}

/// Another host: `/rq-180.glb`, `/moved` (to `/rq-180.glb?v=1`) and anything else missing.
async fn elsewhere() -> (url::Url, Seen) {
    let seen: Seen = Arc::default();
    let kept = seen.clone();
    let app = Router::new().fallback(move |uri: Uri, headers: HeaderMap| {
        let kept = kept.clone();
        async move {
            let authorization = headers
                .get(header::AUTHORIZATION)
                .map(|value| value.to_str().unwrap().to_owned());
            kept.lock()
                .unwrap()
                .push((uri.path_and_query().unwrap().to_string(), authorization));
            match uri.path() {
                "/rq-180.glb" => model_answer(&headers, "\"elsewhere\""),
                "/moved" => Redirect::temporary("/rq-180.glb?v=1").into_response(),
                _ => StatusCode::NOT_FOUND.into_response(),
            }
        }
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (
        url::Url::parse(&format!("http://{address}/")).unwrap(),
        seen,
    )
}

#[tokio::test]
async fn a_model_is_read_from_its_url_as_the_person_and_served_as_gltf() {
    tokio::time::timeout(std::time::Duration::from_secs(60), async {
        let _ = rustls::crypto::ring::default_provider().install_default();
        let (other, other_saw) = elsewhere().await;
        let mut mesh = TestMesh::bind().await;
        let calls = mesh.register((*veoveo_mcp_earth::mcp::AUTHORIZATION).clone());
        let hub_saw: Arc<Mutex<Vec<String>>> = Arc::default();
        let seen = hub_saw.clone();
        let away = other.join("rq-180.glb").unwrap().to_string();
        mesh.hub_route(Router::new().route(
            "/lore/repositories/{id}/files/{branch}/{*path}",
            get(
                move |Path((id, branch, path)): Path<(String, String, String)>,
                      Extension(identity): Extension<ExchangedIdentity>,
                      headers: HeaderMap| {
                    let seen = seen.clone();
                    let away = away.clone();
                    async move {
                        seen.lock()
                            .unwrap()
                            .push(format!("{id} {branch} {path} {}", identity.profile));
                        match path.as_str() {
                            "models/rq-180.glb" => model_answer(&headers, "\"blake3:abc\""),
                            "away.glb" => Redirect::temporary(&away).into_response(),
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
        let models = Models::new(base.clone(), Some(calls.clone())).unwrap();
        let server = || {
            let app = veoveo_mcp_earth::mcp::app_document().unwrap();
            testing::for_domain::<EarthMcp>()
                .handler(move || Hosted::new(EarthMcp::new(app.clone(), None)))
                .calls(calls.clone())
                .authenticated_routes(models.clone().router())
                .build()
        };
        // One server mints the test user's tokens; the other answers, headers and all.
        let hub = TestHub::new(server()).granting([EarthPermission::GlobeView.name()]);
        let router = server().into_router();
        let request = |url: &str, token: bool, tag: Option<&str>| {
            let path = Model::new(url).unwrap().origin_path();
            let mut request = hub.request(&path);
            if token {
                request =
                    request.header(header::AUTHORIZATION, format!("Bearer {}", person_token()));
            }
            if let Some(tag) = tag {
                request = request.header(header::IF_NONE_MATCH, tag);
            }
            request.body(Body::empty()).unwrap()
        };
        let read = |url: String, tag: Option<&'static str>| {
            let router = router.clone();
            let request = request(&url, true, tag);
            async move {
                let response = router.oneshot(request).await.unwrap();
                let status = response.status();
                let headers = response.headers().clone();
                let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
                (status, headers, body)
            }
        };
        let on_hub = |path: &str| {
            base.join(&format!(
                "lore/repositories/earth-content/files/main/{path}"
            ))
            .unwrap()
            .to_string()
        };

        // A model on the Hub, read with a token the Hub exchanged for the person.
        let (status, headers, body) = read(on_hub("models/rq-180.glb"), None).await;
        assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&body));
        assert_eq!(headers[header::CONTENT_TYPE], "model/gltf-binary");
        assert_eq!(headers[header::ETAG], "\"blake3:abc\"");
        assert_eq!(headers[header::X_CONTENT_TYPE_OPTIONS], "nosniff");
        assert_eq!(headers[header::CONTENT_SECURITY_POLICY], "sandbox");
        assert_eq!(headers[header::CACHE_CONTROL], "private, no-cache");
        assert_eq!(&body[..], MODEL);
        assert_eq!(
            hub_saw.lock().unwrap().as_slice(),
            [format!(
                "earth-content main models/rq-180.glb {}",
                testing::MESH_PROFILE
            )],
            "read with a token the Hub exchanged for the person"
        );
        // Unchanged since the page's last read.
        let (status, headers, _) = read(on_hub("models/rq-180.glb"), Some("\"blake3:abc\"")).await;
        assert_eq!(status, StatusCode::NOT_MODIFIED);
        assert_eq!(headers[header::ETAG], "\"blake3:abc\"");
        // The Hub's refusal keeps its status; its redirect elsewhere is not followed, so the
        // person's token stays with the Hub.
        let (status, _, _) = read(on_hub("secret.glb"), None).await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        let (status, _, _) = read(on_hub("away.glb"), None).await;
        assert_eq!(status, StatusCode::BAD_GATEWAY);
        assert!(
            other_saw.lock().unwrap().is_empty(),
            "the redirect was not followed"
        );

        // A model elsewhere: read without a token, its query kept and its redirect followed.
        let (status, headers, body) = read(format!("{other}rq-180.glb?v=1"), None).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(headers[header::CONTENT_TYPE], "model/gltf-binary");
        assert_eq!(headers[header::ETAG], "\"elsewhere\"");
        assert_eq!(&body[..], MODEL);
        let (status, _, _) = read(format!("{other}rq-180.glb?v=1"), Some("\"elsewhere\"")).await;
        assert_eq!(status, StatusCode::NOT_MODIFIED);
        let (status, _, body) = read(format!("{other}moved"), None).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(&body[..], MODEL);
        let (status, _, _) = read(format!("{other}missing.glb"), None).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        assert_eq!(
            other_saw.lock().unwrap().as_slice(),
            [
                ("/rq-180.glb?v=1".to_owned(), None),
                ("/rq-180.glb?v=1".to_owned(), None),
                ("/moved".to_owned(), None),
                ("/rq-180.glb?v=1".to_owned(), None),
                ("/missing.glb".to_owned(), None),
            ],
            "another host gets no token"
        );

        // A path that names no URL, and a request without a token, reach nothing.
        for path in ["/models/*/model.glb", "/models/bm90IGEgVVJM/model.glb"] {
            let (status, _) = hub
                .send(
                    hub.request(path)
                        .header(header::AUTHORIZATION, format!("Bearer {}", person_token()))
                        .body(Body::empty())
                        .unwrap(),
                )
                .await;
            assert_eq!(status, StatusCode::NOT_FOUND, "{path}");
        }
        let (status, _) = hub
            .send(request(&on_hub("models/rq-180.glb"), false, None))
            .await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
        assert_eq!(
            hub_saw.lock().unwrap().len(),
            4,
            "nothing else reached the Hub"
        );
    })
    .await
    .expect("the model test finished in time");
}
