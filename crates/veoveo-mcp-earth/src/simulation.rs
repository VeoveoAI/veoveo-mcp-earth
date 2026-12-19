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
use base64::Engine as _;
use chrono::{DateTime, Utc};
use futures::{Stream, StreamExt, stream};
use serde::Deserialize;
use sha2::{Digest as _, Sha256};
use tokio::{
    io::AsyncReadExt,
    time::{self, Instant},
};
use tower_http::set_header::SetResponseHeaderLayer;
use veoveo_hub_sdk::{
    HubInternalIdentity,
    client::{CallError, HubClient},
    hosting::{ForwardedBearer, ServerCalls},
};
use veoveo_mcp_artifact::{client::ArtifactClient, contract::ArtifactId};
use veoveo_mcp_sim::api::{
    live::{
        AppliedReroute, MAX_VEHICLE_VISUAL_BYTES, ObservationState, ReadObservations,
        ReadVehicleVisual, RerouteVehicle, RouteOrigin, RunObservations, VehicleVisual,
    },
    replay::{MAX_RECORDING_BYTES, Replay},
};
use veoveo_types::TaskId;

const OBSERVATION_RECONNECT_MARGIN: Duration = Duration::from_secs(5);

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
            .route("/simulation/visuals/{run}/{file}", get(visual))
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

async fn visual(
    State(source): State<Simulation>,
    Path((run, file)): Path<(String, String)>,
    Extension(identity): Extension<HubInternalIdentity>,
    Extension(bearer): Extension<ForwardedBearer>,
) -> Result<Response, StatusCode> {
    let request = ReadVehicleVisual::from_asset_path(&format!("{run}/{file}"))
        .ok_or(StatusCode::NOT_FOUND)?;
    let caller = source.caller(&identity, &bearer)?;
    let digest = request.sha256.clone();
    let content = caller
        .read(request)
        .timeout(Duration::from_secs(30))
        .await
        .map_err(|_| StatusCode::NOT_FOUND)?;
    let bytes = visual_payload(&digest, content).ok_or(StatusCode::NOT_FOUND)?;
    Ok((
        [
            (header::CONTENT_TYPE, "model/gltf-binary"),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
        ],
        bytes,
    )
        .into_response())
}

