//! A shape: GeoJSON's geometry (RFC 7946), `Point`, `LineString`, `MultiLineString`,
//! `Polygon` and `MultiPolygon`, and Earth's `Circle`, with Earth's fields for its height beside
//! GeoJSON's: `altitudeMode`, KML's `absolute` or `clampToGround`, and `floor` and
//! `ceiling`, which make an area a volume. A shape is read from a JSON value field by field,
//! never through Serde's tagged enums, as the messages are.
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::{Map, Value, json};

use crate::{MAX_ALT_M, MIN_ALT_M, SceneError, geo};

/// The farthest a shape's position lies from its middle, degrees: the globe triangulates
/// an area in a projection that keeps great circles straight within a hemisphere.
pub const MAX_SPREAD_DEG: f64 = 80.0;
/// The largest circle's radius, metres.
pub const MAX_RADIUS_M: f64 = 1_000_000.0;

/// A position: degrees, and metres above the WGS84 ellipsoid when given.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Position {
    pub lon: f64,
    pub lat: f64,
    pub alt: Option<f64>,
}

/// What a shape is.
#[derive(Debug, Clone, PartialEq)]
pub enum Geometry {
    /// A place: the shape's dot and label.
    Point(Position),
    LineString(Vec<Position>),
    MultiLineString(Vec<Vec<Position>>),
    /// Rings: the outline, then its holes, each closed.
    Polygon(Vec<Vec<Position>>),
    MultiPolygon(Vec<Vec<Vec<Position>>>),
    /// The points `radius` metres from `center` along great circles.
    Circle {
        center: Position,
        radius: f64,
    },
}

/// Where a shape's height comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum AltitudeMode {
    /// Its positions' altitudes, or a volume's floor and ceiling.
    #[default]
    Absolute,
    /// Whatever the tiles show beneath it.
    ClampToGround,
}

/// A line, an area or a volume on the Earth.
#[derive(Debug, Clone, PartialEq)]
pub struct Shape {
    pub geometry: Geometry,
    pub altitude_mode: AltitudeMode,
    /// A volume's floor and ceiling, metres above the ellipsoid.
    pub volume: Option<(f64, f64)>,
}

fn unreadable(detail: impl Into<String>) -> SceneError {
    SceneError::Shape(detail.into())
}

fn number(value: &Value, what: &str) -> Result<f64, SceneError> {
    value
        .as_f64()
        .filter(|number| number.is_finite())
        .ok_or_else(|| unreadable(format!("{what} is a number")))
}

fn array<'a>(value: &'a Value, what: &str) -> Result<&'a Vec<Value>, SceneError> {
    value
        .as_array()
        .ok_or_else(|| unreadable(format!("{what} is an array")))
}

impl Position {
    /// A position from GeoJSON's `[lon, lat]` or `[lon, lat, alt]`, within its bounds.
    pub fn read(value: &Value) -> Result<Self, SceneError> {
        let numbers = array(value, "a position")?;
        if !(2..=3).contains(&numbers.len()) {
            return Err(unreadable(
                "a position is `[lon, lat]` or `[lon, lat, alt]`",
            ));
        }
        let position = Self {
            lon: number(&numbers[0], "a longitude")?,
            lat: number(&numbers[1], "a latitude")?,
            alt: numbers
                .get(2)
                .map(|alt| number(alt, "an altitude"))
                .transpose()?,
        };
        if !(-180.0..=180.0).contains(&position.lon) || !(-90.0..=90.0).contains(&position.lat) {
            return Err(unreadable(
                "a position's longitude or latitude is out of range",
            ));
        }
        if position
            .alt
            .is_some_and(|alt| !(MIN_ALT_M..=MAX_ALT_M).contains(&alt))
        {
            return Err(SceneError::Bounds("alt"));
        }
        Ok(position)
    }

    pub fn value(&self) -> Value {
        match self.alt {
            Some(alt) => json!([self.lon, self.lat, alt]),
            None => json!([self.lon, self.lat]),
        }
    }

    /// The unit direction from the Earth's centre, on a sphere.
    pub fn direction(&self) -> [f64; 3] {
        let (sin_lat, cos_lat) = self.lat.to_radians().sin_cos();
        let (sin_lon, cos_lon) = self.lon.to_radians().sin_cos();
        [cos_lat * cos_lon, cos_lat * sin_lon, sin_lat]
    }
}

fn positions(value: &Value, what: &str) -> Result<Vec<Position>, SceneError> {
    array(value, what)?.iter().map(Position::read).collect()
}

fn line(value: &Value) -> Result<Vec<Position>, SceneError> {
    let line = positions(value, "a line")?;
    if line.len() < 2 {
        return Err(unreadable("a line has two or more positions"));
    }
    Ok(line)
}

fn rings(value: &Value) -> Result<Vec<Vec<Position>>, SceneError> {
    let rings: Vec<Vec<Position>> = array(value, "a polygon")?
        .iter()
        .map(|ring| positions(ring, "a ring"))
        .collect::<Result<_, _>>()?;
    if rings.is_empty() {
        return Err(unreadable("a polygon has its outline"));
    }
    for ring in &rings {
        let closed = ring
            .first()
            .zip(ring.last())
            .is_some_and(|(first, last)| first.lon == last.lon && first.lat == last.lat);
        if ring.len() < 4 || !closed {
            return Err(unreadable(
                "a ring has four or more positions, the last repeating the first",
            ));
        }
    }
    Ok(rings)
}

