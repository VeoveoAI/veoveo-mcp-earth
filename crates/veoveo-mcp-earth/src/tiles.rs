//! The Map Tiles forwarder: `GET /tiles/v1/3dtiles/{path}` on the app origin goes to
//! Google with the installation's key added. The key the process holds is OpenShell's
//! placeholder, which the proxy replaces on the way out at the one endpoint the provider
//! profile binds, so the real key never enters the sandbox. A request that opens a
//! session, one without `session`, is billed by Google; the server records it for the
//! person before forwarding it.
use std::{sync::Arc, time::Duration};

use axum::{
    Extension, Router,
    body::Body,
    extract::{Path, RawQuery, State},
    http::{HeaderMap, HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
    routing::get,
};
use futures::{TryStreamExt as _, future::BoxFuture};
use url::{Url, form_urlencoded};
use veoveo_hub_sdk::HubInternalIdentity;
use veoveo_usage::{
    ChargePeriod, Quantity, ServiceCategory, UsageActor, UsageDraft, UsageKind,
    UsageKindDeclaration, UsagePhase, UsageSourceId, UsageStore, UsageUnit,
};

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
const ANSWER_HEADERS: [header::HeaderName; 5] = [
    header::CONTENT_TYPE,
    header::CONTENT_LENGTH,
    header::CONTENT_ENCODING,
    header::CACHE_CONTROL,
    header::ETAG,
];

/// The server's usage kinds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EarthUsage {
    /// A Map Tiles root request that opens a session, which Google bills.
    MapTilesSession,
}

impl EarthUsage {
    pub const ALL: [Self; 1] = [Self::MapTilesSession];

    pub fn kind(self) -> UsageKind {
        match self {
            Self::MapTilesSession => {
                UsageKind::parse("earth.map_tiles_session").expect("Earth's usage kind")
            }
        }
    }

    pub fn declaration(self) -> UsageKindDeclaration {
        UsageKindDeclaration {
            kind: self.kind(),
            service_category: ServiceCategory::Other,
            unit: UsageUnit::requests(),
            monetary: false,
        }
    }
}

/// Where the forwarder records the sessions it opens.
pub trait SessionLedger: Send + Sync + 'static {
    fn record(&self, actor: UsageActor) -> BoxFuture<'_, Result<(), String>>;
}

/// The usage ledger through the server's own database login.
#[derive(Clone)]
pub struct LedgerSessions(pub UsageStore);

impl SessionLedger for LedgerSessions {
    fn record(&self, actor: UsageActor) -> BoxFuture<'_, Result<(), String>> {
        Box::pin(async move {
            let source = UsageSourceId::parse(format!("earth:session:{}", uuid::Uuid::now_v7()))
                .map_err(|error| error.to_string())?;
            let draft = UsageDraft::builder(
                EarthUsage::MapTilesSession.kind(),
                UsagePhase::Actual,
                actor,
                Quantity::whole(1),
                source,
                ChargePeriod::at(chrono::Utc::now()),
            )
            .build()
            .map_err(|error| error.to_string())?;
            self.0
                .append_as_server(&[draft])
                .await
                .map(|_| ())
                .map_err(|error| error.to_string())
        })
    }
}

/// The forwarder's state: the HTTP client, Google's origin, the key's placeholder when
/// the provider is attached, and the ledger.
#[derive(Clone)]
pub struct Forwarder {
    http: reqwest::Client,
    upstream: Url,
    key: Option<String>,
    ledger: Arc<dyn SessionLedger>,
}

impl Forwarder {
    /// `key` is the placeholder in `GOOGLE_MAPS_API_KEY`, absent when the provider is not
    /// attached.
    pub fn new(
        upstream: Url,
        key: Option<String>,
        ledger: Arc<dyn SessionLedger>,
    ) -> anyhow::Result<Self> {
        let http = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(10))
            .read_timeout(Duration::from_secs(60))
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
    if opens_session(query.as_deref()) {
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
        if let Err(error) = forwarder.ledger.record(actor).await {
            tracing::error!(%error, "recording a Map Tiles session failed");
            return problem(
                StatusCode::SERVICE_UNAVAILABLE,
                "The session could not be recorded",
                "The server records every Map Tiles session before opening it, and the usage ledger refused this one.",
            );
        }
        // The path alone: the query holds the key's placeholder and the session.
        tracing::info!(path = %path, "opening a Map Tiles session");
    }
    let mut upstream = forwarder.http.get(url);
    if let Some(encoding) = request_headers.get(header::ACCEPT_ENCODING) {
        upstream = upstream.header(header::ACCEPT_ENCODING, encoding);
    }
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
    let status = answer.status();
    if !status.is_success() {
        tracing::warn!(path = %path, status = status.as_u16(), "Map Tiles answered with an error");
    }
    let mut response = Response::builder().status(status);
    for name in ANSWER_HEADERS {
        if let Some(value) = answer.headers().get(&name) {
            response = response.header(name, value.clone());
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
    impl SessionLedger for NoLedger {
        fn record(&self, _: UsageActor) -> BoxFuture<'_, Result<(), String>> {
            Box::pin(async { Ok(()) })
        }
    }

    fn forwarder() -> Forwarder {
        let _ = rustls::crypto::ring::default_provider().install_default();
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

    #[test]
    fn the_usage_kind_is_the_servers_own() {
        for usage in EarthUsage::ALL {
            let declaration = usage.declaration();
            assert_eq!(declaration.kind.owner(), crate::server().as_str());
            assert!(!declaration.monetary);
        }
    }
}
