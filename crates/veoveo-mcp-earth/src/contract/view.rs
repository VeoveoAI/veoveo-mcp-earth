//! A view of the Earth: where the camera stands and where it looks, the request that
//! asks for one, and the link that opens the globe there.
use std::fmt;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// The lowest camera height a view admits, in metres above the ellipsoid.
pub const MIN_HEIGHT_M: f64 = 1.0;
/// The highest: the whole Earth fits in the frame well below it.
pub const MAX_HEIGHT_M: f64 = 40_000_000.0;
/// A view's height when the request names none.
pub const DEFAULT_HEIGHT_M: f64 = 1_500.0;
/// A view's pitch when the request names none: looking down at 45 degrees.
pub const DEFAULT_PITCH_DEG: f64 = -45.0;

/// The arguments of `open_view`: the point the camera stands over and, optionally, its
/// height, heading and pitch.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[veoveo_hub_sdk::tool(provider = super::EarthProvider, output = ViewLink, name = "open_view")]
pub struct OpenViewRequest {
    /// Latitude in degrees, from -90 (south) to 90 (north).
    #[schemars(range(min = -90.0, max = 90.0))]
    pub lat: f64,
    /// Longitude in degrees, from -180 (west) to 180 (east).
    #[schemars(range(min = -180.0, max = 180.0))]
    pub lon: f64,
    /// The camera's height in metres above the WGS84 ellipsoid, from 1 to 40,000,000;
    /// 1,500 when omitted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(range(min = 1.0, max = 40_000_000.0))]
    pub height: Option<f64>,
    /// Degrees clockwise from north the camera faces, from 0 to 360; 0 when omitted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(range(min = 0.0, max = 360.0))]
    pub heading: Option<f64>,
    /// Degrees below the horizon the camera looks, from -90 (straight down) to 0
    /// (level); -45 when omitted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(range(min = -90.0, max = 0.0))]
    pub pitch: Option<f64>,
}

impl OpenViewRequest {
    /// The view the request asks for, with the defaults for what it omits.
    pub fn view(&self) -> Result<View, ViewError> {
        View::new(
            self.lat,
            self.lon,
            self.height.unwrap_or(DEFAULT_HEIGHT_M),
            self.heading.unwrap_or(0.0),
            self.pitch.unwrap_or(DEFAULT_PITCH_DEG),
        )
    }
}

/// A camera over the WGS84 ellipsoid. Construct it with [`View::new`], which admits only
/// finite values within each field's range.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct View {
    /// Latitude in degrees.
    pub lat: f64,
    /// Longitude in degrees.
    pub lon: f64,
    /// Metres above the WGS84 ellipsoid.
    pub height: f64,
    /// Degrees clockwise from north.
    pub heading: f64,
    /// Degrees below the horizon, negative.
    pub pitch: f64,
}

/// A view field outside its range.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum ViewError {
    #[error("lat must be a number from -90 to 90")]
    Lat,
    #[error("lon must be a number from -180 to 180")]
    Lon,
    #[error("height must be a number of metres from 1 to 40000000")]
    Height,
    #[error("heading must be a number of degrees from 0 to 360")]
    Heading,
    #[error("pitch must be a number of degrees from -90 to 0")]
    Pitch,
}

impl View {
    pub fn new(
        lat: f64,
        lon: f64,
        height: f64,
        heading: f64,
        pitch: f64,
    ) -> Result<Self, ViewError> {
        let within =
            |value: f64, low: f64, high: f64| value.is_finite() && (low..=high).contains(&value);
        if !within(lat, -90.0, 90.0) {
            return Err(ViewError::Lat);
        }
        if !within(lon, -180.0, 180.0) {
            return Err(ViewError::Lon);
        }
        if !within(height, MIN_HEIGHT_M, MAX_HEIGHT_M) {
            return Err(ViewError::Height);
        }
        if !within(heading, 0.0, 360.0) {
            return Err(ViewError::Heading);
        }
        if !within(pitch, -90.0, 0.0) {
            return Err(ViewError::Pitch);
        }
        Ok(Self {
            lat,
            lon,
            height,
            heading,
            pitch,
        })
    }

    /// The globe's query for the view, `lat=…&lon=…&height=…&heading=…&pitch=…`: degrees
    /// to a micro-degree (about 0.1 m) and metres to a decimetre.
    pub fn query(&self) -> String {
        self.to_string()
    }
}

impl fmt::Display for View {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "lat={:.6}&lon={:.6}&height={:.1}&heading={:.1}&pitch={:.1}",
            self.lat, self.lon, self.height, self.heading, self.pitch
        )
    }
}

/// What `open_view` returns: the view, the URL that opens the globe there on the
/// server's app origin, and the App that opens it for a person.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[derive(veoveo_hub_sdk::SingleOutput)]
pub struct ViewLink {
    pub view: View,
    /// `https://earth.{apps domain}/?lat=…`, which a signed-in person opens.
    pub url: String,
    /// `ui://earth/globe`, the App that opens `url` from a host.
    pub app: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_view_admits_every_bound_and_refuses_beyond() {
        assert!(View::new(-90.0, -180.0, 1.0, 0.0, -90.0).is_ok());
        assert!(View::new(90.0, 180.0, 40_000_000.0, 360.0, 0.0).is_ok());
        assert_eq!(View::new(90.1, 0.0, 10.0, 0.0, -10.0), Err(ViewError::Lat));
        assert_eq!(
            View::new(0.0, -180.5, 10.0, 0.0, -10.0),
            Err(ViewError::Lon)
        );
        assert_eq!(View::new(0.0, 0.0, 0.5, 0.0, -10.0), Err(ViewError::Height));
        assert_eq!(
            View::new(0.0, 0.0, 4.1e7, 0.0, -10.0),
            Err(ViewError::Height)
        );
        assert_eq!(
            View::new(0.0, 0.0, 10.0, 361.0, -10.0),
            Err(ViewError::Heading)
        );
        assert_eq!(View::new(0.0, 0.0, 10.0, 0.0, 5.0), Err(ViewError::Pitch));
        assert_eq!(
            View::new(f64::NAN, 0.0, 10.0, 0.0, -10.0),
            Err(ViewError::Lat)
        );
        assert_eq!(
            View::new(0.0, 0.0, f64::INFINITY, 0.0, -10.0),
            Err(ViewError::Height)
        );
    }

    #[test]
    fn a_request_fills_its_defaults_and_writes_the_globe_query() {
        let request: OpenViewRequest =
            serde_json::from_value(serde_json::json!({"lat": 59.3293, "lon": 18.0686})).unwrap();
        let view = request.view().unwrap();
        assert_eq!(view.height, DEFAULT_HEIGHT_M);
        assert_eq!(view.pitch, DEFAULT_PITCH_DEG);
        assert_eq!(
            view.query(),
            "lat=59.329300&lon=18.068600&height=1500.0&heading=0.0&pitch=-45.0"
        );
        assert!(
            serde_json::from_value::<OpenViewRequest>(
                serde_json::json!({"lat": 1, "lon": 2, "zoom": 3})
            )
            .is_err()
        );
    }
}