fn positions_value(positions: &[Position]) -> Value {
    Value::Array(positions.iter().map(Position::value).collect())
}

fn rings_value(rings: &[Vec<Position>]) -> Value {
    Value::Array(rings.iter().map(|ring| positions_value(ring)).collect())
}

impl Geometry {
    /// Every position, a circle's centre for a circle.
    pub fn positions(&self) -> Vec<Position> {
        match self {
            Self::Point(position) => vec![*position],
            Self::LineString(line) => line.clone(),
            Self::MultiLineString(lines) | Self::Polygon(lines) => lines.concat(),
            Self::MultiPolygon(polygons) => polygons.iter().flat_map(|p| p.concat()).collect(),
            Self::Circle { center, .. } => vec![*center],
        }
    }

    /// Whether it is an area: a polygon, polygons or a circle.
    pub fn is_area(&self) -> bool {
        matches!(
            self,
            Self::Polygon(_) | Self::MultiPolygon(_) | Self::Circle { .. }
        )
    }

    /// Its first position, where its dot and label are.
    pub fn first(&self) -> Position {
        self.positions()[0]
    }

    /// Its parts, each a line's or an area's positions, a circle's centre or a point.
    pub fn parts(&self) -> Vec<Vec<Position>> {
        match self {
            Self::Point(position) => vec![vec![*position]],
            Self::LineString(line) => vec![line.clone()],
            Self::MultiLineString(lines) => lines.clone(),
            Self::Polygon(rings) => vec![rings.concat()],
            Self::MultiPolygon(polygons) => polygons.iter().map(|rings| rings.concat()).collect(),
            Self::Circle { center, .. } => vec![vec![*center]],
        }
    }

    /// Its GeoJSON `type`, or Earth's `Circle`.
    pub fn kind(&self) -> &'static str {
        match self {
            Self::Point(_) => "Point",
            Self::LineString(_) => "LineString",
            Self::MultiLineString(_) => "MultiLineString",
            Self::Polygon(_) => "Polygon",
            Self::MultiPolygon(_) => "MultiPolygon",
            Self::Circle { .. } => "Circle",
        }
    }
}

impl Shape {
    /// A shape from its JSON object, checked against its bounds.
    pub fn read(value: &Value) -> Result<Self, SceneError> {
        let shape = Self::parse(value)?;
        shape.check()?;
        Ok(shape)
    }

    /// Why Earth would refuse to draw it, or `None`.
    pub fn problem(&self) -> Option<String> {
        self.check().err().map(|error| error.to_string())
    }

    /// A shape from its JSON object as it is written, its positions in range and its rings
    /// closed, but not yet checked as Earth draws it: a dataset's two-dimensional area reads
    /// before a script puts it on the ground.
    pub fn parse(value: &Value) -> Result<Self, SceneError> {
        let Value::Object(fields) = value else {
            return Err(unreadable("a shape is a JSON object"));
        };
        let allowed: &[&str] = match fields.get("type").and_then(Value::as_str) {
            Some("Circle") => &[
                "type",
                "center",
                "radius",
                "altitudeMode",
                "floor",
                "ceiling",
            ],
            Some(_) => &[
                "type",
                "coordinates",
                "bbox",
                "altitudeMode",
                "floor",
                "ceiling",
            ],
            None => return Err(unreadable("a shape names its `type`")),
        };
        if let Some(field) = fields.keys().find(|key| !allowed.contains(&key.as_str())) {
            return Err(unreadable(format!("a shape has no field `{field}`")));
        }
        let coordinates = || {
            fields
                .get("coordinates")
                .ok_or_else(|| unreadable("a shape has its `coordinates`"))
        };
        let geometry = match fields["type"].as_str().unwrap_or_default() {
            "Point" => Geometry::Point(Position::read(coordinates()?)?),
            "LineString" => Geometry::LineString(line(coordinates()?)?),
            "MultiLineString" => Geometry::MultiLineString(
                array(coordinates()?, "lines")?
                    .iter()
                    .map(line)
                    .collect::<Result<_, _>>()?,
            ),
            "Polygon" => Geometry::Polygon(rings(coordinates()?)?),
            "MultiPolygon" => Geometry::MultiPolygon(
                array(coordinates()?, "polygons")?
                    .iter()
                    .map(rings)
                    .collect::<Result<_, _>>()?,
            ),
            "Circle" => {
                let center = Position::read(
                    fields
                        .get("center")
                        .ok_or_else(|| unreadable("a circle has its `center`"))?,
                )?;
                let radius = number(
                    fields
                        .get("radius")
                        .ok_or_else(|| unreadable("a circle has its `radius`"))?,
                    "a radius",
                )?;
                if !(1.0..=MAX_RADIUS_M).contains(&radius) {
                    return Err(unreadable("a circle's radius is 1 to 1,000,000 metres"));
                }
                Geometry::Circle { center, radius }
            }
            other => {
                return Err(unreadable(format!(
                    "a shape is a Point, LineString, MultiLineString, Polygon, MultiPolygon or Circle, not `{other}`"
                )));
            }
        };
        if matches!(&geometry, Geometry::MultiLineString(lines) if lines.is_empty())
            || matches!(&geometry, Geometry::MultiPolygon(polygons) if polygons.is_empty())
        {
            return Err(unreadable("a shape has at least one line or area"));
        }
        let altitude_mode = match fields.get("altitudeMode").map(Value::as_str) {
            None | Some(Some("absolute")) => AltitudeMode::Absolute,
            Some(Some("clampToGround")) => AltitudeMode::ClampToGround,
            Some(_) => {
                return Err(unreadable(
                    "a shape's `altitudeMode` is `absolute` or `clampToGround`",
                ));
            }
        };
        let height = |name: &str| {
            fields
                .get(name)
                .map(|value| {
                    let height = number(value, name)?;
                    if (MIN_ALT_M..=MAX_ALT_M).contains(&height) {
                        Ok(height)
                    } else {
                        Err(SceneError::Bounds("alt"))
                    }
                })
                .transpose()
        };
        let volume = match (height("floor")?, height("ceiling")?) {
            (None, None) => None,
            (Some(floor), Some(ceiling)) if floor < ceiling => Some((floor, ceiling)),
            _ => {
                return Err(unreadable(
                    "a volume has a `floor` below its `ceiling`, both or neither",
                ));
            }
        };
        Ok(Self {
            geometry,
            altitude_mode,
            volume,
        })
    }

