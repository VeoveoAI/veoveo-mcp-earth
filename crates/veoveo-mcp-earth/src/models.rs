//! Models: `GET /models/{url}/model.glb` on the app origin reads a model from its URL as the
//! person whose forwarded token came with the request, by the rule an edit's `fetch` follows
//! ([`AsPerson`]): a URL on the installation's Hub with their Hub token and no redirects, any
//! other URL without a token. A model's URL is therefore the same for everyone who sees the
//! scene, and each page reads it as its own person. The route streams the file and keeps
//! nothing; whatever the file is, the origin that holds the person's session serves it as a
//! glTF binary a browser will not run.
use std::time::Duration;

use axum::{
    Extension, Router,
    body::Body,
    extract::{Path, State},
    http::{HeaderMap, HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
    routing::get,
};
use earth_scene::Model;
use url::Url;
use veoveo_hub_sdk::{
    HubInternalIdentity,
    hosting::{ForwardedBearer, ServerCalls},
};

use crate::fetch::{AsPerson, NoToken};

/// The media type of a glTF binary file (RFC 6838 registration of glTF 2.0).
const GLTF_BINARY: &str = "model/gltf-binary";
/// The longest a model's host may take to accept the connection.
const CONNECT: Duration = Duration::from_secs(10);
/// The longest a model's host may leave the answer waiting between two reads.
const READ: Duration = Duration::from_secs(30);

/// Models read from their URLs, as each request's person.
#[derive(Clone)]
pub struct Models {
    person: AsPerson,
    http: reqwest::Client,
    /// For the Hub's own URLs: no redirect, so the person's token goes nowhere else.
    hub_http: reqwest::Client,
}

impl Models {
    /// Models on the installation whose Hub is at `hub`; `calls` is absent when the server
    /// runs without the Hub's token exchange, as locally, where a model on the Hub answers
    /// 503 and any other is read as usual.
    pub fn new(hub: Url, calls: Option<ServerCalls>) -> anyhow::Result<Self> {
        let http = reqwest::Client::builder()
            .connect_timeout(CONNECT)
            .read_timeout(READ)
            .build()?;
        let hub_http = reqwest::Client::builder()
            .connect_timeout(CONNECT)
            .read_timeout(READ)
            .redirect(reqwest::redirect::Policy::none())
            .build()?;
        Ok(Self {
            person: AsPerson::new(hub, calls),
            http,
            hub_http,
        })
    }

    /// The router of `GET /models/{url}/model.glb`.
    pub fn router(self) -> Router {
        Router::new()
            .route("/models/{url}/model.glb", get(read))
            .with_state(self)
    }
}

fn refused(status: StatusCode, detail: &str) -> Response {
    let body = serde_json::json!({
        "type": "about:blank",
        "title": status.canonical_reason().unwrap_or("Error"),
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

async fn read(
    State(models): State<Models>,
    Path(segment): Path<String>,
    identity: Option<Extension<HubInternalIdentity>>,
    bearer: Option<Extension<ForwardedBearer>>,
    headers: HeaderMap,
) -> Response {
    let Some(Extension(identity)) = identity else {
        return refused(
            StatusCode::UNAUTHORIZED,
            "A model is read as the person who asks.",
        );
    };
    let Some(url) = Model::from_origin_segment(&segment)
        .ok()
        .and_then(|model| Url::parse(model.url()).ok())
    else {
        return refused(StatusCode::NOT_FOUND, "The path names no model's URL.");
    };
    let bearer = bearer.map(|Extension(bearer)| bearer);
    let token = match models.person.token(&url, &identity, bearer.as_ref()).await {
        Ok(token) => token,
        Err(NoToken::Absent) => {
            return refused(
                StatusCode::SERVICE_UNAVAILABLE,
                "The model is on the Hub, and this instance has no Hub token for you.",
            );
        }
        Err(NoToken::Refused) => {
            return refused(
                StatusCode::BAD_GATEWAY,
                "The Hub gave no token to read the model as you.",
            );
        }
    };
    let host = url.host_str().unwrap_or_default().to_owned();
    let mut request = match &token {
        Some(token) => models.hub_http.get(url).bearer_auth(token),
        None => models.http.get(url),
    };
    if let Some(tag) = headers.get(header::IF_NONE_MATCH) {
        request = request.header(header::IF_NONE_MATCH, tag);
    }
    let answer = match request.send().await {
        Ok(answer) => answer,
        Err(error) => {
            tracing::info!(%host, error = %error.without_url(), "a model's host did not answer");
            return refused(StatusCode::BAD_GATEWAY, "The model's host did not answer.");
        }
    };
    let status = answer.status();
    let tag = answer.headers().get(header::ETAG).cloned();
    if status == StatusCode::NOT_MODIFIED {
        let mut response = StatusCode::NOT_MODIFIED.into_response();
        if let Some(tag) = tag {
            response.headers_mut().insert(header::ETAG, tag);
        }
        return response;
    }
    if status.is_client_error() {
        // A refusal, such as a missing file or one the person may not read, keeps its status.
        return refused(status, &format!("The model's source answered {status}."));
    }
    if !status.is_success() {
        // A failure or a redirect the Hub's token does not follow: the model cannot be read.
        tracing::info!(%host, %status, "a model's source did not answer with the model");
        return refused(
            StatusCode::BAD_GATEWAY,
            &format!("The model's source answered {status}."),
        );
    }
    let length = answer.headers().get(header::CONTENT_LENGTH).cloned();
    let mut response = Body::from_stream(answer.bytes_stream()).into_response();
    let headers = response.headers_mut();
    headers.insert(header::CONTENT_TYPE, HeaderValue::from_static(GLTF_BINARY));
    headers.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("private, no-cache"),
    );
    headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    headers.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static("sandbox"),
    );
    if let Some(tag) = tag {
        headers.insert(header::ETAG, tag);
    }
    if let Some(length) = length {
        headers.insert(header::CONTENT_LENGTH, length);
    }
    response
}
