//! The Map Tiles forwarder: `GET /tiles/v1/3dtiles/{path}` on the app origin goes to
//! Google with the installation's key added. The key the process holds is OpenShell's
//! placeholder, which the proxy replaces on the way out at the one endpoint the provider
//! profile binds, so the real key never enters the sandbox. A request that opens a
//! session, one without `session`, is billed by Google; the server records it for the
//! person before forwarding it.
use std::{
    sync::Arc,
    time::{Duration, Instant},
};

use axum::{
    Extension, Router,
    body::Body,
    extract::{Path, RawQuery, State},
    http::{HeaderMap, HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
    routing::get,
};
use futures::TryStreamExt as _;
use url::{Url, form_urlencoded};
use veoveo_hub_sdk::HubInternalIdentity;
use veoveo_usage::UsageActor;

use crate::usage::{EarthUsage, UsageRecorder};

/// Where Google serves the tiles.
pub const GOOGLE_TILES: &str = "https://tile.googleapis.com";
/// The installation's provider profile that holds the key.
pub const PROVIDER: &str = "vv-factory-map-tiles";
/// The only paths the forwarder takes, under its mount.
const TILES_PATH: &str = "v1/3dtiles/";
/// The query parameter Google reads the key from.
const KEY: &str = "key";
/// The query parameter that keeps a request inside a session.
const SESSION: &str = "session";
/// The headers of Google's answer the browser gets back.
const ANSWER_HEADERS: [header::HeaderName; 6] = [
    header::CONTENT_TYPE,
    header::CONTENT_LENGTH,
    header::CONTENT_ENCODING,
    header::CACHE_CONTROL,
    header::VARY,
    header::ETAG,
];

/// The forwarder's state: the HTTP client, Google's origin, the key's placeholder when
/// the provider is attached, and the ledger.
#[derive(Clone)]
pub struct Forwarder {
    http: reqwest::Client,
    upstream: Url,
    key: Option<String>,
    ledger: Arc<dyn UsageRecorder>,
}

impl Forwarder {
    /// `key` is the placeholder in `GOOGLE_MAPS_API_KEY`, absent when the provider is not
    /// attached.
    pub fn new(
        upstream: Url,
        key: Option<String>,
        ledger: Arc<dyn UsageRecorder>,
    ) -> anyhow::Result<Self> {
        let http = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(10))
            .read_timeout(Duration::from_secs(60))
            .user_agent(concat!(
                env!("CARGO_PKG_NAME"),
                "/",
                env!("CARGO_PKG_VERSION"),
                " (gzip)"
            ))
            // Preserve the upstream representation if another dependency enables decoding.
            .no_gzip()
            .no_brotli()
            .no_deflate()
            .no_zstd()
            .build()?;
        Ok(Self {
            http,
            upstream,
            key: key.filter(|key| !key.is_empty()),
            ledger,
        })
    }

    /// The router of `/tiles/{*path}`.
    pub fn router(self) -> Router {
        Router::new()
            .route("/tiles/{*path}", get(forward))
            .with_state(self)
    }

    /// Google's URL for a request's path and query: the path only under `v1/3dtiles/`,
    /// the browser's `key` dropped and the placeholder added. `None` refuses the path.
    fn upstream_url(&self, path: &str, query: Option<&str>, key: &str) -> Option<Url> {
        let rest = path.strip_prefix(TILES_PATH)?;
        if !admissible(rest) {
            return None;
        }
        let mut url = self.upstream.join(&format!("/{TILES_PATH}{rest}")).ok()?;
        let mut pairs = form_urlencoded::Serializer::new(String::new());
        for (name, value) in form_urlencoded::parse(query.unwrap_or_default().as_bytes()) {
            if name != KEY {
                pairs.append_pair(&name, &value);
            }
        }
        pairs.append_pair(KEY, key);
        url.set_query(Some(&pairs.finish()));
        Some(url)
    }
}

/// Whether the path after `v1/3dtiles/` is one of nonempty segments of URL-safe
/// characters, none `.` or `..`, as Google's are.
fn admissible(rest: &str) -> bool {
    !rest.is_empty()
        && rest.split('/').all(|segment| {
            !segment.is_empty()
                && segment != "."
                && segment != ".."
                && segment
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || b"-._~=".contains(&byte))
        })
}

/// Whether a request opens a session: it carries no nonempty `session`.
pub fn opens_session(query: Option<&str>) -> bool {
    !form_urlencoded::parse(query.unwrap_or_default().as_bytes())
        .any(|(name, value)| name == SESSION && !value.is_empty())
}

