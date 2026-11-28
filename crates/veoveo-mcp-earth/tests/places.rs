//! The place search behind the SDK's authentication, against a local stand-in for Google's
//! Geocoding API: `find_place` and the page's `GET /places`, what reaches Google, what comes
//! back, and that each search is recorded before it is sent. The test user is `user-1` of
//! `tenant-a`.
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
use serde_json::{Value, json};
use veoveo_hub_sdk::hosting::{
    Hosted,
    testing::{self, TestHub},
};
use veoveo_mcp_earth::{
    contract::EarthPermission,
    mcp::EarthMcp,
    places::Geocoder,
    usage::{EarthUsage, UsageRecorder},
};
use veoveo_usage::UsageActor;

/// Google's answer for the Eiffel Tower, trimmed to what the search reads and a little more.
const TOWER: &str = r#"{"status":"OK","results":[{"formatted_address":"Av. Gustave Eiffel, 75007 Paris, France","types":["tourist_attraction"],"geometry":{"location":{"lat":48.8583701,"lng":2.2944813},"location_type":"ROOFTOP","viewport":{"northeast":{"lat":48.8593818,"lng":2.2963146},"southwest":{"lat":48.8566838,"lng":2.2934008}}}}]}"#;

/// The searches recorded, in memory; `refuse` makes the ledger refuse them.
#[derive(Default)]
struct Recorded {
    searches: Mutex<Vec<(EarthUsage, UsageActor)>>,
    refuse: bool,
}
impl UsageRecorder for Recorded {
    fn record(&self, usage: EarthUsage, actor: UsageActor) -> BoxFuture<'_, Result<(), String>> {
        if self.refuse {
            return Box::pin(async { Err("refused".to_owned()) });
        }
        self.searches.lock().unwrap().push((usage, actor));
        Box::pin(async { Ok(()) })
    }
}

