//! A view of the Earth: the point the camera looks at and from where, the request that asks
//! for one, and the link that opens the globe there, showing a scene when the view names
//! one.
use std::fmt;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use url::form_urlencoded;

/// The nearest a camera stands to the point it looks at, in metres.
pub const MIN_RANGE_M: f64 = 1.0;
/// The farthest: the whole Earth fits in the frame well short of it.
pub const MAX_RANGE_M: f64 = 40_000_000.0;
/// A view's range when the request names none.
pub const DEFAULT_RANGE_M: f64 = 1_500.0;
/// A view's pitch when the request names none: looking down at 45 degrees.
pub const DEFAULT_PITCH_DEG: f64 = -45.0;
/// The lowest and highest point a view looks at, in metres above the ellipsoid.
pub const MIN_ALT_M: f64 = -1_000.0;
pub const MAX_ALT_M: f64 = 100_000.0;

/// The arguments of `open_view`: the point the camera looks at and, optionally, the
/// point's altitude, the camera's distance, heading and pitch, and the scene to show.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[veoveo_hub_sdk::tool(provider = super::EarthProvider, output = ViewLink, name = "open_view")]
pub struct OpenViewRequest {
    /// Latitude of the point to look at, in degrees, from -90 (south) to 90 (north).
    #[schemars(range(min = -90.0, max = 90.0))]
    pub lat: f64,
    /// Longitude of the point to look at, in degrees, from -180 (west) to 180 (east).
    #[schemars(range(min = -180.0, max = 180.0))]
    pub lon: f64,
    /// The point's metres above the WGS84 ellipsoid, from -1,000 to 100,000; when
    /// omitted, the globe puts the point on the surface it finds there.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(range(min = -1_000.0, max = 100_000.0))]
    pub alt: Option<f64>,
    /// The camera's distance from the point in metres, from 1 to 40,000,000; 1,500 when
    /// omitted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(range(min = 1.0, max = 40_000_000.0))]
    pub range: Option<f64>,
    /// Degrees clockwise from north the camera faces, from 0 to 360; 0 when omitted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(range(min = 0.0, max = 360.0))]
    pub heading: Option<f64>,
    /// Degrees below the point's horizon the camera looks, from -90 (straight down) to 0
    /// (level); -45 when omitted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(range(min = -90.0, max = 0.0))]
    pub pitch: Option<f64>,
    /// A scene for the globe to show, by its name: 1 to 64 lowercase letters, digits or
    /// `-`. `open_view` changes nothing in it; `edit_scene` and drivers fill it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(length(min = 1, max = 64), regex(pattern = r"^[a-z0-9-]{1,64}$"))]
    pub scene: Option<String>,
}

impl OpenViewRequest {
    /// The view the request asks for, with the defaults for what it omits.
    pub fn view(&self) -> Result<View, ViewError> {
        View::new(
            self.lat,
            self.lon,
            self.alt,
            self.range.unwrap_or(DEFAULT_RANGE_M),
            self.heading.unwrap_or(0.0),
            self.pitch.unwrap_or(DEFAULT_PITCH_DEG),
        )
    }

    /// The scene the view shows, checked.
    pub fn scene(&self) -> Result<Option<String>, ViewError> {
        match &self.scene {
            None => Ok(None),
            Some(scene) if scene_name(scene) => Ok(Some(scene.clone())),
            Some(_) => Err(ViewError::Scene),
        }
    }
}

/// Whether `name` is a scene's name: 1 to 64 lowercase letters, digits or `-`.
pub fn scene_name(name: &str) -> bool {
    (1..=64).contains(&name.len())
        && name
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
}

/// A camera looking at a point of the Earth. Construct it with [`View::new`], which
/// admits only finite values within each field's range.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct View {
    /// Latitude of the point looked at, in degrees.
    pub lat: f64,
    /// Longitude of the point looked at, in degrees.
    pub lon: f64,
    /// The point's metres above the WGS84 ellipsoid; absent, the surface the globe finds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub alt: Option<f64>,
    /// Metres from the camera to the point.
    pub range: f64,
    /// Degrees clockwise from north.
    pub heading: f64,
    /// Degrees below the point's horizon, negative.
    pub pitch: f64,
}

