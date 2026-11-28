//! The place search: a name or address to places, through Google's Geocoding API with the
//! installation's key, for `find_place` and for the page's search box at `GET /places?q=…`
//! on the app origin. The key the process holds is OpenShell's placeholder, which the proxy
//! replaces at the Geocoding route alone. Google bills each request; the server records it
//! for the person before sending it, and stores nothing.
use std::{sync::Arc, time::Duration};

use axum::{
    Extension, Router,
    extract::{Query, State},
    http::{HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
    routing::get,
};
use serde::Deserialize;
use url::Url;
use veoveo_hub_sdk::HubInternalIdentity;
use veoveo_usage::UsageActor;

use crate::{
    contract::{FindPlaceRequest, FoundPlaces, MAX_PLACES, Place},
    tiles::PROVIDER,
    usage::{EarthUsage, UsageRecorder},
};

/// Where Google serves the Geocoding API.
pub const GOOGLE_MAPS: &str = "https://maps.googleapis.com";
/// The Geocoding API's route, the one the provider profile binds the key at.
const GEOCODE_PATH: &str = "/maps/api/geocode/json";

/// Why a search found no answer.
#[derive(Debug, thiserror::Error)]
pub enum FindError {
    #[error("{0}")]
    Query(#[from] crate::contract::PlaceError),
    #[error(
        "this instance has no GOOGLE_MAPS_API_KEY: the installation's provider {PROVIDER} is not attached to it"
    )]
    NoProvider,
    #[error("the usage ledger refused to record the search, so it was not sent")]
    Unrecorded,
    #[error("the Geocoding API did not answer")]
    Unreachable,
    #[error("the Geocoding API answered {0}")]
    Google(String),
}

impl FindError {
    fn status(&self) -> StatusCode {
        match self {
            Self::Query(_) => StatusCode::BAD_REQUEST,
            Self::NoProvider | Self::Unrecorded => StatusCode::SERVICE_UNAVAILABLE,
            Self::Unreachable | Self::Google(_) => StatusCode::BAD_GATEWAY,
        }
    }
}

/// The Geocoding API's answer, the parts the search reads.
#[derive(Deserialize)]
struct Answer {
    status: String,
    #[serde(default)]
    results: Vec<Found>,
}

#[derive(Deserialize)]
struct Found {
    formatted_address: String,
    geometry: Geometry,
}

#[derive(Deserialize)]
struct Geometry {
    location: LatLng,
    viewport: Option<Viewport>,
}

#[derive(Deserialize, Clone, Copy)]
struct LatLng {
    lat: f64,
    lng: f64,
}

#[derive(Deserialize)]
struct Viewport {
    northeast: LatLng,
    southwest: LatLng,
}

impl Viewport {
    /// The great-circle distance between its corners, metres.
    fn diagonal(&self) -> f64 {
        const MEAN_RADIUS_M: f64 = 6_371_008.8;
        let (a, b) = (self.northeast, self.southwest);
        let (phi_a, phi_b) = (a.lat.to_radians(), b.lat.to_radians());
        let d_phi = phi_b - phi_a;
        let d_lambda = (b.lng - a.lng).to_radians();
        let h = (d_phi / 2.0).sin().powi(2)
            + phi_a.cos() * phi_b.cos() * (d_lambda / 2.0).sin().powi(2);
        2.0 * MEAN_RADIUS_M * h.sqrt().min(1.0).asin()
    }
}

/// The search's state: the HTTP client, Google's origin, the key's placeholder when the
/// provider is attached, and the ledger.
#[derive(Clone)]
pub struct Geocoder {
    http: reqwest::Client,
    upstream: Url,
    key: Option<String>,
    ledger: Arc<dyn UsageRecorder>,
}