/// A stand-in for maps.googleapis.com: the tower for "Eiffel Tower", nothing for
/// "nowhere", a refusal for anything else; it keeps every path and query it was asked.
async fn google() -> (url::Url, Arc<Mutex<Vec<String>>>) {
    let asked = Arc::new(Mutex::new(Vec::new()));
    let seen = asked.clone();
    let router = Router::new().fallback(get(move |OriginalUri(uri): OriginalUri| {
        let seen = seen.clone();
        async move {
            seen.lock().unwrap().push(uri.to_string());
            let query = uri.query().unwrap_or_default();
            let body = if uri.path() != "/maps/api/geocode/json" {
                return StatusCode::NOT_FOUND.into_response();
            } else if query.contains("address=Eiffel+Tower") {
                TOWER.to_owned()
            } else if query.contains("address=nowhere") {
                r#"{"status":"ZERO_RESULTS","results":[]}"#.to_owned()
            } else {
                r#"{"status":"REQUEST_DENIED","error_message":"no","results":[]}"#.to_owned()
            };
            ([(header::CONTENT_TYPE, "application/json")], body).into_response()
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

fn hub(geocoder: Geocoder) -> TestHub {
    let app = veoveo_mcp_earth::mcp::app_document().unwrap();
    let domain = geocoder.clone();
    TestHub::new(
        testing::for_domain::<EarthMcp>()
            .handler(move || {
                Hosted::new(EarthMcp::new(app.clone(), None).with_geocoder(domain.clone()))
            })
            .authenticated_routes(geocoder.router())
            .build(),
    )
    .granting([EarthPermission::GlobeView.name()])
}

async fn search(hub: &TestHub, query: &str) -> (StatusCode, String) {
    let path = format!(
        "/places?q={}",
        url::form_urlencoded::byte_serialize(query.as_bytes()).collect::<String>()
    );
    hub.send(
        hub.request(&path)
            .header(header::AUTHORIZATION, format!("Bearer {}", hub.token()))
            .body(Body::empty())
            .unwrap(),
    )
    .await
}

#[tokio::test]
async fn find_place_asks_google_with_the_key_and_frames_what_it_finds() {
    tokio::time::timeout(Duration::from_secs(60), async {
        let _ = rustls::crypto::ring::default_provider().install_default();
        let (upstream, asked) = google().await;
        let recorded = Arc::new(Recorded::default());
        let geocoder =
            Geocoder::new(upstream, Some("PLACEHOLDER".to_owned()), recorded.clone()).unwrap();
        let hub = hub(geocoder);

        let found = hub
            .rpc(
                "tools/call",
                json!({"name": "find_place", "arguments": {"query": " Eiffel Tower "}}),
            )
            .await;
        let places = &found["result"]["structuredContent"]["places"];
        assert_eq!(places.as_array().map(Vec::len), Some(1), "{found}");
        let place = &places[0];
        assert_eq!(place["address"], "Av. Gustave Eiffel, 75007 Paris, France");
        assert_eq!(place["lat"], 48.8583701);
        assert_eq!(place["view"]["lat"], 48.8583701);
        assert!(place["view"].get("alt").is_none(), "{place}");
        let range = place["view"]["range"].as_f64().unwrap();
        assert!(
            (540.0..560.0).contains(&range),
            "1.5 × a 368 m diagonal: {range}"
        );
        assert_eq!(place["view"]["pitch"], -45.0);
        assert_eq!(
            *asked.lock().unwrap(),
            ["/maps/api/geocode/json?address=Eiffel+Tower&key=PLACEHOLDER"]
        );
        {
            let searches = recorded.searches.lock().unwrap();
            assert_eq!(searches.len(), 1);
            assert_eq!(searches[0].0, EarthUsage::GeocodingRequest);
            assert_eq!(searches[0].1.tenant.as_str(), "tenant-a");
            assert_eq!(
                searches[0].1.principal.as_str(),
                testing::principal().id.as_str()
            );
        }

        let (status, body) = search(&hub, "Eiffel Tower").await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let body: Value = serde_json::from_str(&body).unwrap();
        assert_eq!(body["places"][0]["address"], place["address"]);

        let (status, body) = search(&hub, "nowhere").await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(
            serde_json::from_str::<Value>(&body).unwrap(),
            json!({"places": []})
        );

        let (status, body) = search(&hub, "denied").await;
        assert_eq!(status, StatusCode::BAD_GATEWAY);
        assert!(body.contains("REQUEST_DENIED"), "{body}");
        assert!(!body.contains("PLACEHOLDER"), "{body}");

        let (status, _) = search(&hub, "   ").await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(
            asked.lock().unwrap().len(),
            4,
            "a refused query reaches nothing"
        );
        assert_eq!(
            recorded.searches.lock().unwrap().len(),
            4,
            "each sent search recorded"
        );

        let (status, _) = hub
            .send(
                hub.request("/places?q=Eiffel+Tower")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "no token, no search");
        assert_eq!(asked.lock().unwrap().len(), 4);
    })
    .await
    .expect("the test finished in time");
}

#[tokio::test]
async fn a_search_the_ledger_refuses_or_without_the_provider_is_not_sent() {
    tokio::time::timeout(Duration::from_secs(60), async {
        let _ = rustls::crypto::ring::default_provider().install_default();
        let (upstream, asked) = google().await;
        let refusing = Arc::new(Recorded {
            refuse: true,
            ..Recorded::default()
        });
        let hub_refusing =
            hub(Geocoder::new(upstream.clone(), Some("PLACEHOLDER".to_owned()), refusing).unwrap());
        let (status, body) = search(&hub_refusing, "Eiffel Tower").await;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{body}");

        let recorded = Arc::new(Recorded::default());
        let hub_bare = hub(Geocoder::new(upstream, None, recorded.clone()).unwrap());
        let (status, body) = search(&hub_bare, "Eiffel Tower").await;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
        assert!(body.contains("vv-factory-map-tiles"), "{body}");
        let refused = hub_bare
            .rpc(
                "tools/call",
                json!({"name": "find_place", "arguments": {"query": "Eiffel Tower"}}),
            )
            .await;
        assert_eq!(refused["result"]["isError"], true, "{refused}");

        assert!(asked.lock().unwrap().is_empty());
        assert!(recorded.searches.lock().unwrap().is_empty());
    })
    .await
    .expect("the test finished in time");
}
