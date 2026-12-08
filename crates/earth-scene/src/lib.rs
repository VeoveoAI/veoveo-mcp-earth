//! An Earth scene's channel: the JSON text messages drivers send and pages receive, each
//! checked against its bounds, as the design's
//! [Scenes](../../veoveo-mcp-earth/DESIGN.md#scenes) describes. Earth knows only entities:
//! what one is belongs to the driver that feeds it and to the scripts that read its
//! `props`. [`shape`] holds the lines, areas and volumes an entity may be, [`geo`] the measures
//! along the Earth, and [`script`], behind the `script` feature, Earth's Rhai: the one library
//! flights, cameras and scene edits share.
use std::fmt;

use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

pub mod geo;
#[cfg(feature = "script")]
pub mod script;
pub mod shape;

pub use shape::{AltitudeMode, Geometry, Position, Shape};

/// The most entities one scene holds.
pub const MAX_ENTITIES: usize = 256;
/// The longest message, in bytes, but for an `entity` with a shape.
pub const MAX_MESSAGE_BYTES: usize = 64 * 1024;
/// The longest `entity` message with a shape, in bytes.
pub const MAX_SHAPE_MESSAGE_BYTES: usize = 1024 * 1024;
/// The most bytes of entity descriptions one scene holds.
pub const MAX_SCENE_BYTES: usize = 16 * 1024 * 1024;
/// The most poses of one entity a second that a scene keeps; it drops the ones between.
pub const MAX_POSES_PER_SECOND: u32 = 60;
/// The longest label, in characters.
pub const MAX_LABEL_CHARS: usize = 80;
/// The farthest an entity stands from its parent, metres.
pub const MAX_OFFSET_M: f64 = 100_000.0;
/// The lowest an entity at the Earth's level stands, metres above the ellipsoid.
pub const MIN_ALT_M: f64 = -11_000.0;
/// The highest, metres above the ellipsoid: beyond geostationary orbit.
pub const MAX_ALT_M: f64 = 100_000_000.0;

/// Why a message is refused.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum SceneError {
    #[error("a message is at most 64 KiB, and an `entity` with a shape at most 1 MiB")]
    TooLong,
    #[error("the message is not one this channel carries: {0}")]
    Unreadable(String),
    #[error("an id is 1 to 64 letters, digits, `.`, `_` or `-`")]
    Id,
    #[error("a scene's name is 1 to 64 lowercase letters, digits or `-`")]
    Scene,
    #[error("a camera's name is 1 to 64 lowercase letters, digits or `-`")]
    Camera,
    #[error("a model is the http or https URL of a glTF binary file, at most 2048 bytes")]
    Model,
    #[error("a label is 1 to 80 characters of text")]
    Label,
    #[error("an entity is not its own parent")]
    OwnParent,
    #[error("a tint is a colour, `#rrggbb`")]
    Tint,
    #[error(
        "a pose is `lat`, `lon` and `alt` for an entity at the Earth's level, or `x`, `y` and `z` for a child, not both"
    )]
    Place,
    #[error("a pose's `{0}` is out of its bounds")]
    Bounds(&'static str),
    #[error("{0}")]
    Shape(String),
    #[error("an entity with a shape has no model and no parent, and its positions place it")]
    ShapeAlone,
}

/// Text that is 1 to 64 characters of `allowed`.
fn checked(value: &str, allowed: impl Fn(char) -> bool) -> bool {
    (1..=64).contains(&value.len()) && value.chars().all(allowed)
}

