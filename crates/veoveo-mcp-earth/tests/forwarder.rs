//! The Map Tiles forwarder behind the SDK's authentication, against a local stand-in for
//! Google: what reaches Google, what comes back, and which requests are recorded as the
//! sessions Google bills. The test user is `user-1` of `tenant-a`.
use std::{
    net::SocketAddr,
    sync::{Arc, Mutex},
    time::Duration,
};

use axum::{
    Router,
    body::Body,
    extract::OriginalUri,
    http::{StatusCode, header},
    response::IntoResponse,
    routing::get,
};
use futures::future::BoxFuture;
use veoveo_hub_sdk::hosting::{
    Hosted,
    testing::{self, TestHub},
};
use veoveo_mcp_earth::{
    contract::EarthPermission,
    mcp::EarthMcp,
    tiles::Forwarder,
    usage::{EarthUsage, UsageRecorder},
};
use veoveo_usage::UsageActor;

const ROOT: &str = r#"{"asset":{"version":"1.0"},"geometricError":1e7,"root":{}}"#;

/// The sessions the forwarder records, in memory.
#[derive(Default)]
struct Recorded(Mutex<Vec<UsageActor>>);
impl UsageRecorder for Recorded {
    fn record(&self, usage: EarthUsage, actor: UsageActor) -> BoxFuture<'_, Result<(), String>> {
        assert_eq!(usage, EarthUsage::MapTilesSession);
        self.0.lock().unwrap().push(actor);
        Box::pin(async { Ok(()) })
    }
}

/// A stand-in for tile.googleapis.com that answers the root and one tile, and keeps every
/// path and query it was asked.
async fn google() -> (url::Url, Arc<Mutex<Vec<String>>>) {
    let asked = Arc::new(Mutex::new(Vec::new()));
    let seen = asked.clone();
    let router = Router::new().fallback(get(move |OriginalUri(uri): OriginalUri| {
        let seen = seen.clone();
        async move {
            seen.lock().unwrap().push(uri.to_string());
            match uri.path() {
                "/v1/3dtiles/root.json" => (
                    [
                        (header::CONTENT_TYPE, "application/json"),
                        (header::CACHE_CONTROL, "private, max-age=60"),
                    ],
                    ROOT,
                )
                    .into_response(),
                "/v1/3dtiles/datasets/a/files/b.glb" => (
                    [(header::CONTENT_TYPE, "model/gltf-binary")],
                    vec![7u8; 4096],
                )
                    .into_response(),
                _ => StatusCode::NOT_FOUND.into_response(),
            }
        }
    }));
    let listener = tokio::net::TcpListener::bind(SocketAddr::from(([127, 0, 0, 1], 0)))
        .await
        .unwrap();
    let address = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    (
        url::Url::parse(&format!("http://{address}")).unwrap(),
        asked,
    )
}

fn hub(forwarder: Forwarder) -> TestHub {
    let app = veoveo_mcp_earth::mcp::app_document().unwrap();
    TestHub::new(
        testing::for_domain::<EarthMcp>()
            .handler(move || Hosted::new(EarthMcp::new(app.clone(), None)))
            .authenticated_routes(forwarder.router())
            .build(),
    )
    .granting([EarthPermission::GlobeView.name()])
}

async fn get_tiles(hub: &TestHub, path: &str, method: &str) -> (StatusCode, String) {
    hub.send(
        hub.request(path)
            .method(method)
            .header(header::AUTHORIZATION, format!("Bearer {}", hub.token()))
            .body(Body::empty())
            .unwrap(),
    )
    .await
}

#[tokio::test]
async fn the_forwarder_adds_the_key_and_records_only_a_sessions_opening() {
    tokio::time::timeout(Duration::from_secs(60), async {
        let _ = rustls::crypto::ring::default_provider().install_default();
        let (upstream, asked) = google().await;
        let recorded = Arc::new(Recorded::default());
        let forwarder =
            Forwarder::new(upstream, Some("PLACEHOLDER".to_owned()), recorded.clone()).unwrap();
        let hub = hub(forwarder);

        let (status, body) =
            get_tiles(&hub, "/tiles/v1/3dtiles/root.json?key=FROM_BROWSER", "GET").await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body, ROOT);
        {
            let recorded = recorded.0.lock().unwrap();
            assert_eq!(recorded.len(), 1);
            assert_eq!(recorded[0].tenant.as_str(), "tenant-a");
            assert_eq!(
                recorded[0].principal.as_str(),
                testing::principal().id.as_str()
            );
        }

        let (status, body) = get_tiles(
            &hub,
            "/tiles/v1/3dtiles/datasets/a/files/b.glb?session=S1",
            "GET",
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body.len(), 4096);
        assert_eq!(
            recorded.0.lock().unwrap().len(),
            1,
            "a request in a session is not billed"
        );

        assert_eq!(
            *asked.lock().unwrap(),
            [
                "/v1/3dtiles/root.json?key=PLACEHOLDER",
                "/v1/3dtiles/datasets/a/files/b.glb?session=S1&key=PLACEHOLDER",
            ]
        );

        let (status, _) = get_tiles(&hub, "/tiles/v1/2dtiles/root.json", "GET").await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        let (status, _) = get_tiles(&hub, "/tiles/v1/3dtiles/root.json", "POST").await;
        assert_eq!(status, StatusCode::METHOD_NOT_ALLOWED);
        assert_eq!(asked.lock().unwrap().len(), 2, "refusals reach nothing");
        assert_eq!(recorded.0.lock().unwrap().len(), 1);

        let (status, _) = hub
            .send(
                hub.request("/tiles/v1/3dtiles/root.json")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "no token, no forwarding");
    })
    .await
    .expect("the test finished in time");
}

#[tokio::test]
async fn without_the_provider_the_forwarder_answers_503() {
    tokio::time::timeout(Duration::from_secs(60), async {
        let _ = rustls::crypto::ring::default_provider().install_default();
        let (upstream, asked) = google().await;
        let recorded = Arc::new(Recorded::default());
        let hub = hub(Forwarder::new(upstream, None, recorded.clone()).unwrap());
        let (status, body) = get_tiles(&hub, "/tiles/v1/3dtiles/root.json", "GET").await;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
        assert!(body.contains("vv-factory-map-tiles"), "{body}");
        assert!(asked.lock().unwrap().is_empty());
        assert!(recorded.0.lock().unwrap().is_empty());
    })
    .await
    .expect("the test finished in time");
}
