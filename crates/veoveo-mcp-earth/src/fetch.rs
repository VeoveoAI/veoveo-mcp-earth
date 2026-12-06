//! An edit's `fetch(url)`: a GET of any `http` or `https` URL, its body as text. A URL on
//! the installation's Hub is sent with the caller's Hub token, which the SDK exchanges for the
//! person's forwarded token, and its redirects are not followed, so the token reaches the Hub
//! alone; [`AsPerson`] is that rule, which the models follow too. What Earth's sandbox may
//! reach is the installation's network policy, which OpenShell enforces: Earth refuses no URL
//! of its own, and whatever answers, a refusal among them, comes back to the script.
use std::time::Duration;

use url::Url;
use veoveo_hub_sdk::{
    HubInternalIdentity,
    hosting::{ForwardedBearer, ServerCalls},
};

/// The longest a fetch waits for its answer.
const TIMEOUT: Duration = Duration::from_secs(30);
/// How much of a failed answer's body the error quotes.
const QUOTED: usize = 300;

/// `url` parsed, when it is an `http` or `https` URL.
fn checked(url: &str) -> Result<Url, String> {
    let parsed = Url::parse(url).map_err(|error| format!("`{url}` is not a URL: {error}"))?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return Err(format!("fetch takes an http or https URL, not `{url}`"));
    }
    Ok(parsed)
}

/// Reading a URL as the person who asks: a URL on the installation's Hub goes with the
/// person's Hub token, and any other with none.
#[derive(Clone)]
pub struct AsPerson {
    hub: Url,
    /// Absent when the server runs without the Hub's token exchange, as locally.
    calls: Option<ServerCalls>,
}

/// Why a URL on the Hub has no token to go with.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NoToken {
    /// This instance exchanges no tokens, or the request came without a forwarded token.
    Absent,
    /// The Hub gave none.
    Refused,
}

impl AsPerson {
    /// Reading as the person on the installation whose Hub is at `hub`.
    pub fn new(hub: Url, calls: Option<ServerCalls>) -> Self {
        Self { hub, calls }
    }

    /// Whether `url` is on the installation's Hub: its scheme, host and port.
    pub fn on_hub(&self, url: &Url) -> bool {
        url.scheme() == self.hub.scheme()
            && url.host_str() == self.hub.host_str()
            && url.port_or_known_default() == self.hub.port_or_known_default()
    }

    /// The bearer a GET of `url` goes with: the Hub token the SDK exchanges for the person's
    /// forwarded token when `url` is on the Hub, and none otherwise. A request with a token
    /// must not follow redirects, so the token reaches the Hub alone.
    pub async fn token(
        &self,
        url: &Url,
        identity: &HubInternalIdentity,
        bearer: Option<&ForwardedBearer>,
    ) -> Result<Option<String>, NoToken> {
        if !self.on_hub(url) {
            return Ok(None);
        }
        let (Some(calls), Some(bearer)) = (&self.calls, bearer) else {
            return Err(NoToken::Absent);
        };
        match calls.for_request(identity, bearer) {
            Ok(client) => client.hub_bearer().await,
            Err(error) => Err(error),
        }
        .map(|token| Some(token.expose().to_owned()))
        .map_err(|error| {
            tracing::warn!(%error, "no Hub token for a read as the person");
            NoToken::Refused
        })
    }
}

/// GETs URLs for edits.
#[derive(Clone)]
pub struct Fetcher {
    person: AsPerson,
    http: reqwest::Client,
    /// For the Hub's own URLs: no redirect, so the caller's token goes nowhere else.
    hub_http: reqwest::Client,
}