macro_rules! name {
    ($(#[$doc:meta])* $name:ident, $error:ident, $allowed:expr) => {
        $(#[$doc])*
        #[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
        #[serde(try_from = "String", into = "String")]
        pub struct $name(String);

        impl $name {
            pub fn parse(value: impl Into<String>) -> Result<Self, SceneError> {
                let value = value.into();
                if checked(&value, $allowed) {
                    Ok(Self(value))
                } else {
                    Err(SceneError::$error)
                }
            }

            pub fn as_str(&self) -> &str {
                &self.0
            }
        }

        impl TryFrom<String> for $name {
            type Error = SceneError;
            fn try_from(value: String) -> Result<Self, SceneError> {
                Self::parse(value)
            }
        }

        impl From<$name> for String {
            fn from(value: $name) -> String {
                value.0
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(&self.0)
            }
        }
    };
}

name!(
    /// An entity's id in its scene.
    EntityId,
    Id,
    |c: char| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-')
);
name!(
    /// A scene's name in its tenant.
    SceneName,
    Scene,
    |c: char| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-'
);
name!(
    /// A camera script's name.
    CameraName,
    Camera,
    |c: char| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-'
);

/// A model: the `http` or `https` URL of a glTF binary file, which every page reads as its
/// own person through the app origin.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Model {
    url: String,
}

impl Model {
    /// The longest URL a model has, in bytes.
    pub const MAX_URL: usize = 2048;

    /// The model at `url`.
    pub fn new(url: impl Into<String>) -> Result<Self, SceneError> {
        let model = Self { url: url.into() };
        model.check()?;
        Ok(model)
    }

    /// The model's URL, as it was given.
    pub fn url(&self) -> &str {
        &self.url
    }

    fn check(&self) -> Result<(), SceneError> {
        let parsed = url::Url::parse(&self.url).map_err(|_| SceneError::Model)?;
        if self.url.len() <= Self::MAX_URL
            && matches!(parsed.scheme(), "http" | "https")
            && parsed.host_str().is_some_and(|host| !host.is_empty())
        {
            Ok(())
        } else {
            Err(SceneError::Model)
        }
    }

    /// Where the app origin serves it: `/models/{url}/model.glb`, the URL in unpadded
    /// base64url, one segment no proxy rewrites. The globe picks a file's reader by its
    /// name, so the name is `model.glb` whatever the URL's own path or query is.
    pub fn origin_path(&self) -> String {
        format!("/models/{}/model.glb", URL_SAFE_NO_PAD.encode(&self.url))
    }

    /// The model whose URL the segment of [`Self::origin_path`] holds.
    pub fn from_origin_segment(segment: &str) -> Result<Self, SceneError> {
        let bytes = URL_SAFE_NO_PAD
            .decode(segment)
            .map_err(|_| SceneError::Model)?;
        Self::new(String::from_utf8(bytes).map_err(|_| SceneError::Model)?)
    }
}

/// One message of a scene's channel; its `type` says which.
///
/// A message is read by its `type` first and then as its struct from a JSON value, never
/// through serde's internally tagged enums, which buffer numbers in a way that a
/// dependency enabling `serde_json`'s `arbitrary_precision` breaks.
#[derive(Debug, Clone, PartialEq)]
pub enum Message {
    /// An entity is in the scene, or its description changes.
    Entity(Entity),
    /// Where an entity is at the driver's time `t`.
    Pose(Pose),
    /// The entity has left, with its children.
    Remove(Remove),
    /// A camera script the scene offers.
    Camera(Camera),
    /// From the server: a message it refused, and why.
    Error(Refusal),
}

impl Message {
    /// A message from its JSON text, checked against its bounds.
    pub fn parse(text: &str) -> Result<Self, SceneError> {
        if text.len() > MAX_SHAPE_MESSAGE_BYTES {
            return Err(SceneError::TooLong);
        }
        let unreadable = |error: serde_json::Error| SceneError::Unreadable(error.to_string());
        let value: Value = serde_json::from_str(text).map_err(unreadable)?;
        let Value::Object(mut fields) = value else {
            return Err(SceneError::Unreadable(
                "a message is a JSON object".to_owned(),
            ));
        };
        let kind = match fields.remove("type") {
            Some(Value::String(kind)) => kind,
            _ => {
                return Err(SceneError::Unreadable(
                    "a message names its `type`".to_owned(),
                ));
            }
        };
        let body = Value::Object(fields);
        let message = match kind.as_str() {
            "entity" => Self::Entity(serde_json::from_value(body).map_err(unreadable)?),
            "pose" => Self::Pose(serde_json::from_value(body).map_err(unreadable)?),
            "remove" => Self::Remove(serde_json::from_value(body).map_err(unreadable)?),
            "camera" => Self::Camera(serde_json::from_value(body).map_err(unreadable)?),
            "error" => Self::Error(serde_json::from_value(body).map_err(unreadable)?),
            other => {
                return Err(SceneError::Unreadable(format!(
                    "no message has the type `{other}`"
                )));
            }
        };
        let shaped = matches!(&message, Self::Entity(entity) if entity.shape.is_some());
        if text.len() > MAX_MESSAGE_BYTES && !shaped {
            return Err(SceneError::TooLong);
        }
        message.check()?;
        Ok(message)
    }

    /// Whether its fields are within their bounds: a description's fields and its shape, and
    /// a pose's place and angles. A message parsed from text has passed it; one built in
    /// memory passes it before a globe takes it.
    pub fn check(&self) -> Result<(), SceneError> {
        match self {
            Self::Entity(entity) => entity.check(),
            Self::Pose(pose) => pose.place().map(|_| ()),
            Self::Remove(_) | Self::Camera(_) | Self::Error(_) => Ok(()),
        }
    }

    /// Its JSON text, `type` first.
    pub fn text(&self) -> String {
        let (kind, body) = match self {
            Self::Entity(entity) => ("entity", serde_json::to_string(entity)),
            Self::Pose(pose) => ("pose", serde_json::to_string(pose)),
            Self::Remove(remove) => ("remove", serde_json::to_string(remove)),
            Self::Camera(camera) => ("camera", serde_json::to_string(camera)),
            Self::Error(refusal) => ("error", serde_json::to_string(refusal)),
        };
        let body = body.expect("a message serializes");
        // Every message has a required field, so its object is never empty.
        format!("{{\"type\":\"{kind}\",{}", &body[1..])
    }
}

/// A colour that multiplies an entity's model, colours its dot and is its shape's colour:
/// `#rrggbb`, sRGB.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct Tint([u8; 3]);

impl Tint {
    pub fn parse(value: &str) -> Result<Self, SceneError> {
        let hex = value.strip_prefix('#').ok_or(SceneError::Tint)?;
        if hex.len() != 6 || !hex.chars().all(|c| c.is_ascii_hexdigit()) {
            return Err(SceneError::Tint);
        }
        let byte =
            |at: usize| u8::from_str_radix(&hex[at..at + 2], 16).map_err(|_| SceneError::Tint);
        Ok(Self([byte(0)?, byte(2)?, byte(4)?]))
    }

    /// Red, green and blue, 0 to 255, sRGB.
    pub fn rgb(self) -> [u8; 3] {
        self.0
    }
}

impl TryFrom<String> for Tint {
    type Error = SceneError;
    fn try_from(value: String) -> Result<Self, SceneError> {
        Self::parse(&value)
    }
}

impl From<Tint> for String {
    fn from(tint: Tint) -> String {
        tint.to_string()
    }
}

impl fmt::Display for Tint {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let [r, g, b] = self.0;
        write!(f, "#{r:02x}{g:02x}{b:02x}")
    }
}