async fn forward(
    State(forwarder): State<Forwarder>,
    Path(path): Path<String>,
    RawQuery(query): RawQuery,
    identity: Option<Extension<HubInternalIdentity>>,
    request_headers: HeaderMap,
) -> Response {
    let Some(key) = forwarder.key.as_deref() else {
        return problem(
            StatusCode::SERVICE_UNAVAILABLE,
            "The Map Tiles provider is not attached",
            &format!(
                "This instance has no GOOGLE_MAPS_API_KEY: the installation's provider {PROVIDER} is not attached to it."
            ),
        );
    };
    let Some(url) = forwarder.upstream_url(&path, query.as_deref(), key) else {
        return problem(
            StatusCode::NOT_FOUND,
            "Not a Map Tiles path",
            "The forwarder takes only /tiles/v1/3dtiles/….",
        );
    };
    let ledger_ms = if opens_session(query.as_deref()) {
        let Some(Extension(identity)) = identity else {
            return problem(
                StatusCode::UNAUTHORIZED,
                "No forwarded identity",
                "A session's opening request is recorded for the person who makes it.",
            );
        };
        let actor = UsageActor {
            tenant: identity.authority.tenant.clone(),
            principal: identity.actor.id.clone(),
        };
        let started = Instant::now();
        if let Err(error) = forwarder
            .ledger
            .record(EarthUsage::MapTilesSession, actor)
            .await
        {
            tracing::error!(%error, "recording a Map Tiles session failed");
            return problem(
                StatusCode::SERVICE_UNAVAILABLE,
                "The session could not be recorded",
                "The server records every Map Tiles session before opening it, and the usage ledger refused this one.",
            );
        }
        // The path alone: the query holds the key's placeholder and the session.
        let elapsed = started.elapsed().as_millis();
        tracing::info!(path = %path, "opening a Map Tiles session");
        Some(elapsed)
    } else {
        None
    };
    let mut upstream = forwarder.http.get(url);
    if let Some(encoding) = request_headers.get(header::ACCEPT_ENCODING) {
        upstream = upstream.header(header::ACCEPT_ENCODING, encoding);
    }
    let started = Instant::now();
    let answer = match upstream.send().await {
        Ok(answer) => answer,
        Err(error) => {
            tracing::warn!(error = %error.without_url(), "Map Tiles request failed");
            return problem(
                StatusCode::BAD_GATEWAY,
                "Map Tiles did not answer",
                "The request to tile.googleapis.com failed before an answer arrived.",
            );
        }
    };
    let upstream_ms = started.elapsed().as_millis();
    let status = answer.status();
    if !status.is_success() {
        tracing::warn!(path = %path, status = status.as_u16(), "Map Tiles answered with an error");
    }
    let timing = match ledger_ms {
        Some(ledger_ms) => {
            format!("earth-upstream;dur={upstream_ms}, earth-ledger;dur={ledger_ms}")
        }
        None => format!("earth-upstream;dur={upstream_ms}"),
    };
    let mut response = Response::builder()
        .status(status)
        .header("server-timing", timing);
    for name in ANSWER_HEADERS {
        for value in answer.headers().get_all(&name) {
            response = response.header(&name, value.clone());
        }
    }
    let body = Body::from_stream(answer.bytes_stream().map_err(std::io::Error::other));
    response
        .body(body)
        .unwrap_or_else(|_| StatusCode::BAD_GATEWAY.into_response())
}

fn problem(status: StatusCode, title: &str, detail: &str) -> Response {
    let body = serde_json::json!({
        "type": "about:blank",
        "title": title,
        "status": status.as_u16(),
        "detail": detail,
    });
    (
        status,
        [(
            header::CONTENT_TYPE,
            HeaderValue::from_static("application/problem+json"),
        )],
        body.to_string(),
    )
        .into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    struct NoLedger;
    impl UsageRecorder for NoLedger {
        fn record(
            &self,
            _: EarthUsage,
            _: UsageActor,
        ) -> futures::future::BoxFuture<'_, Result<(), String>> {
            Box::pin(async { Ok(()) })
        }
    }

    fn forwarder() -> Forwarder {
        let _ = veoveo_hub_sdk::tls::install();
        Forwarder::new(
            Url::parse(GOOGLE_TILES).unwrap(),
            Some("PLACEHOLDER".to_owned()),
            Arc::new(NoLedger),
        )
        .unwrap()
    }

    #[test]
    fn the_upstream_url_keeps_the_path_and_session_and_replaces_the_key() {
        let forwarder = forwarder();
        let url = forwarder
            .upstream_url("v1/3dtiles/root.json", None, "PLACEHOLDER")
            .unwrap();
        assert_eq!(
            url.as_str(),
            "https://tile.googleapis.com/v1/3dtiles/root.json?key=PLACEHOLDER"
        );
        let url = forwarder
            .upstream_url(
                "v1/3dtiles/datasets/CgA/files/UlRP-VEYu_x=.glb",
                Some("session=S-1&key=FROM_BROWSER"),
                "PLACEHOLDER",
            )
            .unwrap();
        assert_eq!(
            url.as_str(),
            "https://tile.googleapis.com/v1/3dtiles/datasets/CgA/files/UlRP-VEYu_x=.glb?session=S-1&key=PLACEHOLDER"
        );
    }

    #[test]
    fn other_paths_are_refused() {
        let forwarder = forwarder();
        for path in [
            "v1/2dtiles/root.json",
            "v1/3dtiles/",
            "v1/3dtiles/../2dtiles/x",
            "v1/3dtiles/a//b",
            "v1/3dtiles/a/./b",
            "v1/3dtiles/a%2Fb",
            "v1/3dtiles/a\\b",
            "v1/3dtiles/a?b",
            "elsewhere",
        ] {
            assert!(forwarder.upstream_url(path, None, "K").is_none(), "{path}");
        }
    }

    #[test]
    fn only_a_request_without_a_session_opens_one() {
        assert!(opens_session(None));
        assert!(opens_session(Some("")));
        assert!(opens_session(Some("session=")));
        assert!(opens_session(Some("key=K")));
        assert!(!opens_session(Some("session=S")));
        assert!(!opens_session(Some("a=1&session=S&key=K")));
    }
}