impl Fetcher {
    /// A fetcher for an installation whose Hub is at `hub`.
    pub fn new(hub: Url, calls: Option<ServerCalls>) -> anyhow::Result<Self> {
        let http = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(10))
            .timeout(TIMEOUT)
            .build()?;
        let hub_http = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(10))
            .timeout(TIMEOUT)
            .redirect(reqwest::redirect::Policy::none())
            .build()?;
        Ok(Self {
            person: AsPerson::new(hub, calls),
            http,
            hub_http,
        })
    }

    /// The body of a GET of `url` as text, at most `limit` bytes, as the person whose
    /// identity and forwarded token came with the tool call.
    pub async fn text(
        &self,
        identity: &HubInternalIdentity,
        bearer: Option<&ForwardedBearer>,
        url: &str,
        limit: usize,
    ) -> Result<String, String> {
        let parsed = checked(url)?;
        let token =
            self.person.token(&parsed, identity, bearer).await.map_err(
                |missing| match missing {
                    NoToken::Absent => {
                        format!("`{url}` is on the Hub, and this instance has no Hub token for you")
                    }
                    NoToken::Refused => format!("the Hub gave no token to fetch `{url}` as you"),
                },
            )?;
        self.get(parsed, token.as_deref(), limit).await
    }

    /// GET `url`, with `token` as its bearer when it is the Hub's.
    async fn get(&self, url: Url, token: Option<&str>, limit: usize) -> Result<String, String> {
        let shown = url.to_string();
        let host = url.host_str().unwrap_or_default().to_owned();
        let request = match token {
            Some(token) => self.hub_http.get(url).bearer_auth(token),
            None => self.http.get(url),
        };
        let mut answer = request.send().await.map_err(|error| {
            let error = error.without_url();
            tracing::info!(%host, %error, "an edit's fetch did not reach its host");
            format!("`{shown}` could not be reached: {error}")
        })?;
        let status = answer.status();
        let mut body = Vec::new();
        while let Some(chunk) = answer
            .chunk()
            .await
            .map_err(|error| format!("`{shown}`'s answer broke off: {}", error.without_url()))?
        {
            if body.len() + chunk.len() > limit {
                return Err(format!(
                    "`{shown}` is longer than the {limit} bytes left to read"
                ));
            }
            body.extend_from_slice(&chunk);
        }
        if !status.is_success() {
            let quoted: String = String::from_utf8_lossy(&body)
                .chars()
                .take(QUOTED)
                .collect();
            return Err(format!("`{shown}` answered {status}: {}", quoted.trim()));
        }
        String::from_utf8(body).map_err(|_| format!("`{shown}` is not UTF-8 text"))
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use axum::{
        Router,
        http::{HeaderMap, StatusCode, header},
        response::{IntoResponse, Redirect},
        routing::get,
    };

    use super::*;

    /// A local server: `/text`, `/missing`, `/long`, `/moved` (to `/text`) and `/away`, a
    /// redirect to `elsewhere`; it keeps every Authorization it is sent.
    async fn serve(elsewhere: Option<String>) -> (Url, Arc<Mutex<Vec<String>>>) {
        // Each test may run in its own process, which installs the crypto provider the
        // server's startup otherwise does.
        let _ = rustls::crypto::ring::default_provider().install_default();
        let seen: Arc<Mutex<Vec<String>>> = Arc::default();
        let kept = seen.clone();
        let away = elsewhere.unwrap_or_else(|| "http://127.0.0.1:9/".to_owned());
        let app = Router::new()
            .route(
                "/text",
                get(move |headers: HeaderMap| {
                    let kept = kept.clone();
                    async move {
                        if let Some(auth) = headers.get(header::AUTHORIZATION) {
                            kept.lock().unwrap().push(auth.to_str().unwrap().to_owned());
                        }
                        r#"{"type":"FeatureCollection","features":[]}"#
                    }
                }),
            )
            .route(
                "/missing",
                get(|| async { (StatusCode::FORBIDDEN, "denied by policy: host not allowed") }),
            )
            .route("/long", get(|| async { "x".repeat(2_000) }))
            .route("/moved", get(|| async { Redirect::temporary("/text") }))
            .route(
                "/away",
                get(move || {
                    let away = away.clone();
                    async move { Redirect::temporary(&away).into_response() }
                }),
            );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        (Url::parse(&format!("http://{address}/")).unwrap(), seen)
    }

    #[test]
    fn only_http_and_https_urls_are_fetched() {
        assert!(checked("https://example.org/a.geojson").is_ok());
        assert!(checked("http://example.org/a.geojson").is_ok());
        assert!(
            checked("file:///etc/passwd")
                .unwrap_err()
                .contains("http or https")
        );
        assert!(checked("not a url").unwrap_err().contains("not a URL"));
    }

    #[tokio::test]
    async fn any_url_is_fetched_and_what_answers_comes_back() {
        let (site, _) = serve(None).await;
        let fetcher = Fetcher::new(Url::parse("https://hub.example/").unwrap(), None).unwrap();
        let get = |path: &str, limit| fetcher.get(site.join(path).unwrap(), None, limit);
        assert!(
            get("text", 1_000)
                .await
                .unwrap()
                .contains("FeatureCollection")
        );
        assert!(
            get("moved", 1_000)
                .await
                .unwrap()
                .contains("FeatureCollection"),
            "redirects followed"
        );
        let refused = get("missing", 1_000).await.unwrap_err();
        assert!(
            refused.contains("403") && refused.contains("denied by policy"),
            "{refused}"
        );
        let long = get("long", 1_000).await.unwrap_err();
        assert!(long.contains("1000 bytes"), "{long}");
        let unreachable = fetcher
            .get(Url::parse("http://127.0.0.1:9/").unwrap(), None, 1_000)
            .await
            .unwrap_err();
        assert!(
            unreachable.contains("could not be reached"),
            "{unreachable}"
        );
    }

    #[tokio::test]
    async fn only_the_hub_gets_the_token_and_its_redirects_are_not_followed() {
        let (elsewhere, elsewhere_saw) = serve(None).await;
        let (hub, hub_saw) = serve(Some(elsewhere.join("text").unwrap().to_string())).await;
        let fetcher = Fetcher::new(hub.clone(), None).unwrap();
        let person = &fetcher.person;
        assert!(person.on_hub(&hub.join("files/a.geojson").unwrap()));
        assert!(!person.on_hub(&elsewhere.join("text").unwrap()));
        assert!(!person.on_hub(&Url::parse(&hub.as_str().replace("http://", "https://")).unwrap()));
        let body = fetcher
            .get(hub.join("text").unwrap(), Some("hub-token"), 1_000)
            .await
            .unwrap();
        assert!(body.contains("FeatureCollection"));
        assert_eq!(hub_saw.lock().unwrap().as_slice(), ["Bearer hub-token"]);
        // The Hub's redirect elsewhere is not followed, so the token stays with the Hub.
        let redirected = fetcher
            .get(hub.join("away").unwrap(), Some("hub-token"), 1_000)
            .await
            .unwrap_err();
        assert!(redirected.contains("307"), "{redirected}");
        assert!(elsewhere_saw.lock().unwrap().is_empty());
        // Anything else is fetched without one.
        fetcher
            .get(elsewhere.join("text").unwrap(), None, 1_000)
            .await
            .unwrap();
        assert!(elsewhere_saw.lock().unwrap().is_empty());
    }
}