/// An entity's description.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Entity {
    pub id: EntityId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<Model>,
    /// A line, an area or a volume, which its positions place.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shape: Option<Shape>,
    /// Another entity, or the Earth when absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent: Option<EntityId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tint: Option<Tint>,
    /// Passed to scripts; Earth never reads it.
    #[serde(default, skip_serializing_if = "Map::is_empty")]
    pub props: Map<String, Value>,
}

impl Entity {
    /// An entity of `id` with nothing else.
    pub fn new(id: EntityId) -> Self {
        Self {
            id,
            model: None,
            shape: None,
            parent: None,
            label: None,
            tint: None,
            props: Map::new(),
        }
    }

    /// Its description, checked against its bounds, its message's length among them.
    pub fn checked(self) -> Result<Self, SceneError> {
        self.check()?;
        let limit = if self.shape.is_some() {
            MAX_SHAPE_MESSAGE_BYTES
        } else {
            MAX_MESSAGE_BYTES
        };
        if Message::Entity(self.clone()).text().len() > limit {
            return Err(SceneError::TooLong);
        }
        Ok(self)
    }

    fn check(&self) -> Result<(), SceneError> {
        if let Some(model) = &self.model {
            model.check()?;
        }
        if let Some(shape) = &self.shape {
            if self.model.is_some() || self.parent.is_some() {
                return Err(SceneError::ShapeAlone);
            }
            shape.check()?;
        }
        if self.parent.as_ref() == Some(&self.id) {
            return Err(SceneError::OwnParent);
        }
        if let Some(label) = &self.label {
            let chars = label.chars().count();
            if !(1..=MAX_LABEL_CHARS).contains(&chars) || label.chars().any(char::is_control) {
                return Err(SceneError::Label);
            }
        }
        Ok(())
    }
}