fn visual_payload(digest: &veoveo_mcp_sim::api::Digest, content: VehicleVisual) -> Option<Vec<u8>> {
    if &content.sha256 != digest
        || content.glb_base64.len() > MAX_VEHICLE_VISUAL_BYTES.div_ceil(3) * 4
    {
        return None;
    }
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(content.glb_base64)
        .ok()?;
    let measured = veoveo_types::Sha256Digest::from_bytes(Sha256::digest(&bytes).into());
    (bytes.len() <= MAX_VEHICLE_VISUAL_BYTES
        && bytes.starts_with(b"glTF\x02\0\0\0")
        && measured.hex() == digest.as_str())
    .then_some(bytes)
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
    let (download, unavailable) = time::timeout(Duration::from_secs(30), async {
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
    let close_at = Instant::now() + observation_lifetime(identity.expires_at, Utc::now());
    let updates = caller.read(ReadObservations { run }).updates();
    Ok(Sse::new(observation_events(run, updates, close_at))
        .keep_alive(KeepAlive::default())
        .into_response())
}

fn observation_lifetime(expires_at: DateTime<Utc>, now: DateTime<Utc>) -> Duration {
    (expires_at - now)
        .to_std()
        .unwrap_or_default()
        .saturating_sub(OBSERVATION_RECONNECT_MARGIN)
}

fn observation_events(
    run: TaskId,
    updates: impl Stream<Item = Result<RunObservations, CallError>> + Unpin,
    close_at: Instant,
) -> impl Stream<Item = Result<Event, Infallible>> {
    stream::unfold(
        Some((updates, Box::pin(time::sleep_until(close_at)))),
        move |state| async move {
            let (mut updates, mut cutoff) = state?;
            if Instant::now() >= close_at {
                return None;
            }
            let update = tokio::select! {
                biased;
                () = &mut cutoff => return None,
                update = updates.next() => update?,
            };
            let (event, terminal) = match update {
                Ok(observations)
                    if observations.run == run
                        && (observations.frames.is_empty() || observations.meaning.is_some())
                        && (observations.state != ObservationState::Stopped
                            || observations.valid_window(run)) =>
                {
                    match serde_json::to_string(&observations) {
                        Ok(data) => (
                            Event::default().data(data),
                            observations.state == ObservationState::Stopped,
                        ),
                        Err(_) => (unavailable(), true),
                    }
                }
                _ => (unavailable(), true),
            };
            Some((Ok(event), (!terminal).then_some((updates, cutoff))))
        },
    )
}

/// Confirmation must belong to this exact caller command. The admitted native
/// source point names its solver boundary independently of the displayed pose.
fn matching_confirmation(request: &RerouteVehicle, receipt: &AppliedReroute) -> bool {
    let point = receipt
        .source_point
        .split_once(':')
        .is_some_and(|(run, step)| {
            run.strip_prefix("run-").is_some_and(|run| {
                run.len() == 32
                    && run
                        .bytes()
                        .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
            }) && step
                .parse::<u64>()
                .is_ok_and(|value| value.to_string() == step)
        });
    receipt.origin == RouteOrigin::Caller
        && receipt.command_id == request.command_id
        && receipt.run == request.run
        && receipt.entity == request.entity
        && receipt.destination_xz_m.into_iter().all(f32::is_finite)
        && receipt.destination_xz_m == request.destination_xz_m
        && point
        && receipt.requested_tick.checked_add(1) == Some(receipt.effective_tick)
}

pub(crate) async fn command(
    caller: HubClient,
    request: RerouteVehicle,
) -> Result<AppliedReroute, CallError> {
    let receipt = caller
        .call(request.clone())
        .timeout(Duration::from_secs(15))
        .await?;
    if !matching_confirmation(&request, &receipt) {
        return Err(CallError::Tool {
            message: "No matching solver confirmation arrived. Try again.".into(),
        });
    }
    Ok(receipt)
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    #[tokio::test(start_paused = true)]
    async fn observation_expiry_ends_cleanly_without_polling_and_drops_the_subscription() {
        let now = DateTime::UNIX_EPOCH;
        let expiry = now + chrono::TimeDelta::seconds(25);
        let lifetime = observation_lifetime(expiry, now);
        assert_eq!(lifetime, Duration::from_secs(20));
        assert_eq!(observation_lifetime(now, now), Duration::ZERO);
        let close_at = Instant::now() + lifetime;
        let (sender, mut receiver) = tokio::sync::mpsc::unbounded_channel();
        let polls = Cell::new(0);
        let updates = stream::poll_fn({
            let polls = &polls;
            move |cx| {
                polls.set(polls.get() + 1);
                receiver.poll_recv(cx)
            }
        });
        let events = observation_events(fixture_run(), updates, close_at);
        futures::pin_mut!(events);

        sender
            .send(Ok(observed(ObservationState::Advancing)))
            .unwrap();
        assert!(matches!(events.next().await, Some(Ok(_))));
        let mut end = events.next();
        assert!(futures::poll!(&mut end).is_pending());
        let before_cutoff = polls.get();
        time::advance(lifetime).await;
        sender
            .send(Ok(observed(ObservationState::Advancing)))
            .unwrap();
        assert!(end.await.is_none());
        assert_eq!(polls.get(), before_cutoff);
        assert!(sender.is_closed());
    }

    #[tokio::test(start_paused = true)]
    async fn refused_and_stopped_observations_keep_their_terminal_events() {
        let close_at = Instant::now() + Duration::from_secs(20);
        for (update, expected, forbidden) in [
            (
                Err(CallError::Rejected {
                    code: -32600,
                    message: "private provider rejection".into(),
                }),
                "event: unavailable",
                "private provider rejection",
            ),
            (
                Ok(observed(ObservationState::Stopped)),
                r#""state":"stopped""#,
                "event: unavailable",
            ),
        ] {
            let updates = stream::iter([update]).chain(stream::pending());
            let body = Sse::new(observation_events(fixture_run(), updates, close_at))
                .into_response()
                .into_body();
            let bytes = time::timeout(Duration::from_secs(1), axum::body::to_bytes(body, 2048))
                .await
                .unwrap()
                .unwrap();
            let text = std::str::from_utf8(&bytes).unwrap();
            assert!(text.contains(expected));
            assert!(!text.contains(forbidden));
            assert!(Instant::now() < close_at);
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_measured_terminal_event_sends_the_final_observation_and_ends_the_subscription() {
        use veoveo_mcp_sim::api::{
            ground::GroundGrid,
            live::{GeographicAnchor, ObservationFrame, ObservedVehicle, PoseObservation},
        };

        let mut tail = observed(ObservationState::Stopped);
        tail.meaning=Some(serde_json::from_value(serde_json::json!({"eventType":"https://veoveo.ai/vocab/StationInspection","label":"Station inspection","definition":format!("sha384:{}","a".repeat(96)),"interpretation":format!("sha384:{}","b".repeat(96))})).unwrap());
        tail.geographic_anchor = Some(GeographicAnchor {
            latitude: 59.3,
            longitude: 18.1,
            ellipsoid_height_m: 40.0,
        });
        tail.ground = Some(GroundGrid {
            origin_xz_m: [7.0, -1.0],
            spacing_m: 1.0,
            columns: 3,
            rows: 3,
            heights_m: vec![0.0, 0.0, 0.0, 0.0, 0.0625, 0.0, 0.0, 0.0, 0.0],
        });
        tail.first_tick = Some(417);
        tail.last_tick = Some(417);
        tail.vehicles.push(ObservedVehicle {
            entity: "rover".into(),
            half_extents_m: [0.5; 3],
            start_xz_m: [0.; 2],
            destination_xz_m: [8., 0.],
            observed_tick: Some(417),
            parts: Vec::new(),
            observation_link: None,
        });
        tail.frames.push(ObservationFrame {
            tick: 417,
            poses: vec![PoseObservation {
                entity: "rover".into(),
                translation_m: [8., 0.5625, 0.],
                rotation_xyzw: [0., 0., 0., 1.],
                velocity_mps: [0.; 3],
            }],
            part_poses: Vec::new(),
        });
        let mut active = tail.clone();
        active.state = ObservationState::Advancing;
        active.vehicles[0].observed_tick = None;
        active.frames[0].poses[0].translation_m[1] = 0.5;
        active.frames[0].tick = 416;
        active.first_tick = Some(416);
        active.last_tick = Some(416);
        assert!(active.valid_window(fixture_run()));
        assert!(tail.valid_window(fixture_run()));
        let updates = stream::iter([Ok(active.clone()), Ok(tail.clone())]).chain(stream::pending());
        let close_at = Instant::now() + Duration::from_secs(20);
        let body = Sse::new(observation_events(fixture_run(), updates, close_at))
            .into_response()
            .into_body();
        let bytes = time::timeout(Duration::from_secs(1), axum::body::to_bytes(body, 4096))
            .await
            .unwrap()
            .unwrap();
        let windows: Vec<serde_json::Value> = std::str::from_utf8(&bytes)
            .unwrap()
            .lines()
            .filter_map(|line| line.strip_prefix("data: "))
            .map(|data| serde_json::from_str(data).unwrap())
            .collect();
        assert_eq!(
            windows,
            [active, tail.clone()].map(|view| serde_json::to_value(view).unwrap())
        );
        assert!(Instant::now() < close_at);

        let mut malformed = tail.clone();
        malformed.frames[0].tick = 416;
        let mut missing_meaning = tail.clone();
        missing_meaning.meaning = None;
        for (update, expected, forbidden) in [
            (tail, r#""observedTick":417"#, "event: unavailable"),
            (malformed, "event: unavailable", r#""observedTick""#),
            (missing_meaning, "event: unavailable", r#""observedTick""#),
        ] {
            let updates = stream::iter([Ok(update)]).chain(stream::pending());
            let body = Sse::new(observation_events(
                fixture_run(),
                updates,
                Instant::now() + Duration::from_secs(20),
            ))
            .into_response()
            .into_body();
            let bytes = time::timeout(Duration::from_secs(1), axum::body::to_bytes(body, 4096))
                .await
                .unwrap()
                .unwrap();
            let text = std::str::from_utf8(&bytes).unwrap();
            assert!(text.contains(expected));
            assert!(!text.contains(forbidden));
        }
    }

    fn fixture_run() -> TaskId {
        TaskId::from_uuid(uuid::Uuid::nil())
    }

    fn observed(state: ObservationState) -> RunObservations {
        RunObservations {
            run: fixture_run(),
            frame: veoveo_mcp_sim::api::live::NEXUS_FRAME.into(),
            state,
            ticks_per_second: 60,
            meaning: None,
            geographic_anchor: None,
            ground: None,
            vehicles: Vec::new(),
            first_tick: None,
            last_tick: None,
            frames: Vec::new(),
            routes: Vec::new(),
        }
    }

    #[test]
    fn a_route_confirmation_binds_the_complete_caller_command_and_checked_native_point() {
        let request:RerouteVehicle=serde_json::from_value(serde_json::json!({"run":fixture_run(),"commandId":"019a5b30-0000-7000-8000-000000000001","entity":"cart","destinationXzM":[1.23456789,2]})).unwrap();
        let point = format!("run-{}:3", "a".repeat(32));
        let valid:AppliedReroute=serde_json::from_value(serde_json::json!({"origin":"caller","sourcePoint":point,"requestedTick":11,"effectiveTick":12,"run":request.run,"commandId":request.command_id,"entity":request.entity,"destinationXzM":[1.2345679,2]})).unwrap();
        assert!(matching_confirmation(&request, &valid));
        assert!(matching_confirmation(&request, &valid.clone()));
        let mut displaced = valid.clone();
        displaced.origin = RouteOrigin::Script;
        assert!(!matching_confirmation(&request, &displaced));
        let mut displaced = valid.clone();
        displaced.source_point = "run-invalid:3".into();
        assert!(!matching_confirmation(&request, &displaced));
        for step in [
            "0",
            "4294967296",
            "9007199254740993",
            "18446744073709551615",
        ] {
            let mut receipt = valid.clone();
            receipt.source_point = format!("run-{}:{step}", "a".repeat(32));
            assert!(matching_confirmation(&request, &receipt));
        }
        for step in ["18446744073709551616", "01", "+1", "3\n", "0\r\n"] {
            let mut receipt = valid.clone();
            receipt.source_point = format!("run-{}:{step}", "a".repeat(32));
            assert!(!matching_confirmation(&request, &receipt));
        }
        let mut displaced = valid.clone();
        displaced.requested_tick = u32::MAX;
        displaced.effective_tick = 0;
        assert!(!matching_confirmation(&request, &displaced));
        let mut displaced = valid.clone();
        displaced.destination_xz_m[0] += 0.5;
        assert!(!matching_confirmation(&request, &displaced));
        let mut displaced = valid.clone();
        displaced.entity = "other".into();
        assert!(!matching_confirmation(&request, &displaced));
        let mut displaced = valid.clone();
        displaced.run = TaskId::from_uuid(uuid::Uuid::from_u128(1));
        assert!(!matching_confirmation(&request, &displaced));
        let mut displaced = valid;
        displaced.command_id = "019a5b30-0000-7000-8000-000000000002".parse().unwrap();
        assert!(!matching_confirmation(&request, &displaced));
    }

    #[test]
    fn a_visual_reply_must_match_the_requested_digest_and_glb_profile() {
        let bytes = b"glTF\x02\0\0\0visual";
        let digest: veoveo_mcp_sim::api::Digest =
            veoveo_types::Sha256Digest::from_bytes(Sha256::digest(bytes).into())
                .hex()
                .to_owned()
                .try_into()
                .unwrap();
        let result = VehicleVisual {
            sha256: digest.clone(),
            glb_base64: base64::engine::general_purpose::STANDARD.encode(bytes),
        };
        assert_eq!(visual_payload(&digest, result.clone()).unwrap(), bytes);
        let mut changed = result.clone();
        changed.glb_base64 =
            base64::engine::general_purpose::STANDARD.encode(b"glTF\x02\0\0\0other");
        assert!(visual_payload(&digest, changed).is_none());
        let oversized = VehicleVisual {
            sha256: digest.clone(),
            glb_base64: "A".repeat((MAX_VEHICLE_VISUAL_BYTES + 3).div_ceil(3) * 4),
        };
        assert!(visual_payload(&digest, oversized).is_none());
        let other = "ab".repeat(32).try_into().unwrap();
        assert!(visual_payload(&other, result).is_none());
    }
}