    /// Whether Earth draws it: a volume an area and `absolute`, every position of an
    /// `absolute` shape with its altitude, and each part within [`MAX_SPREAD_DEG`] of its
    /// own middle.
    pub fn check(&self) -> Result<(), SceneError> {
        if self.volume.is_some() {
            if !self.geometry.is_area() {
                return Err(unreadable("only an area is a volume"));
            }
            if self.altitude_mode == AltitudeMode::ClampToGround {
                return Err(unreadable(
                    "a volume is `absolute`: its floor and ceiling are its height",
                ));
            }
        }
        let positions = self.geometry.positions();
        if self.altitude_mode == AltitudeMode::Absolute
            && self.volume.is_none()
            && positions.iter().any(|position| position.alt.is_none())
        {
            return Err(unreadable(
                "every position of an `absolute` shape has its altitude, `[lon, lat, alt]`, except in a volume",
            ));
        }
        // Each part within MAX_SPREAD_DEG of its own middle.
        let least = MAX_SPREAD_DEG.to_radians().cos();
        let circle_reach = match self.geometry {
            Geometry::Circle { radius, .. } => (radius / geo::MEAN_RADIUS_M).cos(),
            _ => 1.0,
        };
        for part in self.geometry.parts() {
            let sum = part.iter().fold([0.0; 3], |sum, position| {
                let d = position.direction();
                [sum[0] + d[0], sum[1] + d[1], sum[2] + d[2]]
            });
            let length = (sum[0] * sum[0] + sum[1] * sum[1] + sum[2] * sum[2]).sqrt();
            let spread = |position: &Position| {
                let d = position.direction();
                (d[0] * sum[0] + d[1] * sum[1] + d[2] * sum[2]) / length
            };
            if length < 1e-9 || part.iter().any(|p| spread(p) * circle_reach < least) {
                return Err(unreadable(
                    "each line and area of a shape lies within 80° of its own middle",
                ));
            }
        }
        Ok(())
    }

    /// Its JSON object.
    pub fn value(&self) -> Value {
        let mut fields = Map::new();
        let (kind, coordinates) = match &self.geometry {
            Geometry::Point(position) => ("Point", Some(position.value())),
            Geometry::LineString(line) => ("LineString", Some(positions_value(line))),
            Geometry::MultiLineString(lines) => ("MultiLineString", Some(rings_value(lines))),
            Geometry::Polygon(rings) => ("Polygon", Some(rings_value(rings))),
            Geometry::MultiPolygon(polygons) => (
                "MultiPolygon",
                Some(Value::Array(
                    polygons.iter().map(|rings| rings_value(rings)).collect(),
                )),
            ),
            Geometry::Circle { center, radius } => {
                fields.insert("center".into(), center.value());
                fields.insert("radius".into(), json!(radius));
                ("Circle", None)
            }
        };
        fields.insert("type".into(), json!(kind));
        if let Some(coordinates) = coordinates {
            fields.insert("coordinates".into(), coordinates);
        }
        if self.altitude_mode == AltitudeMode::ClampToGround {
            fields.insert("altitudeMode".into(), json!("clampToGround"));
        }
        if let Some((floor, ceiling)) = self.volume {
            fields.insert("floor".into(), json!(floor));
            fields.insert("ceiling".into(), json!(ceiling));
        }
        Value::Object(fields)
    }
}

impl Serialize for Shape {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.value().serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for Shape {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        Self::read(&value).map_err(serde::de::Error::custom)
    }
}