/// A view field outside its range.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum ViewError {
    #[error("lat must be a number from -90 to 90")]
    Lat,
    #[error("lon must be a number from -180 to 180")]
    Lon,
    #[error("alt must be a number of metres from -1000 to 100000")]
    Alt,
    #[error("range must be a number of metres from 1 to 40000000")]
    Range,
    #[error("heading must be a number of degrees from 0 to 360")]
    Heading,
    #[error("pitch must be a number of degrees from -90 to 0")]
    Pitch,
    #[error("a scene's name is 1 to 64 lowercase letters, digits or `-`")]
    Scene,
}

fn within(value: f64, low: f64, high: f64) -> bool {
    value.is_finite() && (low..=high).contains(&value)
}

impl View {
    pub fn new(
        lat: f64,
        lon: f64,
        alt: Option<f64>,
        range: f64,
        heading: f64,
        pitch: f64,
    ) -> Result<Self, ViewError> {
        if !within(lat, -90.0, 90.0) {
            return Err(ViewError::Lat);
        }
        if !within(lon, -180.0, 180.0) {
            return Err(ViewError::Lon);
        }
        if alt.is_some_and(|alt| !within(alt, MIN_ALT_M, MAX_ALT_M)) {
            return Err(ViewError::Alt);
        }
        if !within(range, MIN_RANGE_M, MAX_RANGE_M) {
            return Err(ViewError::Range);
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
            alt,
            range,
            heading,
            pitch,
        })
    }

    /// The globe's query for the view and the scene it shows,
    /// `lat=…&lon=…[&alt=…]&range=…&heading=…&pitch=…[&scene=…]`, preserving the
    /// precision of each f64. A heading of 360 degrees names north, written as zero.
    pub fn query(&self, scene: Option<&str>) -> String {
        let mut query = self.to_string();
        if let Some(scene) = scene {
            query.push('&');
            query.push_str(
                &form_urlencoded::Serializer::new(String::new())
                    .append_pair("scene", scene)
                    .finish(),
            );
        }
        query
    }
}

impl fmt::Display for View {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "lat={}&lon={}", self.lat, self.lon)?;
        if let Some(alt) = self.alt {
            write!(f, "&alt={alt}")?;
        }
        let heading = if self.heading == 360.0 || self.heading == 0.0 {
            0.0
        } else {
            self.heading
        };
        write!(
            f,
            "&range={}&heading={heading}&pitch={}",
            self.range, self.pitch
        )
    }
}