/// Where an entity is, at its driver's time `t`: `lat`, `lon` and `alt` at the Earth's
/// level, or `x`, `y` and `z` along its parent's axes, with `heading`, `pitch` and
/// `roll` in degrees.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Pose {
    pub id: EntityId,
    pub t: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lat: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lon: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub alt: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub x: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub y: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub z: Option<f64>,
    #[serde(default)]
    pub heading: f64,
    #[serde(default)]
    pub pitch: f64,
    #[serde(default)]
    pub roll: f64,
}

/// Where a pose puts its entity.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Place {
    /// At the Earth's level: degrees, and metres above the WGS84 ellipsoid.
    Earth { lat: f64, lon: f64, alt: f64 },
    /// Metres along the parent's axes: +X its left, +Y its top, +Z its front.
    Parent { x: f64, y: f64, z: f64 },
}

impl Pose {
    /// Where it puts its entity, once its fields are within their bounds.
    pub fn place(&self) -> Result<Place, SceneError> {
        let within = |value: f64, name, low: f64, high: f64| {
            if value.is_finite() && (low..=high).contains(&value) {
                Ok(value)
            } else {
                Err(SceneError::Bounds(name))
            }
        };
        within(self.t, "t", f64::MIN, f64::MAX)?;
        within(self.heading, "heading", -360.0, 360.0)?;
        within(self.pitch, "pitch", -90.0, 90.0)?;
        within(self.roll, "roll", -180.0, 180.0)?;
        let earth = self.lat.is_some() || self.lon.is_some() || self.alt.is_some();
        let parent = self.x.is_some() || self.y.is_some() || self.z.is_some();
        match (earth, parent) {
            (true, false) => {
                let (Some(lat), Some(lon)) = (self.lat, self.lon) else {
                    return Err(SceneError::Place);
                };
                Ok(Place::Earth {
                    lat: within(lat, "lat", -90.0, 90.0)?,
                    lon: within(lon, "lon", -180.0, 180.0)?,
                    alt: within(self.alt.unwrap_or(0.0), "alt", MIN_ALT_M, MAX_ALT_M)?,
                })
            }
            (false, _) => {
                let offset = |value: Option<f64>, name| {
                    within(value.unwrap_or(0.0), name, -MAX_OFFSET_M, MAX_OFFSET_M)
                };
                Ok(Place::Parent {
                    x: offset(self.x, "x")?,
                    y: offset(self.y, "y")?,
                    z: offset(self.z, "z")?,
                })
            }
            (true, true) => Err(SceneError::Place),
        }
    }
}

/// An entity's leaving.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Remove {
    pub id: EntityId,
}

/// A camera script the scene offers, by its name.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Camera {
    pub name: CameraName,
    /// Its Rhai source.
    pub script: String,
}

