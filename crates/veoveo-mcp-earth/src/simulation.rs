//! Private Sim observations and recordings on Earth's authenticated origin.
use std::{convert::Infallible, time::Duration};

use axum::{
    Extension, Json, Router,
    extract::{Path, Query, State},
    http::{StatusCode, header},
    response::{
        IntoResponse, Response, Sse,
        sse::{Event, KeepAlive},
    },
    routing::get,
};
use futures::StreamExt;
use serde::Deserialize;
use tokio::io::AsyncReadExt;
use tower_http::set_header::SetResponseHeaderLayer;
use veoveo_hub_sdk::{
    HubInternalIdentity,
    client::{CallError, HubClient},
    hosting::{ForwardedBearer, ServerCalls},
};
use veoveo_mcp_artifact::{client::ArtifactClient, contract::ArtifactId};
use veoveo_mcp_sim::api::{
    live::{AppliedReroute, ReadObservations, RerouteVehicle},
    replay::{MAX_RECORDING_BYTES, Replay},
};
use veoveo_types::TaskId;

#[derive(Clone)]
pub(crate) struct Simulation {
    calls: ServerCalls,
    http: reqwest::Client,
}

impl Simulation {
    pub(crate) fn new(calls: ServerCalls, http: reqwest::Client) -> Self {
        Self { calls, http }
    }

    pub(crate) fn router(self) -> Router {
        Router::new()
            .route("/simulation/recordings/{artifact}", get(recording))
            .route("/simulation/runs/{run}", get(observations).post(reroute))
            .layer(SetResponseHeaderLayer::overriding(
                header::CACHE_CONTROL,
                header::HeaderValue::from_static("private, no-store"),
            ))
            .with_state(self)
    }

    fn caller(
        &self,
        identity: &HubInternalIdentity,
        bearer: &ForwardedBearer,
    ) -> Result<HubClient, StatusCode> {
        self.calls
            .for_request(identity, bearer)
            .map_err(|_| StatusCode::NOT_FOUND)
    }
}

#[derive(Deserialize)]
struct RecordingQuery {
    tick: Option<u32>,
}

async fn recording(
    State(source): State<Simulation>,
    Path(artifact): Path<ArtifactId>,
    Query(query): Query<RecordingQuery>,
    Extension(identity): Extension<HubInternalIdentity>,
    Extension(bearer): Extension<ForwardedBearer>,
) -> Result<Response, StatusCode> {
    let caller = source.caller(&identity, &bearer)?;
    let artifacts = ArtifactClient::new(caller, source.http);
    let (download, unavailable) = tokio::time::timeout(Duration::from_secs(30), async {
        let download = artifacts
            .download(artifact)
            .await
            .map_err(|_| StatusCode::NOT_FOUND)?;
        let limit = MAX_RECORDING_BYTES as u64;
        if download.length.is_some_and(|length| length > limit) {
            return Err(StatusCode::UNPROCESSABLE_ENTITY);
        }
        let mut bytes = Vec::new();
        download
            .body
            .into_reader()
            .take(limit + 1)
            .read_to_end(&mut bytes)
            .await
            .map_err(|_| StatusCode::BAD_GATEWAY)?;
        let replay = Replay::read(&bytes).map_err(|_| StatusCode::UNPROCESSABLE_ENTITY)?;
        let unavailable = if replay.geographic_anchor.is_none() {
            Some("local_frame")
        } else if query.tick.is_some_and(|tick| tick > replay.last_tick()) {
            Some("tick_unavailable")
        } else {
            None
        };
        Ok((bytes, unavailable))
    })
    .await
    .map_err(|_| StatusCode::GATEWAY_TIMEOUT)??;
    if let Some(code) = unavailable {
        return Ok((
            StatusCode::UNPROCESSABLE_ENTITY,
            Json(serde_json::json!({"code": code})),
        )
            .into_response());
    }
    Ok((
        [
            (header::CONTENT_TYPE, "application/json"),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
        ],
        download,
    )
        .into_response())
}

async fn observations(
    State(source): State<Simulation>,
    Path(run): Path<TaskId>,
    Extension(identity): Extension<HubInternalIdentity>,
    Extension(bearer): Extension<ForwardedBearer>,
) -> Result<Response, StatusCode> {
    let caller = source.caller(&identity, &bearer)?;
    let updates = caller
        .read(ReadObservations { run })
        .updates()
        .map(|update| {
            let event = match update {
                Ok(observations) => serde_json::to_string(&observations)
                    .map_or_else(|_| unavailable(), |data| Event::default().data(data)),
                Err(_) => unavailable(),
            };
            Ok::<_, Infallible>(event)
        });
    Ok(Sse::new(updates)
        .keep_alive(KeepAlive::default())
        .into_response())
}

pub(crate) async fn command(
    caller: HubClient,
    request: RerouteVehicle,
) -> Result<AppliedReroute, CallError> {
    caller.call(request).timeout(Duration::from_secs(15)).await
}

async fn reroute(
    State(source): State<Simulation>,
    Path(run): Path<TaskId>,
    Extension(identity): Extension<HubInternalIdentity>,
    Extension(bearer): Extension<ForwardedBearer>,
    Json(request): Json<RerouteVehicle>,
) -> Response {
    if !identity.grants(&crate::contract::EarthPermission::GlobeControl.name()) {
        return (StatusCode::FORBIDDEN, "Rerouting requires control access.").into_response();
    }
    if request.run != run {
        return (
            StatusCode::BAD_REQUEST,
            "The request names a different simulation run.",
        )
            .into_response();
    }
    let caller = match source.caller(&identity, &bearer) {
        Ok(caller) => caller,
        Err(status) => return status.into_response(),
    };
    match command(caller, request).await {
        Ok(receipt) => Json(receipt).into_response(),
        Err(CallError::Tool { message }) => (StatusCode::CONFLICT, message).into_response(),
        Err(CallError::Refused { .. } | CallError::Rejected { .. }) => (
            StatusCode::FORBIDDEN,
            "Sim refused control of this run for the current caller.",
        )
            .into_response(),
        Err(_) => (
            StatusCode::BAD_GATEWAY,
            "No reroute confirmation arrived. You can retry the same command.",
        )
            .into_response(),
    }
}

fn unavailable() -> Event {
    Event::default()
        .event("unavailable")
        .data("Simulation observations are unavailable.")
}
