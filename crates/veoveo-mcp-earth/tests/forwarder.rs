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
    body::{Body, to_bytes},
    extract::OriginalUri,
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Response},
    routing::get,
};
use futures::future::BoxFuture;
use tower::ServiceExt as _;
use veoveo_hub_sdk::hosting::{
    Hosted, HostedServer,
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
// A gzip member containing ROOT, as served by the upstream fixture.
const ROOT_GZIP: &[u8] = &[
    0x1f, 0x8b, 0x08, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0xff, 0xab, 0x56, 0x4a, 0x2c, 0x2e, 0x4e,
    0x2d, 0x51, 0xb2, 0xaa, 0x56, 0x2a, 0x4b, 0x2d, 0x2a, 0xce, 0xcc, 0xcf, 0x53, 0xb2, 0x52, 0x32,
    0xd4, 0x33, 0x50, 0xaa, 0xd5, 0x51, 0x4a, 0x4f, 0xcd, 0xcf, 0x4d, 0x2d, 0x29, 0xca, 0x4c, 0x76,
    0x2d, 0x2a, 0xca, 0x2f, 0x52, 0xb2, 0x32, 0x4c, 0x35, 0xd7, 0x51, 0x2a, 0xca, 0xcf, 0x07, 0xa9,
    0xae, 0xad, 0x05, 0x00, 0x71, 0xe6, 0xa9, 0x58, 0x3a, 0x00, 0x00, 0x00,
];
const CACHE: &str = "private, max-age=60, no-transform";
const GZIP_ETAG: &str = "\"provider-gzip\"";
const IDENTITY_ETAG: &str = "\"provider-identity\"";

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

struct UpstreamRequest {
    uri: String,
    encoding: Option<String>,
    agent: Option<String>,
}

/// A stand-in for tile.googleapis.com that negotiates metadata and records what it was sent.
async fn google() -> (url::Url, Arc<Mutex<Vec<UpstreamRequest>>>) {
    let asked = Arc::new(Mutex::new(Vec::new()));
    let seen = asked.clone();
    let router = Router::new().fallback(get(
        move |OriginalUri(uri): OriginalUri, headers: HeaderMap| {
            let seen = seen.clone();
            async move {
                let encoding = headers
                    .get(header::ACCEPT_ENCODING)
                    .map(|value| value.to_str().unwrap().to_owned());
                let agent = headers
                    .get(header::USER_AGENT)
                    .map(|value| value.to_str().unwrap().to_owned());
                // The fixture grants gzip only for the test's positive offers and a gzip-capable client.
                let gzip = matches!(encoding.as_deref(), Some("gzip" | "br, gzip"))
                    && agent
                        .as_deref()
                        .is_some_and(|value| value.ends_with(" (gzip)"));
                seen.lock().unwrap().push(UpstreamRequest {
                    uri: uri.to_string(),
                    encoding,
                    agent,
                });
                match uri.path() {
                    "/v1/3dtiles/root.json" | "/v1/3dtiles/datasets/a/files/metadata" => {
                        let (body, etag) = if gzip {
                            (ROOT_GZIP, GZIP_ETAG)
                        } else {
                            (ROOT.as_bytes(), IDENTITY_ETAG)
                        };
                        let mut response = Response::builder()
                            .header(header::CONTENT_TYPE, "application/json")
                            .header(header::CONTENT_LENGTH, body.len())
                            .header(header::CACHE_CONTROL, CACHE)
                            .header(header::ETAG, etag)
                            .header(header::VARY, "Origin")
                            .header(header::VARY, "Accept-Encoding");
                        if gzip {
                            response = response.header(header::CONTENT_ENCODING, "gzip");
                        }
                        response.body(Body::from(body)).unwrap()
                    }
                    "/v1/3dtiles/datasets/a/files/b.glb" => (
                        [(header::CONTENT_TYPE, "model/gltf-binary")],
                        vec![7u8; 4096],
                    )
                        .into_response(),
                    _ => StatusCode::NOT_FOUND.into_response(),
                }
            }
        },
    ));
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

fn hosted(forwarder: Forwarder) -> HostedServer {
    let app = veoveo_mcp_earth::mcp::app_document().unwrap();
    testing::for_domain::<EarthMcp>()
        .handler(move || Hosted::new(EarthMcp::new(app.clone(), None)))
        .authenticated_routes(forwarder.router())
        .build()
}

fn hub(forwarder: Forwarder) -> TestHub {
    TestHub::new(hosted(forwarder)).granting([EarthPermission::GlobeView.name()])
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
        let _ = veoveo_hub_sdk::tls::install();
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
            asked
                .lock()
                .unwrap()
                .iter()
                .map(|request| request.uri.as_str())
                .collect::<Vec<_>>(),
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
async fn upstream_negotiates_metadata_and_earth_preserves_the_representation() {
    let _ = veoveo_hub_sdk::tls::install();
    let (upstream, asked) = google().await;
    let recorded = Arc::new(Recorded::default());
    let forwarder =
        Forwarder::new(upstream, Some("PLACEHOLDER".to_owned()), recorded.clone()).unwrap();
    let router = hosted(forwarder.clone()).into_router();
    let hub = hub(forwarder);
    let token = format!("Bearer {}", hub.token());
    let cases = [
        (Some("br, gzip"), true),
        (None, false),
        (Some("identity"), false),
        (Some("gzip;q=0"), false),
        (Some("gzip"), true),
    ];
    for (index, (offer, gzip)) in cases.into_iter().enumerate() {
        let opening = index == 0;
        let path = if opening {
            "/tiles/v1/3dtiles/root.json?key=FROM_BROWSER"
        } else {
            "/tiles/v1/3dtiles/datasets/a/files/metadata?session=S1"
        };
        let mut request = hub
            .request(path)
            .header(header::AUTHORIZATION, token.as_str())
            .header(header::USER_AGENT, "browser-fixture");
        if let Some(offer) = offer {
            request = request.header(header::ACCEPT_ENCODING, offer);
        }
        let response = router
            .clone()
            .oneshot(request.body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let headers = response.headers();
        let (expected, etag) = if gzip {
            (ROOT_GZIP, GZIP_ETAG)
        } else {
            (ROOT.as_bytes(), IDENTITY_ETAG)
        };
        assert_eq!(
            headers
                .get(header::CONTENT_ENCODING)
                .map(|v| v.to_str().unwrap()),
            gzip.then_some("gzip")
        );
        assert_eq!(headers[header::CONTENT_TYPE], "application/json");
        assert_eq!(
            headers[header::CONTENT_LENGTH]
                .to_str()
                .unwrap()
                .parse::<usize>()
                .unwrap(),
            expected.len()
        );
        assert_eq!(headers[header::CACHE_CONTROL], CACHE);
        assert_eq!(headers[header::ETAG], etag);
        let vary: Vec<_> = headers
            .get_all(header::VARY)
            .iter()
            .map(|v| v.to_str().unwrap())
            .collect();
        assert_eq!(vary, ["Origin", "Accept-Encoding"]);
        let mut timing = headers["server-timing"].to_str().unwrap().split(", ");
        let upstream = timing
            .next()
            .unwrap()
            .strip_prefix("earth-upstream;dur=")
            .unwrap();
        assert!(upstream.parse::<u128>().is_ok());
        if opening {
            let ledger = timing
                .next()
                .unwrap()
                .strip_prefix("earth-ledger;dur=")
                .unwrap();
            assert!(ledger.parse::<u128>().is_ok());
        }
        assert!(timing.next().is_none());
        assert_eq!(
            to_bytes(response.into_body(), 1024).await.unwrap().as_ref(),
            expected
        );
    }

    let seen = asked.lock().unwrap();
    assert_eq!(seen.len(), cases.len());
    let agent = concat!("veoveo-mcp-earth/", env!("CARGO_PKG_VERSION"), " (gzip)");
    for (request, (offer, _)) in seen.iter().zip(cases) {
        assert_eq!(request.agent.as_deref(), Some(agent));
        assert_eq!(request.encoding.as_deref(), offer);
    }
    assert_eq!(recorded.0.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn without_the_provider_the_forwarder_answers_503() {
    tokio::time::timeout(Duration::from_secs(60), async {
        let _ = veoveo_hub_sdk::tls::install();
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
