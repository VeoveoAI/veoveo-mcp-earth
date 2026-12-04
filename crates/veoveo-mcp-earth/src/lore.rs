//! Models from Lore: `GET /lore/{repository}/{branch}/{path}` on the app origin reads a
//! `.glb` file through the Hub's files route as the person whose forwarded token came with
//! the request, so Lore's rules decide each read, as they decide the USD server's. An
//! edit's `lore()` reads a text file the same way, as the person who called `edit_scene`. The
//! route streams the file with Lore's `ETag` and keeps nothing. It serves no other
//! extension, so the origin that holds the person's session never serves a file a
//! browser could run.
use axum::{
    Extension, Router,
    body::Body,
    extract::{Path, State},
    http::{HeaderMap, HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
    routing::get,
};
use earth_scene::ModelRef;
use url::Url;
use veoveo_hub_sdk::{
    HubInternalIdentity, HubProfileId,
    hosting::{ForwardedBearer, ServerCalls},
};

/// The media type of a glTF binary file (RFC 6838 registration of glTF 2.0).
const GLTF_BINARY: &str = "model/gltf-binary";

/// The Hub's files route, called as each request's person.
#[derive(Clone)]
pub struct LoreFiles {
    hub: Url,
    http: reqwest::Client,
    /// Absent when the server runs without the Hub's token exchange, as in tests that
    /// need no model.
    calls: Option<ServerCalls>,
}

impl LoreFiles {
    /// The files route of the Hub at its issuer `hub`.
    pub fn new(hub: Url, calls: Option<ServerCalls>) -> anyhow::Result<Self> {
        let http = reqwest::Client::builder()
            .connect_timeout(std::time::Duration::from_secs(10))
            .build()?;
        Ok(Self { hub, http, calls })
    }

    /// The router of `GET /lore/{repository}/{branch}/{path}`.
    pub fn router(self) -> Router {
        Router::new()
            .route("/lore/{repository}/{branch}/{*path}", get(read))
            .with_state(self)
    }

    /// `GET /lore/{profile}/repositories/{id}/files/{branch}/{path}` on the Hub, each part
    /// one or more encoded segments.
    fn files_url(&self, profile: &HubProfileId, model: &ModelRef) -> Url {
        self.file_url(profile, &model.repository, &model.branch, &model.path)
    }

    fn file_url(&self, profile: &HubProfileId, repository: &str, branch: &str, path: &str) -> Url {
        let mut url = self.hub.clone();
        url.set_query(None);
        url.set_fragment(None);
        if let Ok(mut segments) = url.path_segments_mut() {
            segments.clear().extend([
                "lore",
                profile.as_str(),
                "repositories",
                repository,
                "files",
                branch,
            ]);
            segments.extend(path.split('/'));
        }
        url
    }

    /// A UTF-8 text file of `repository` on `branch` at `path`, read as the person whose
    /// identity and forwarded token came with a tool call, at most `limit` bytes.
    pub async fn read_text(
        &self,
        identity: &HubInternalIdentity,
        bearer: &ForwardedBearer,
        (repository, branch, path): (&str, &str, &str),
        limit: usize,
    ) -> Result<String, String> {
        let named = (1..=128).contains(&repository.len())
            && repository
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
            && (1..=255).contains(&branch.len())
            && !branch.chars().any(char::is_control)
            && (1..=1024).contains(&path.len())
            && !path.chars().any(char::is_control)
            && path
                .split('/')
                .all(|segment| !matches!(segment, "" | "." | "..") && !segment.contains('\\'));
        if !named {
            return Err(
                "a file is named by its repository's id, its branch and its path from the top"
                    .to_owned(),
            );
        }
        let calls = self
            .calls
            .as_ref()
            .ok_or("this instance reads nothing from Lore")?;
        let token = match calls.for_request(identity, bearer) {
            Ok(client) => client.hub_bearer().await,
            Err(error) => Err(error),
        }
        .map_err(|error| {
            tracing::warn!(%error, "no Hub token for an edit's file");
            "the Hub gave no token to read the file as you".to_owned()
        })?;
        let mut answer = self
            .http
            .get(self.file_url(&identity.profile, repository, branch, path))
            .bearer_auth(token.expose())
            .header(header::ACCEPT, "application/octet-stream")
            .send()
            .await
            .map_err(|error| {
                tracing::warn!(error = %error.without_url(), "the Hub's files route did not answer");
                "Lore could not be reached".to_owned()
            })?;
        let status = answer.status();
        if !status.is_success() {
            return Err(format!("Lore answered {status} for `{path}`"));
        }
        let mut body = Vec::new();
        while let Some(chunk) = answer
            .chunk()
            .await
            .map_err(|_| "the file's transfer broke off".to_owned())?
        {
            if body.len() + chunk.len() > limit {
                return Err(format!(
                    "`{path}` is longer than the {limit} bytes left to read"
                ));
            }
            body.extend_from_slice(&chunk);
        }
        String::from_utf8(body).map_err(|_| format!("`{path}` is not UTF-8 text"))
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
    State(lore): State<LoreFiles>,
    Path((repository, branch, path)): Path<(String, String, String)>,
    identity: Option<Extension<HubInternalIdentity>>,
    bearer: Option<Extension<ForwardedBearer>>,
    headers: HeaderMap,
) -> Response {
    let (Some(Extension(identity)), Some(Extension(bearer))) = (identity, bearer) else {
        return refused(
            StatusCode::UNAUTHORIZED,
            "A model is read as the person who asks.",
        );
    };
    let Ok(model) = ModelRef::new(repository, branch, path) else {
        return refused(
            StatusCode::NOT_FOUND,
            "The globe reads `.glb` models from Lore and no other file.",
        );
    };
    let Some(calls) = &lore.calls else {
        return refused(
            StatusCode::SERVICE_UNAVAILABLE,
            "This instance reads nothing from Lore.",
        );
    };
    let token = match calls.for_request(&identity, &bearer) {
        Ok(client) => client.hub_bearer().await,
        Err(error) => Err(error),
    };
    let token = match token {
        Ok(token) => token,
        Err(error) => {
            tracing::warn!(%error, "no Hub token for a model's reader");
            return refused(
                StatusCode::BAD_GATEWAY,
                "The Hub gave no token to read the model as you.",
            );
        }
    };
    let mut request = lore
        .http
        .get(lore.files_url(&identity.profile, &model))
        .bearer_auth(token.expose())
        .header(header::ACCEPT, "application/octet-stream");
    if let Some(tag) = headers.get(header::IF_NONE_MATCH) {
        request = request.header(header::IF_NONE_MATCH, tag);
    }
    let answer = match request.send().await {
        Ok(answer) => answer,
        Err(error) => {
            tracing::warn!(error = %error.without_url(), "the Hub's files route did not answer");
            return refused(StatusCode::BAD_GATEWAY, "Lore could not be reached.");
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
    if !status.is_success() {
        // Lore's refusal, as the Hub words it: a missing file, or one the person may not read.
        let problem = answer.bytes().await.unwrap_or_default();
        return (
            status,
            [(
                header::CONTENT_TYPE,
                HeaderValue::from_static("application/problem+json"),
            )],
            problem,
        )
            .into_response();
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_model_is_read_from_the_hub_s_files_route_under_the_person_s_profile() {
        let _ = rustls::crypto::ring::default_provider().install_default();
        let lore = LoreFiles::new(Url::parse("https://hub.example/").unwrap(), None).unwrap();
        let model = ModelRef::new("earth-content", "feature/x", "models/rq 180.glb").unwrap();
        assert_eq!(
            lore.files_url(&HubProfileId::parse("local").unwrap(), &model)
                .as_str(),
            "https://hub.example/lore/local/repositories/earth-content/files/feature%2Fx/models/rq%20180.glb"
        );
    }
}