/// What `open_view` returns: the view, the scene it shows, the URL that opens the globe
/// there on the server's app origin, and the App that opens it for a person.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[derive(veoveo_hub_sdk::SingleOutput)]
pub struct ViewLink {
    pub view: View,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scene: Option<String>,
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
        assert!(View::new(-90.0, -180.0, Some(-1_000.0), 1.0, 0.0, -90.0).is_ok());
        assert!(View::new(90.0, 180.0, Some(100_000.0), 40_000_000.0, 360.0, 0.0).is_ok());
        assert!(View::new(0.0, 0.0, None, 10.0, 0.0, -10.0).is_ok());
        let view = |lat, lon, alt, range, heading, pitch| {
            View::new(lat, lon, alt, range, heading, pitch).err()
        };
        assert_eq!(
            view(90.1, 0.0, None, 10.0, 0.0, -10.0),
            Some(ViewError::Lat)
        );
        assert_eq!(
            view(0.0, -180.5, None, 10.0, 0.0, -10.0),
            Some(ViewError::Lon)
        );
        assert_eq!(
            view(0.0, 0.0, Some(-1_001.0), 10.0, 0.0, -10.0),
            Some(ViewError::Alt)
        );
        assert_eq!(
            view(0.0, 0.0, Some(f64::NAN), 10.0, 0.0, -10.0),
            Some(ViewError::Alt)
        );
        assert_eq!(
            view(0.0, 0.0, None, 0.5, 0.0, -10.0),
            Some(ViewError::Range)
        );
        assert_eq!(
            view(0.0, 0.0, None, 4.1e7, 0.0, -10.0),
            Some(ViewError::Range)
        );
        assert_eq!(
            view(0.0, 0.0, None, f64::INFINITY, 0.0, -10.0),
            Some(ViewError::Range)
        );
        assert_eq!(
            view(0.0, 0.0, None, 10.0, 361.0, -10.0),
            Some(ViewError::Heading)
        );
        assert_eq!(view(0.0, 0.0, None, 10.0, 0.0, 5.0), Some(ViewError::Pitch));
        assert_eq!(
            view(f64::NAN, 0.0, None, 10.0, 0.0, -10.0),
            Some(ViewError::Lat)
        );
    }

    #[test]
    fn a_request_fills_its_defaults_and_writes_the_globe_query() {
        let request: OpenViewRequest =
            serde_json::from_value(serde_json::json!({"lat": 59.3293, "lon": 18.0686})).unwrap();
        let view = request.view().unwrap();
        assert_eq!(view.range, DEFAULT_RANGE_M);
        assert_eq!(view.pitch, DEFAULT_PITCH_DEG);
        assert_eq!(view.alt, None);
        assert_eq!(
            view.query(None),
            "lat=59.3293&lon=18.0686&range=1500&heading=0&pitch=-45"
        );
        let with_alt = View::new(48.8584, 2.2945, Some(35.0), 600.0, 300.0, -25.0).unwrap();
        assert_eq!(
            with_alt.query(None),
            "lat=48.8584&lon=2.2945&alt=35&range=600&heading=300&pitch=-25"
        );
        for refused in [
            serde_json::json!({"lat": 1, "lon": 2, "zoom": 3}),
            serde_json::json!({"lat": 1, "lon": 2, "height": 300}),
        ] {
            assert!(serde_json::from_value::<OpenViewRequest>(refused).is_err());
        }
    }

    #[test]
    fn a_view_names_its_scene_in_the_globe_query() {
        let request: OpenViewRequest = serde_json::from_value(serde_json::json!({
            "lat": 59.3293, "lon": 18.0686, "scene": "swarm-1"
        }))
        .unwrap();
        let scene = request.scene().unwrap();
        assert_eq!(
            request.view().unwrap().query(scene.as_deref()),
            "lat=59.3293&lon=18.0686&range=1500&heading=0&pitch=-45&scene=swarm-1"
        );
        for refused in ["Swarm", "", "a b", "a/b", &"x".repeat(65)] {
            let request: OpenViewRequest = serde_json::from_value(serde_json::json!({
                "lat": 0, "lon": 0, "scene": refused
            }))
            .unwrap();
            assert_eq!(request.scene(), Err(ViewError::Scene), "{refused}");
        }
        assert!(
            serde_json::from_value::<OpenViewRequest>(serde_json::json!({
                "lat": 0, "lon": 0, "markers": []
            }))
            .is_err(),
            "a view carries no markers"
        );
    }

    #[test]
    fn view_queries_preserve_f64_values_and_only_canonicalize_exact_north() {
        for view in [
            View::new(
                47.6205233,
                -122.3493219,
                Some(31.7),
                13_456_789.123,
                37.654321,
                -63.456789,
            )
            .unwrap(),
            View::new(
                89.99999999,
                -180.0,
                Some(-1000.0),
                1.000000001,
                359.99999997,
                -89.999999,
            )
            .unwrap(),
            View::new(0.0, 0.0, None, 40_000_000.0, 360.0, 0.0).unwrap(),
        ] {
            let query = view.query(None);
            let number = |name| {
                query
                    .split('&')
                    .filter_map(|pair| pair.split_once('='))
                    .find_map(|(key, value)| (key == name).then(|| value.parse::<f64>().unwrap()))
            };
            assert_eq!(number("lat"), Some(view.lat));
            assert_eq!(number("lon"), Some(view.lon));
            assert_eq!(number("alt"), view.alt);
            assert_eq!(number("range"), Some(view.range));
            assert_eq!(
                number("heading"),
                Some(if view.heading == 360.0 {
                    0.0
                } else {
                    view.heading
                })
            );
            assert_eq!(number("pitch"), Some(view.pitch));
        }
        assert_eq!(
            View::new(20.0, 0.0, Some(-20_238.2), 20_020_238.3, 0.0, -90.0),
            Err(ViewError::Alt)
        );
    }
}