/// The server's refusal of a message.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Refusal {
    pub detail: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_driver_s_messages_read_back_as_they_were_sent() {
        let entity = Message::parse(
            r#"{"type":"entity","id":"rq180","model":"https://models.example/rq-180.glb?v=1","label":"RQ-180","props":{"speed":70}}"#,
        )
        .unwrap();
        let Message::Entity(described) = &entity else {
            panic!("{entity:?}")
        };
        assert_eq!(described.id.as_str(), "rq180");
        assert_eq!(described.props["speed"], 70);
        assert_eq!(Message::parse(&entity.text()).unwrap(), entity);

        let pose = Message::parse(
            r#"{"type":"pose","id":"rq180","t":12.35,"lat":59.3293,"lon":18.0686,"alt":850,"heading":92.5,"pitch":3.1,"roll":-25}"#,
        )
        .unwrap();
        let Message::Pose(at) = pose else {
            panic!("{pose:?}")
        };
        assert_eq!(at.id.as_str(), "rq180");
        assert_eq!(
            at.place().unwrap(),
            Place::Earth {
                lat: 59.3293,
                lon: 18.0686,
                alt: 850.0
            }
        );
        let child =
            Message::parse(r#"{"type":"pose","id":"gimbal","t":1,"y":-1.5,"pitch":-30}"#).unwrap();
        let Message::Pose(child) = child else {
            panic!()
        };
        assert_eq!(
            child.place().unwrap(),
            Place::Parent {
                x: 0.0,
                y: -1.5,
                z: 0.0
            }
        );
        assert_eq!(
            Message::parse(r#"{"type":"remove","id":"rq180"}"#).unwrap(),
            Message::Remove(Remove {
                id: EntityId::parse("rq180").unwrap()
            })
        );
        let camera = Message::parse(
            r#"{"type":"camera","name":"ahead","script":"fn title() { \"Ahead\" }"}"#,
        )
        .unwrap();
        assert_eq!(Message::parse(&camera.text()).unwrap(), camera);
    }

    #[test]
    fn a_message_outside_its_bounds_is_refused() {
        for text in [
            r#"{"type":"entity","id":"has space"}"#,
            r#"{"type":"entity","id":""}"#,
            r#"{"type":"entity","id":"a","speed":3}"#,
            r#"{"type":"entity","id":"a","parent":"a"}"#,
            r#"{"type":"entity","id":"a","label":""}"#,
            r##"{"type":"entity","id":"a","tint":"red"}"##,
            r##"{"type":"entity","id":"a","tint":"#12345"}"##,
            r##"{"type":"entity","id":"a","tint":"#12345g"}"##,
            r##"{"type":"entity","id":"a","tint":"#ff00001"}"##,
            r#"{"type":"entity","id":"a","model":{"repository":"r","branch":"main","path":"m.glb"}}"#,
            r#"{"type":"entity","id":"a","model":"models/m.glb"}"#,
            r#"{"type":"entity","id":"a","model":"file:///m.glb"}"#,
            r#"{"type":"entity","id":"a","model":"ftp://models.example/m.glb"}"#,
            r#"{"type":"entity","id":"a","model":""}"#,
            r#"{"type":"pose","id":"a","t":1,"lat":1,"lon":2,"x":3}"#,
            r#"{"type":"pose","id":"a","t":1,"lat":1}"#,
            r#"{"type":"pose","id":"a","t":1,"lat":91,"lon":0}"#,
            r#"{"type":"pose","id":"a","t":1,"lat":0,"lon":0,"pitch":95}"#,
            r#"{"type":"pose","id":"a","t":1,"x":200000}"#,
            r#"{"type":"camera","name":"Ahead","script":""}"#,
            r#"{"type":"teleport","id":"a"}"#,
            "not json",
        ] {
            assert!(Message::parse(text).is_err(), "{text}");
        }
        let long = format!(
            r#"{{"type":"camera","name":"a","script":"{}"}}"#,
            "x".repeat(MAX_MESSAGE_BYTES)
        );
        assert_eq!(Message::parse(&long), Err(SceneError::TooLong));
        assert!(SceneName::parse("flight-1").is_ok());
        assert!(SceneName::parse("Flight").is_err());
    }

    #[test]
    fn every_shape_reads_back_as_it_was_sent() {
        for shape in [
            r#"{"type":"LineString","coordinates":[[18.05,59.32,600.0],[18.09,59.33,650.0]]}"#,
            r#"{"type":"MultiLineString","coordinates":[[[18.0,59.3],[18.1,59.3]],[[18.0,59.4],[18.1,59.4]]],"altitudeMode":"clampToGround"}"#,
            r#"{"type":"Polygon","coordinates":[[[18.0,59.3,500.0],[18.1,59.3,500.0],[18.1,59.35,500.0],[18.0,59.3,500.0]]]}"#,
            r#"{"type":"MultiPolygon","coordinates":[[[[18.0,59.3],[18.1,59.3],[18.1,59.35],[18.0,59.3]]]],"floor":-100.0,"ceiling":1200.0}"#,
            r#"{"type":"Circle","center":[17.9186,59.6519],"radius":9000.0,"altitudeMode":"clampToGround"}"#,
        ] {
            let text = format!(r#"{{"type":"entity","id":"s","shape":{shape}}}"#);
            let message = Message::parse(&text).expect(&text);
            assert_eq!(Message::parse(&message.text()).unwrap(), message, "{shape}");
        }
    }

    #[test]
    fn natural_earth_s_stockholm_county_draws_on_the_ground_as_it_is() {
        let county: Value =
            serde_json::from_str(include_str!("../tests/data/stockholm-county.geojson")).unwrap();
        let mut geometry = county["features"][0]["geometry"].clone();
        geometry["altitudeMode"] = Value::from("clampToGround");
        let text = serde_json::json!({"type": "entity", "id": "SE-AB", "label": "Stockholm County", "shape": geometry})
            .to_string();
        assert!(text.len() > MAX_MESSAGE_BYTES / 4);
        let Message::Entity(entity) = Message::parse(&text).unwrap() else {
            panic!("an entity");
        };
        let shape = entity.shape.unwrap();
        assert_eq!(shape.geometry.positions().len(), 902);
        // Without a height, it is not an absolute shape, and is a volume.
        geometry.as_object_mut().unwrap().remove("altitudeMode");
        assert!(Shape::read(&geometry).is_err());
        geometry["floor"] = Value::from(-100.0);
        geometry["ceiling"] = Value::from(500.0);
        assert!(Shape::read(&geometry).is_ok());
    }

    #[test]
    fn a_shape_outside_its_bounds_is_refused() {
        let ring = r#"[[18.0,59.3,1.0],[18.1,59.3,1.0],[18.1,59.35,1.0],[18.0,59.3,1.0]]"#;
        for shape in [
            r#"{"type":"LineString","coordinates":[[18.0,59.3,1.0]]}"#.to_owned(),
            r#"{"type":"Polygon","coordinates":[[[18.0,59.3,1.0],[18.1,59.3,1.0],[18.1,59.35,1.0]]]}"#.to_owned(),
            r#"{"type":"Polygon","coordinates":[[[18.0,59.3,1.0],[18.1,59.3,1.0],[18.0,59.3,1.0]]]}"#.to_owned(),
            r#"{"type":"Polygon","coordinates":[]}"#.to_owned(),
            r#"{"type":"LineString","coordinates":[[18.0,59.3],[18.1,59.3]]}"#.to_owned(),
            r#"{"type":"LineString","coordinates":[[181.0,59.3,1.0],[18.1,59.3,1.0]]}"#.to_owned(),
            r#"{"type":"LineString","coordinates":[[18.0,59.3,1.0,2.0],[18.1,59.3,1.0]]}"#.to_owned(),
            format!(r#"{{"type":"Polygon","coordinates":[{ring}],"floor":10.0}}"#),
            format!(r#"{{"type":"Polygon","coordinates":[{ring}],"floor":10.0,"ceiling":5.0}}"#),
            format!(r#"{{"type":"Polygon","coordinates":[{ring}],"floor":0.0,"ceiling":5.0,"altitudeMode":"clampToGround"}}"#),
            r#"{"type":"LineString","coordinates":[[18.0,59.3,1.0],[18.1,59.3,1.0]],"floor":0.0,"ceiling":5.0}"#.to_owned(),
            format!(r#"{{"type":"Polygon","coordinates":[{ring}],"altitudeMode":"relativeToGround"}}"#),
            format!(r#"{{"type":"Polygon","coordinates":[{ring}],"fill":"red"}}"#),
            r#"{"type":"Circle","center":[18.0,59.3,1.0],"radius":0.5}"#.to_owned(),
            r#"{"type":"MultiPoint","coordinates":[[18.0,59.3,1.0]]}"#.to_owned(),
            r#"{"type":"Point","coordinates":[18.0,59.3]}"#.to_owned(),
            r#"{"type":"LineString","coordinates":[[0.0,0.0,1.0],[120.0,0.0,1.0],[-120.0,0.0,1.0]]}"#.to_owned(),
        ] {
            let text = format!(r#"{{"type":"entity","id":"s","shape":{shape}}}"#);
            assert!(Message::parse(&text).is_err(), "{shape}");
        }
        let line = r#"{"type":"LineString","coordinates":[[18.0,59.3,1.0],[18.1,59.3,1.0]]}"#;
        for text in [
            format!(r#"{{"type":"entity","id":"s","shape":{line},"parent":"p"}}"#),
            format!(
                r#"{{"type":"entity","id":"s","shape":{line},"model":"https://models.example/m.glb"}}"#
            ),
        ] {
            assert_eq!(Message::parse(&text), Err(SceneError::ShapeAlone), "{text}");
        }
    }

    #[test]
    fn only_an_entity_with_a_shape_may_be_longer_than_64_kib() {
        let points: Vec<String> = (0..4_000)
            .map(|k| format!("[{:.6},{:.6},100.0]", 18.0 + k as f64 * 1e-4, 59.3))
            .collect();
        let shape = format!(
            r#"{{"type":"LineString","coordinates":[{}]}}"#,
            points.join(",")
        );
        let text = format!(r#"{{"type":"entity","id":"long","shape":{shape}}}"#);
        assert!(text.len() > MAX_MESSAGE_BYTES);
        assert!(Message::parse(&text).is_ok());
        let props = format!(
            r#"{{"type":"entity","id":"long","props":{{"x":"{}"}}}}"#,
            "x".repeat(MAX_MESSAGE_BYTES)
        );
        assert_eq!(Message::parse(&props), Err(SceneError::TooLong));
    }

    #[test]
    fn a_tint_reads_back_as_written_in_lowercase() {
        let text = r##"{"type":"entity","id":"red-1","tint":"#E03A3A"}"##;
        let Message::Entity(entity) = Message::parse(text).unwrap() else {
            panic!("an entity");
        };
        assert_eq!(entity.tint.map(Tint::rgb), Some([0xe0, 0x3a, 0x3a]));
        assert_eq!(
            Message::Entity(entity).text(),
            r##"{"type":"entity","id":"red-1","tint":"#e03a3a"}"##
        );
    }

    #[test]
    fn a_model_is_read_back_from_its_path_on_the_app_origin() {
        // A query, a path without `.glb` and characters a path would otherwise escape.
        for url in [
            "https://models.example/rq-180.glb?v=1&size=large",
            "http://localhost:8809/files/main/models/rq 180",
            "https://hub.example/lore/repositories/0123/files/feature%2Fx/m.glb",
        ] {
            let model = Model::new(url).unwrap();
            let path = model.origin_path();
            let segment = path
                .strip_prefix("/models/")
                .and_then(|rest| rest.strip_suffix("/model.glb"))
                .unwrap();
            assert!(
                segment
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_')),
                "{path}"
            );
            assert_eq!(Model::from_origin_segment(segment), Ok(model), "{path}");
        }
        assert_eq!(
            Model::from_origin_segment("bm90IGEgVVJM"),
            Err(SceneError::Model)
        );
        assert_eq!(Model::from_origin_segment("*"), Err(SceneError::Model));
        let long = format!("https://models.example/{}.glb", "m".repeat(Model::MAX_URL));
        assert_eq!(Model::new(long), Err(SceneError::Model));
    }
}