impl Geocoder {
    /// `key` is the placeholder in `GOOGLE_MAPS_API_KEY`, absent when the provider is not
    /// attached.
    pub fn new(
        upstream: Url,
        key: Option<String>,
        ledger: Arc<dyn UsageRecorder>,
    ) -> anyhow::Result<Self> {
        let http = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(10))
            .timeout(Duration::from_secs(20))
            .build()?;
        Ok(Self {
            http,
            upstream,
            key: key.filter(|key| !key.is_empty()),
            ledger,
        })
    }

    /// Up to five places for `query`, recorded for `actor` before Google is asked.
    pub async fn find(
        &self,
        actor: UsageActor,
        request: &FindPlaceRequest,
    ) -> Result<FoundPlaces, FindError> {
        let query = request.query()?;
        let key = self.key.as_deref().ok_or(FindError::NoProvider)?;
        let mut url = self
            .upstream
            .join(GEOCODE_PATH)
            .map_err(|_| FindError::Unreachable)?;
        url.query_pairs_mut()
            .append_pair("address", query)
            .append_pair("key", key);
        if let Err(error) = self
            .ledger
            .record(EarthUsage::GeocodingRequest, actor)
            .await
        {
            tracing::error!(%error, "recording a Geocoding request failed");
            return Err(FindError::Unrecorded);
        }
        let answer = self
            .http
            .get(url)
            .send()
            .await
            .and_then(reqwest::Response::error_for_status)
            .map_err(|error| {
                tracing::warn!(error = %error.without_url(), "Geocoding request failed");
                FindError::Unreachable
            })?
            .bytes()
            .await
            .map_err(|error| {
                tracing::warn!(error = %error.without_url(), "Geocoding answer unread");
                FindError::Unreachable
            })?;
        let answer: Answer = serde_json::from_slice(&answer).map_err(|error| {
            tracing::warn!(%error, "Geocoding answer unreadable");
            FindError::Unreachable
        })?;
        match answer.status.as_str() {
            "OK" => Ok(FoundPlaces {
                places: answer
                    .results
                    .into_iter()
                    .filter_map(|found| {
                        let location = found.geometry.location;
                        Place::framed(
                            found.formatted_address,
                            location.lat,
                            location.lng,
                            found.geometry.viewport.as_ref().map(Viewport::diagonal),
                        )
                    })
                    .take(MAX_PLACES)
                    .collect(),
            }),
            "ZERO_RESULTS" => Ok(FoundPlaces { places: Vec::new() }),
            status => {
                tracing::warn!(status, "Geocoding answered with an error");
                Err(FindError::Google(status.to_owned()))
            }
        }
    }

    /// The router of `GET /places?q=…`, for the page's search box.
    pub fn router(self) -> Router {
        Router::new().route("/places", get(search)).with_state(self)
    }
}

#[derive(Deserialize)]
struct Search {
    q: String,
}

async fn search(
    State(geocoder): State<Geocoder>,
    Query(search): Query<Search>,
    identity: Option<Extension<HubInternalIdentity>>,
) -> Response {
    let Some(Extension(identity)) = identity else {
        return problem(
            StatusCode::UNAUTHORIZED,
            "A search is recorded for the person who makes it.",
        );
    };
    let actor = UsageActor {
        tenant: identity.authority.tenant.clone(),
        principal: identity.actor.id.clone(),
    };
    let request = FindPlaceRequest { query: search.q };
    match geocoder.find(actor, &request).await {
        Ok(found) => (
            [(
                header::CONTENT_TYPE,
                HeaderValue::from_static("application/json"),
            )],
            serde_json::to_string(&found).unwrap_or_default(),
        )
            .into_response(),
        Err(error) => problem(error.status(), &error.to_string()),
    }
}

fn problem(status: StatusCode, detail: &str) -> Response {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_viewport_s_diagonal_is_its_great_circle_distance() {
        // Google's viewport for the Eiffel Tower.
        let tower = Viewport {
            northeast: LatLng {
                lat: 48.8593818,
                lng: 2.2963146,
            },
            southwest: LatLng {
                lat: 48.8566838,
                lng: 2.2934008,
            },
        };
        let diagonal = tower.diagonal();
        // 300 m north to south and 213 m east to west.
        assert!((diagonal - 368.0).abs() < 1.0, "{diagonal}");
        let point = Viewport {
            northeast: LatLng { lat: 1.0, lng: 2.0 },
            southwest: LatLng { lat: 1.0, lng: 2.0 },
        };
        assert_eq!(point.diagonal(), 0.0);
    }
}
