//! Earth's Rhai: the types and functions flights, cameras and scene edits share, so a type
//! or a function means the same in each. Every value Earth gives a script, and every value a
//! script gives Earth, is one of Earth's types registered with Rhai, with its fields and its
//! functions: `Position`, `Shape`, `Feature`, `Model`, `Pose` and `Entity`. Only data that
//! is free-form by its own definition is a map: an entity's `props` and a feature's
//! `properties`. A GeoJSON text is read straight into these types, its numbers never
//! passing through Rhai's values or Serde's, whose numbers a dependency enabling
//! `serde_json`'s `arbitrary_precision` changes.
pub mod runtime;

use rhai::{Array, Dynamic, Engine, EvalAltResult, ImmutableString, Map};
use serde_json::Value;

use crate::{
    AltitudeMode, Entity, EntityId, Geometry, Model, Place, Pose, Position, SceneError, Shape,
    Tint, geo,
};

/// A script's result, or why it failed.
pub type Fallible<T> = Result<T, Box<EvalAltResult>>;

fn fail(error: impl ToString) -> Box<EvalAltResult> {
    error.to_string().into()
}

/// A number a script may have written as an integer.
pub fn number(value: &Dynamic) -> Fallible<f64> {
    value
        .as_float()
        .or_else(|_| value.as_int().map(|value| value as f64))
        .map_err(|kind| fail(format!("a number, not {kind}")))
}

fn optional(value: Option<f64>) -> Dynamic {
    value.map_or(Dynamic::UNIT, Dynamic::from_float)
}

/// Text, or `()` for none.
fn text(value: &Dynamic, what: &str) -> Fallible<Option<String>> {
    if value.is_unit() {
        return Ok(None);
    }
    value
        .clone()
        .into_string()
        .map(Some)
        .map_err(|_| fail(format!("{what} is text or ()")))
}

/// One of Earth's types from a script's value, or `()` for none.
fn typed<T: Clone + Send + Sync + 'static>(value: &Dynamic, what: &str) -> Fallible<Option<T>> {
    if value.is_unit() {
        return Ok(None);
    }
    value
        .clone()
        .try_cast::<T>()
        .map(Some)
        .ok_or_else(|| fail(format!("a {what} or (), not {}", value.type_name())))
}

/// A pose as a script gives or reads it: where, and the attitude.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ScriptPose {
    pub place: Place,
    pub heading: f64,
    pub pitch: f64,
    pub roll: f64,
}

impl ScriptPose {
    /// The script's pose of a pose message.
    pub fn of(pose: &Pose) -> Result<Self, SceneError> {
        Ok(Self {
            place: pose.place()?,
            heading: pose.heading,
            pitch: pose.pitch,
            roll: pose.roll,
        })
    }

    /// The pose message of entity `id` at time `t`, checked against its bounds.
    pub fn message(&self, id: &EntityId, t: f64) -> Result<Pose, SceneError> {
        let (lat, lon, alt, x, y, z) = match self.place {
            Place::Earth { lat, lon, alt } => (Some(lat), Some(lon), Some(alt), None, None, None),
            Place::Parent { x, y, z } => (None, None, None, Some(x), Some(y), Some(z)),
        };
        let pose = Pose {
            id: id.clone(),
            t,
            lat,
            lon,
            alt,
            x,
            y,
            z,
            heading: self.heading,
            pitch: self.pitch,
            roll: self.roll,
        };
        pose.place()?;
        Ok(pose)
    }

    fn value(&self) -> Value {
        let mut fields = serde_json::Map::new();
        let mut put = |name: &str, value: f64| {
            fields.insert(name.to_owned(), json_number(value));
        };
        match self.place {
            Place::Earth { lat, lon, alt } => {
                put("lat", lat);
                put("lon", lon);
                put("alt", alt);
            }
            Place::Parent { x, y, z } => {
                put("x", x);
                put("y", y);
                put("z", z);
            }
        }
        put("heading", self.heading);
        put("pitch", self.pitch);
        put("roll", self.roll);
        Value::Object(fields)
    }
}

/// An entity as a script gives or reads it: its description and its pose.
#[derive(Debug, Clone, PartialEq)]
pub struct ScriptEntity {
    pub entity: Entity,
    pub pose: Option<ScriptPose>,
}

impl ScriptEntity {
    fn value(&self) -> Value {
        let mut value = serde_json::to_value(&self.entity).unwrap_or(Value::Null);
        if let (Value::Object(fields), Some(pose)) = (&mut value, &self.pose) {
            fields.insert("pose".to_owned(), pose.value());
        }
        value
    }
}

/// One feature of a GeoJSON text.
#[derive(Debug, Clone, PartialEq)]
pub struct Feature {
    /// Its place among the text's features.
    pub index: i64,
    /// GeoJSON's `id`: text, a number, or null.
    pub id: Value,
    /// Its geometry as a shape, when it has one Earth reads.
    pub geometry: Option<Shape>,
    /// Why its geometry could not be read.
    pub problem: Option<String>,
    pub properties: serde_json::Map<String, Value>,
}

impl Feature {
    /// Its simplestyle colour as a tint: `marker-color` for a point, `stroke` for a line,
    /// `fill` for an area.
    pub fn tint(&self) -> Option<String> {
        let name = match self.geometry.as_ref().map(|shape| &shape.geometry) {
            Some(Geometry::Point(_)) => "marker-color",
            Some(Geometry::LineString(_) | Geometry::MultiLineString(_)) => "stroke",
            Some(_) => "fill",
            None => return None,
        };
        let colour = self.properties.get(name)?.as_str()?;
        let hex = colour.strip_prefix('#')?;
        let full = match hex.len() {
            3 => hex.chars().flat_map(|c| [c, c]).collect::<String>(),
            _ => hex.to_owned(),
        };
        Tint::parse(&format!("#{full}"))
            .ok()
            .map(|tint| tint.to_string())
    }

    fn value(&self) -> Value {
        serde_json::json!({
            "type": "Feature",
            "id": self.id,
            "geometry": self.geometry.as_ref().map_or(Value::Null, Shape::value),
            "properties": Value::Object(self.properties.clone()),
        })
    }
}

/// The features of a GeoJSON text, whatever its form: a `FeatureCollection`, a `Feature`
/// or a geometry. A `MultiPoint` and a `GeometryCollection` are split into one feature per
/// point or geometry, each keeping its feature's index, id and properties.
pub fn features(text: &str) -> Result<Vec<Feature>, String> {
    let value: Value =
        serde_json::from_str(text).map_err(|error| format!("the text is not JSON: {error}"))?;
    let mut out = Vec::new();
    match value.get("type").and_then(Value::as_str) {
        Some("FeatureCollection") => {
            let features = value
                .get("features")
                .and_then(Value::as_array)
                .ok_or("a FeatureCollection has its `features`")?;
            for (index, feature) in features.iter().enumerate() {
                read_feature(index as i64, feature, &mut out);
            }
        }
        Some("Feature") => read_feature(0, &value, &mut out),
        Some(_) => split(0, &Value::Null, &serde_json::Map::new(), &value, &mut out),
        None => return Err("GeoJSON names its `type`".to_owned()),
    }
    Ok(out)
}

fn read_feature(index: i64, feature: &Value, out: &mut Vec<Feature>) {
    let id = match feature.get("id") {
        Some(id @ (Value::String(_) | Value::Number(_))) => id.clone(),
        _ => Value::Null,
    };
    let properties = feature
        .get("properties")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    let geometry = feature.get("geometry").unwrap_or(&Value::Null);
    split(index, &id, &properties, geometry, out);
}

fn split(
    index: i64,
    id: &Value,
    properties: &serde_json::Map<String, Value>,
    geometry: &Value,
    out: &mut Vec<Feature>,
) {
    let feature = |geometry: Option<Shape>, problem: Option<String>| Feature {
        index,
        id: id.clone(),
        geometry,
        problem,
        properties: properties.clone(),
    };
    if geometry.is_null() {
        out.push(feature(None, None));
        return;
    }
    match geometry.get("type").and_then(Value::as_str) {
        Some("MultiPoint") => match geometry.get("coordinates").and_then(Value::as_array) {
            Some(points) => {
                for point in points {
                    out.push(match Position::read(point) {
                        Ok(position) => feature(Some(shape_with(Geometry::Point(position))), None),
                        Err(error) => feature(None, Some(error.to_string())),
                    });
                }
            }
            None => out.push(feature(
                None,
                Some("a MultiPoint has its `coordinates`".into()),
            )),
        },
        Some("GeometryCollection") => match geometry.get("geometries").and_then(Value::as_array) {
            Some(geometries) => {
                for geometry in geometries {
                    split(index, id, properties, geometry, out);
                }
            }
            None => out.push(feature(
                None,
                Some("a GeometryCollection has its `geometries`".into()),
            )),
        },
        _ => out.push(match Shape::parse(geometry) {
            Ok(shape) => feature(Some(shape), None),
            Err(error) => feature(None, Some(error.to_string())),
        }),
    }
}

/// An `id` made of `text`: its letters, digits, `.`, `_` and `-`, every other character as
/// `-`, at most 64.
pub fn slug(text: &str) -> Result<String, String> {
    let slug: String = text
        .trim()
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-') {
                c
            } else {
                '-'
            }
        })
        .take(64)
        .collect();
    if slug.is_empty() {
        return Err("an id is made of some text".to_owned());
    }
    Ok(slug)
}

fn cross(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

fn dot(a: [f64; 3], b: [f64; 3]) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

/// The angle between two unit directions, radians.
fn angle(a: [f64; 3], b: [f64; 3]) -> f64 {
    dot(cross(a, b), cross(a, b)).sqrt().atan2(dot(a, b))
}

/// The positions of a line kept by Douglas and Peucker's simplification on the sphere: each
/// dropped one lies within `metres` of the great circle through the kept ones around it.
/// The ends stay.
fn simplify_line(line: &[Position], metres: f64) -> Vec<Position> {
    if line.len() < 3 {
        return line.to_vec();
    }
    let tolerance = metres / geo::MEAN_RADIUS_M;
    let dirs: Vec<[f64; 3]> = line.iter().map(Position::direction).collect();
    // How far, radians, a direction lies from the great circle through two others.
    let off = |p: [f64; 3], a: [f64; 3], b: [f64; 3]| {
        let normal = cross(a, b);
        let length = dot(normal, normal).sqrt();
        if length < 1e-15 {
            return angle(p, a);
        }
        (dot(p, normal) / length).abs().min(1.0).asin()
    };
    let mut keep = vec![false; line.len()];
    keep[0] = true;
    keep[line.len() - 1] = true;
    let mut spans = vec![(0, line.len() - 1)];
    while let Some((first, last)) = spans.pop() {
        let farthest = (first + 1..last)
            .map(|k| (k, off(dirs[k], dirs[first], dirs[last])))
            .max_by(|a, b| a.1.total_cmp(&b.1));
        if let Some((k, distance)) = farthest
            && distance > tolerance
        {
            keep[k] = true;
            spans.push((first, k));
            spans.push((k, last));
        }
    }
    line.iter()
        .zip(keep)
        .filter_map(|(position, kept)| kept.then_some(*position))
        .collect()
}

/// A ring simplified, or `None` when it would no longer enclose an area.
fn simplify_ring(ring: &[Position], metres: f64) -> Option<Vec<Position>> {
    let kept = simplify_line(ring, metres);
    (kept.len() >= 4).then_some(kept)
}

/// A polygon's rings simplified: holes too small are dropped, and the polygon is when its
/// outline is.
fn simplify_polygon(rings: &[Vec<Position>], metres: f64) -> Option<Vec<Vec<Position>>> {
    let (outline, holes) = rings.split_first()?;
    let mut kept = vec![simplify_ring(outline, metres)?];
    kept.extend(holes.iter().filter_map(|hole| simplify_ring(hole, metres)));
    Some(kept)
}

/// The shape simplified to `metres`; a shape that would lose every part is kept whole.
pub fn simplify(shape: &Shape, metres: f64) -> Shape {
    let geometry = match &shape.geometry {
        Geometry::LineString(line) => Some(Geometry::LineString(simplify_line(line, metres))),
        Geometry::MultiLineString(lines) => Some(Geometry::MultiLineString(
            lines
                .iter()
                .map(|line| simplify_line(line, metres))
                .collect(),
        )),
        Geometry::Polygon(rings) => simplify_polygon(rings, metres).map(Geometry::Polygon),
        Geometry::MultiPolygon(polygons) => {
            let kept: Vec<_> = polygons
                .iter()
                .filter_map(|rings| simplify_polygon(rings, metres))
                .collect();
            (!kept.is_empty()).then_some(Geometry::MultiPolygon(kept))
        }
        Geometry::Point(_) | Geometry::Circle { .. } => None,
    };
    match geometry {
        Some(geometry) => Shape {
            geometry,
            ..shape.clone()
        },
        None => shape.clone(),
    }
}

/// Areas into one `MultiPolygon`, or lines into one `MultiLineString`, all of one altitude
/// mode and height.
pub fn combine(shapes: &[Shape]) -> Result<Shape, String> {
    let first = shapes.first().ok_or("combine takes at least one shape")?;
    let mut areas = Vec::new();
    let mut lines = Vec::new();
    for shape in shapes {
        if shape.altitude_mode != first.altitude_mode || shape.volume != first.volume {
            return Err("combined shapes share one altitude mode, floor and ceiling".to_owned());
        }
        match &shape.geometry {
            Geometry::Polygon(rings) => areas.push(rings.clone()),
            Geometry::MultiPolygon(polygons) => areas.extend(polygons.iter().cloned()),
            Geometry::LineString(line) => lines.push(line.clone()),
            Geometry::MultiLineString(more) => lines.extend(more.iter().cloned()),
            Geometry::Point(_) | Geometry::Circle { .. } => {
                return Err("combine takes polygons or lines, not points or circles".to_owned());
            }
        }
    }
    let geometry = match (areas.is_empty(), lines.is_empty()) {
        (false, true) => Geometry::MultiPolygon(areas),
        (true, false) => Geometry::MultiLineString(lines),
        _ => return Err("combine takes areas or lines, not both".to_owned()),
    };
    Ok(Shape {
        geometry,
        altitude_mode: first.altitude_mode,
        volume: first.volume,
    })
}

fn positions_of(points: &Array) -> Fallible<Vec<Position>> {
    points
        .iter()
        .map(|point| {
            point
                .clone()
                .try_cast::<Position>()
                .ok_or_else(|| fail(format!("a Position, not {}", point.type_name())))
        })
        .collect()
}

/// A ring of positions, closed by repeating its first.
fn ring(points: &Array) -> Fallible<Vec<Position>> {
    let mut ring = positions_of(points)?;
    if let (Some(first), Some(last)) = (ring.first().copied(), ring.last())
        && (first.lat, first.lon) != (last.lat, last.lon)
    {
        ring.push(first);
    }
    Ok(ring)
}

fn checked_position(lat: f64, lon: f64, alt: Option<f64>) -> Fallible<Position> {
    let value = match alt {
        Some(alt) => serde_json::json!([lon, lat, alt]),
        None => serde_json::json!([lon, lat]),
    };
    Position::read(&value).map_err(fail)
}

fn shape_with(geometry: Geometry) -> Shape {
    Shape {
        geometry,
        altitude_mode: AltitudeMode::Absolute,
        volume: None,
    }
}

fn every_position(shape: &mut Shape, mut change: impl FnMut(&mut Position)) {
    match &mut shape.geometry {
        Geometry::Point(position)
        | Geometry::Circle {
            center: position, ..
        } => change(position),
        Geometry::LineString(line) => line.iter_mut().for_each(change),
        Geometry::MultiLineString(lines) | Geometry::Polygon(lines) => {
            lines.iter_mut().flatten().for_each(change);
        }
        Geometry::MultiPolygon(polygons) => {
            polygons.iter_mut().flatten().flatten().for_each(change);
        }
    }
}

fn register_position(engine: &mut Engine) {
    engine
        .register_type_with_name::<Position>("Position")
        .register_fn(
            "position",
            |lat: Dynamic, lon: Dynamic| -> Fallible<Position> {
                checked_position(number(&lat)?, number(&lon)?, None)
            },
        )
        .register_fn(
            "position",
            |lat: Dynamic, lon: Dynamic, alt: Dynamic| -> Fallible<Position> {
                checked_position(number(&lat)?, number(&lon)?, Some(number(&alt)?))
            },
        )
        .register_get("lat", |p: &mut Position| p.lat)
        .register_get("lon", |p: &mut Position| p.lon)
        .register_get("alt", |p: &mut Position| optional(p.alt))
        .register_set("lat", |p: &mut Position, lat: Dynamic| -> Fallible<()> {
            *p = checked_position(number(&lat)?, p.lon, p.alt)?;
            Ok(())
        })
        .register_set("lon", |p: &mut Position, lon: Dynamic| -> Fallible<()> {
            *p = checked_position(p.lat, number(&lon)?, p.alt)?;
            Ok(())
        })
        .register_set("alt", |p: &mut Position, alt: Dynamic| -> Fallible<()> {
            let alt = if alt.is_unit() {
                None
            } else {
                Some(number(&alt)?)
            };
            *p = checked_position(p.lat, p.lon, alt)?;
            Ok(())
        })
        .register_fn("to_string", |p: &mut Position| p.value().to_string())
        .register_fn("to_debug", |p: &mut Position| {
            format!("Position{}", p.value())
        });
}

fn register_measures(engine: &mut Engine) {
    engine
        .register_fn(
            "destination",
            |from: Position, bearing: Dynamic, metres: Dynamic| -> Fallible<Position> {
                let (lat, lon) =
                    geo::destination(from.lat, from.lon, number(&bearing)?, number(&metres)?);
                checked_position(lat, lon, from.alt)
            },
        )
        .register_fn(
            "destination",
            |lat: Dynamic, lon: Dynamic, bearing: Dynamic, metres: Dynamic| -> Fallible<Position> {
                let (lat, lon) = geo::destination(
                    number(&lat)?,
                    number(&lon)?,
                    number(&bearing)?,
                    number(&metres)?,
                );
                checked_position(lat, lon, None)
            },
        )
        .register_fn("bearing", |a: Position, b: Position| {
            geo::bearing(a.lat, a.lon, b.lat, b.lon)
        })
        .register_fn(
            "bearing",
            |lat: Dynamic, lon: Dynamic, to_lat: Dynamic, to_lon: Dynamic| -> Fallible<f64> {
                Ok(geo::bearing(
                    number(&lat)?,
                    number(&lon)?,
                    number(&to_lat)?,
                    number(&to_lon)?,
                ))
            },
        )
        .register_fn("distance", |a: Position, b: Position| {
            geo::distance(a.lat, a.lon, b.lat, b.lon)
        })
        .register_fn(
            "distance",
            |lat: Dynamic, lon: Dynamic, to_lat: Dynamic, to_lon: Dynamic| -> Fallible<f64> {
                Ok(geo::distance(
                    number(&lat)?,
                    number(&lon)?,
                    number(&to_lat)?,
                    number(&to_lon)?,
                ))
            },
        );
}

fn register_shape(engine: &mut Engine) {
    engine
        .register_type_with_name::<Shape>("Shape")
        .register_fn("point", |at: Position| shape_with(Geometry::Point(at)))
        .register_fn("line", |points: Array| -> Fallible<Shape> {
            Ok(shape_with(Geometry::LineString(positions_of(&points)?)))
        })
        .register_fn("polygon", |outline: Array| -> Fallible<Shape> {
            Ok(shape_with(Geometry::Polygon(vec![ring(&outline)?])))
        })
        .register_fn(
            "polygon",
            |outline: Array, holes: Array| -> Fallible<Shape> {
                let mut rings = vec![ring(&outline)?];
                for hole in holes {
                    let hole = hole
                        .try_cast::<Array>()
                        .ok_or_else(|| fail("a polygon's holes are arrays of Positions"))?;
                    rings.push(ring(&hole)?);
                }
                Ok(shape_with(Geometry::Polygon(rings)))
            },
        )
        .register_fn(
            "circle",
            |centre: Position, radius: Dynamic| -> Fallible<Shape> {
                Ok(shape_with(Geometry::Circle {
                    center: centre,
                    radius: number(&radius)?,
                }))
            },
        )
        .register_fn("combine", |shapes: Array| -> Fallible<Shape> {
            let shapes: Vec<Shape> = shapes
                .iter()
                .map(|shape| {
                    shape
                        .clone()
                        .try_cast::<Shape>()
                        .ok_or_else(|| fail(format!("a Shape, not {}", shape.type_name())))
                })
                .collect::<Fallible<_>>()?;
            combine(&shapes).map_err(fail)
        })
        .register_fn("ground", |shape: &mut Shape| Shape {
            altitude_mode: AltitudeMode::ClampToGround,
            ..shape.clone()
        })
        .register_fn(
            "volume",
            |shape: &mut Shape, floor: Dynamic, ceiling: Dynamic| -> Fallible<Shape> {
                Ok(Shape {
                    volume: Some((number(&floor)?, number(&ceiling)?)),
                    altitude_mode: AltitudeMode::Absolute,
                    ..shape.clone()
                })
            },
        )
        .register_fn(
            "with_alt",
            |shape: &mut Shape, metres: Dynamic| -> Fallible<Shape> {
                let alt = number(&metres)?;
                let mut changed = shape.clone();
                every_position(&mut changed, |position| position.alt = Some(alt));
                Ok(changed)
            },
        )
        .register_fn(
            "simplify",
            |shape: &mut Shape, metres: Dynamic| -> Fallible<Shape> {
                Ok(simplify(shape, number(&metres)?.max(0.0)))
            },
        )
        .register_get("kind", |shape: &mut Shape| shape.geometry.kind().to_owned())
        .register_get("positions", |shape: &mut Shape| -> Array {
            shape
                .geometry
                .positions()
                .into_iter()
                .map(Dynamic::from)
                .collect()
        })
        .register_get("parts", |shape: &mut Shape| {
            shape.geometry.parts().len() as i64
        })
        .register_get("altitude_mode", |shape: &mut Shape| {
            match shape.altitude_mode {
                AltitudeMode::Absolute => "absolute",
                AltitudeMode::ClampToGround => "clampToGround",
            }
            .to_owned()
        })
        .register_get("floor", |shape: &mut Shape| {
            optional(shape.volume.map(|v| v.0))
        })
        .register_get("ceiling", |shape: &mut Shape| {
            optional(shape.volume.map(|v| v.1))
        })
        .register_get("bytes", |shape: &mut Shape| {
            shape.value().to_string().len() as i64
        })
        .register_get("problem", |shape: &mut Shape| {
            shape.problem().map_or(Dynamic::UNIT, Dynamic::from)
        })
        .register_fn("to_string", |shape: &mut Shape| shape.value().to_string())
        .register_fn("to_debug", |shape: &mut Shape| {
            format!("Shape{}", shape.value())
        });
}

fn register_feature(engine: &mut Engine) {
    engine
        .register_type_with_name::<Feature>("Feature")
        .register_fn("geojson", |text: ImmutableString| -> Fallible<Array> {
            Ok(features(&text)
                .map_err(fail)?
                .into_iter()
                .map(Dynamic::from)
                .collect())
        })
        .register_get("index", |f: &mut Feature| f.index)
        .register_get("id", |f: &mut Feature| dynamic(&f.id))
        .register_get("geometry", |f: &mut Feature| {
            f.geometry.clone().map_or(Dynamic::UNIT, Dynamic::from)
        })
        .register_get("problem", |f: &mut Feature| {
            f.problem.clone().map_or(Dynamic::UNIT, Dynamic::from)
        })
        .register_get("properties", |f: &mut Feature| {
            dynamic(&Value::Object(f.properties.clone()))
        })
        .register_get("tint", |f: &mut Feature| {
            f.tint().map_or(Dynamic::UNIT, Dynamic::from)
        })
        .register_get("title", |f: &mut Feature| {
            f.properties
                .get("title")
                .and_then(Value::as_str)
                .map_or(Dynamic::UNIT, |title| Dynamic::from(title.to_owned()))
        })
        .register_fn("to_string", |f: &mut Feature| f.value().to_string())
        .register_fn("to_debug", |f: &mut Feature| {
            format!("Feature{}", f.value())
        });
}

fn register_model(engine: &mut Engine) {
    engine
        .register_type_with_name::<Model>("Model")
        .register_fn("model", |url: &str| -> Fallible<Model> {
            Model::new(url).map_err(fail)
        })
        .register_get("url", |m: &mut Model| m.url().to_owned())
        .register_fn("to_string", |m: &mut Model| m.url().to_owned())
        .register_fn("to_debug", |m: &mut Model| format!("Model({})", m.url()));
}

/// Set a pose's heading, pitch or roll, within its bounds.
fn attitude(pose: &mut ScriptPose, name: &str, value: &Dynamic) -> Fallible<()> {
    let value = number(value)?;
    let (low, high) = match name {
        "heading" => (-360.0, 360.0),
        "pitch" => (-90.0, 90.0),
        _ => (-180.0, 180.0),
    };
    if !(low..=high).contains(&value) {
        return Err(fail(format!("a pose's `{name}` is out of its bounds")));
    }
    match name {
        "heading" => pose.heading = value,
        "pitch" => pose.pitch = value,
        _ => pose.roll = value,
    }
    Ok(())
}

/// A pose's place at the Earth's level, from a position, on the ellipsoid without an
/// altitude.
fn earth(at: &Position) -> Place {
    Place::Earth {
        lat: at.lat,
        lon: at.lon,
        alt: at.alt.unwrap_or(0.0),
    }
}

fn level(place: Place) -> ScriptPose {
    ScriptPose {
        place,
        heading: 0.0,
        pitch: 0.0,
        roll: 0.0,
    }
}

fn register_pose(engine: &mut Engine) {
    engine
        .register_type_with_name::<ScriptPose>("Pose")
        .register_fn("pose", |at: Position| level(earth(&at)))
        .register_fn(
            "pose",
            |at: Position,
             heading: Dynamic,
             pitch: Dynamic,
             roll: Dynamic|
             -> Fallible<ScriptPose> {
                let mut pose = level(earth(&at));
                attitude(&mut pose, "heading", &heading)?;
                attitude(&mut pose, "pitch", &pitch)?;
                attitude(&mut pose, "roll", &roll)?;
                Ok(pose)
            },
        )
        .register_fn(
            "pose",
            |x: Dynamic, y: Dynamic, z: Dynamic| -> Fallible<ScriptPose> {
                let offset = |value: &Dynamic| -> Fallible<f64> {
                    let value = number(value)?;
                    if (-crate::MAX_OFFSET_M..=crate::MAX_OFFSET_M).contains(&value) {
                        Ok(value)
                    } else {
                        Err(fail("an offset from a parent is within 100 km"))
                    }
                };
                Ok(level(Place::Parent {
                    x: offset(&x)?,
                    y: offset(&y)?,
                    z: offset(&z)?,
                }))
            },
        )
        .register_get("position", |pose: &mut ScriptPose| match pose.place {
            Place::Earth { lat, lon, alt } => Dynamic::from(Position {
                lat,
                lon,
                alt: Some(alt),
            }),
            Place::Parent { .. } => Dynamic::UNIT,
        })
        .register_set("position", |pose: &mut ScriptPose, at: Position| {
            pose.place = earth(&at);
        })
        .register_get("x", |pose: &mut ScriptPose| match pose.place {
            Place::Parent { x, .. } => Dynamic::from_float(x),
            Place::Earth { .. } => Dynamic::UNIT,
        })
        .register_get("y", |pose: &mut ScriptPose| match pose.place {
            Place::Parent { y, .. } => Dynamic::from_float(y),
            Place::Earth { .. } => Dynamic::UNIT,
        })
        .register_get("z", |pose: &mut ScriptPose| match pose.place {
            Place::Parent { z, .. } => Dynamic::from_float(z),
            Place::Earth { .. } => Dynamic::UNIT,
        })
        .register_get("heading", |pose: &mut ScriptPose| pose.heading)
        .register_get("pitch", |pose: &mut ScriptPose| pose.pitch)
        .register_get("roll", |pose: &mut ScriptPose| pose.roll)
        .register_set("heading", |pose: &mut ScriptPose, value: Dynamic| {
            attitude(pose, "heading", &value)
        })
        .register_set("pitch", |pose: &mut ScriptPose, value: Dynamic| {
            attitude(pose, "pitch", &value)
        })
        .register_set("roll", |pose: &mut ScriptPose, value: Dynamic| {
            attitude(pose, "roll", &value)
        })
        .register_fn("to_string", |pose: &mut ScriptPose| {
            pose.value().to_string()
        })
        .register_fn("to_debug", |pose: &mut ScriptPose| {
            format!("Pose{}", pose.value())
        });
}

/// Change an entity's description and check it, its shape's drawing aside, which `put`
/// and `problem` check.
fn set_entity(entity: &mut ScriptEntity, change: impl FnOnce(&mut Entity)) -> Fallible<()> {
    let mut changed = entity.entity.clone();
    change(&mut changed);
    let shape = changed.shape.take();
    let checked = changed.checked().map_err(fail)?;
    entity.entity = Entity { shape, ..checked };
    Ok(())
}

fn register_entity(engine: &mut Engine) {
    engine
        .register_type_with_name::<ScriptEntity>("Entity")
        .register_fn("entity", |id: &str| -> Fallible<ScriptEntity> {
            Ok(ScriptEntity {
                entity: Entity::new(EntityId::parse(id).map_err(fail)?),
                pose: None,
            })
        })
        .register_get("id", |e: &mut ScriptEntity| e.entity.id.to_string())
        .register_get("label", |e: &mut ScriptEntity| {
            e.entity.label.clone().map_or(Dynamic::UNIT, Dynamic::from)
        })
        .register_set(
            "label",
            |e: &mut ScriptEntity, label: Dynamic| -> Fallible<()> {
                let label = text(&label, "a label")?;
                set_entity(e, |entity| entity.label = label)
            },
        )
        .register_get("tint", |e: &mut ScriptEntity| {
            e.entity
                .tint
                .map_or(Dynamic::UNIT, |tint| Dynamic::from(tint.to_string()))
        })
        .register_set(
            "tint",
            |e: &mut ScriptEntity, tint: Dynamic| -> Fallible<()> {
                e.entity.tint = text(&tint, "a tint")?
                    .map(|tint| Tint::parse(&tint))
                    .transpose()
                    .map_err(fail)?;
                Ok(())
            },
        )
        .register_get("model", |e: &mut ScriptEntity| {
            e.entity.model.clone().map_or(Dynamic::UNIT, Dynamic::from)
        })
        .register_set(
            "model",
            |e: &mut ScriptEntity, model: Dynamic| -> Fallible<()> {
                let model = typed::<Model>(&model, "Model")?;
                set_entity(e, |entity| entity.model = model)
            },
        )
        .register_get("shape", |e: &mut ScriptEntity| {
            e.entity.shape.clone().map_or(Dynamic::UNIT, Dynamic::from)
        })
        .register_set(
            "shape",
            |e: &mut ScriptEntity, shape: Dynamic| -> Fallible<()> {
                let shape = typed::<Shape>(&shape, "Shape")?;
                if shape.is_some() && (e.entity.model.is_some() || e.entity.parent.is_some()) {
                    return Err(fail(SceneError::ShapeAlone));
                }
                e.entity.shape = shape;
                Ok(())
            },
        )
        .register_get("parent", |e: &mut ScriptEntity| {
            e.entity
                .parent
                .as_ref()
                .map_or(Dynamic::UNIT, |parent| Dynamic::from(parent.to_string()))
        })
        .register_set(
            "parent",
            |e: &mut ScriptEntity, parent: Dynamic| -> Fallible<()> {
                let parent = text(&parent, "a parent")?
                    .map(EntityId::parse)
                    .transpose()
                    .map_err(fail)?;
                set_entity(e, |entity| entity.parent = parent)
            },
        )
        .register_get("pose", |e: &mut ScriptEntity| {
            e.pose.map_or(Dynamic::UNIT, Dynamic::from)
        })
        .register_set(
            "pose",
            |e: &mut ScriptEntity, pose: Dynamic| -> Fallible<()> {
                e.pose = typed::<ScriptPose>(&pose, "Pose")?;
                Ok(())
            },
        )
        .register_get("props", |e: &mut ScriptEntity| {
            dynamic(&Value::Object(e.entity.props.clone()))
        })
        .register_set(
            "props",
            |e: &mut ScriptEntity, props: Map| -> Fallible<()> {
                let Value::Object(props) = json(&Dynamic::from_map(props))? else {
                    return Err(fail("props are a map"));
                };
                set_entity(e, |entity| entity.props = props)
            },
        )
        .register_fn("to_string", |e: &mut ScriptEntity| e.value().to_string())
        .register_fn("to_debug", |e: &mut ScriptEntity| {
            format!("Entity{}", e.value())
        });
}

/// Register Earth's types, their functions, `geojson`, `slug` and the measures.
pub fn register(engine: &mut Engine) {
    register_position(engine);
    register_measures(engine);
    register_shape(engine);
    register_feature(engine);
    register_model(engine);
    register_pose(engine);
    register_entity(engine);
    engine.register_fn("slug", |text: &str| -> Fallible<String> {
        slug(text).map_err(fail)
    });
}

/// The entity a script gave: one of Earth's `Entity` values, its description checked, its
/// shape's drawing among it.
pub fn entity_of(value: &Dynamic) -> Fallible<ScriptEntity> {
    let entity = value
        .clone()
        .try_cast::<ScriptEntity>()
        .ok_or_else(|| fail(format!("an Entity, not {}", value.type_name())))?;
    let checked = entity.entity.clone().checked().map_err(fail)?;
    Ok(ScriptEntity {
        entity: checked,
        pose: entity.pose,
    })
}

/// The pose a script gave: one of Earth's `Pose` values.
pub fn pose_of(value: &Dynamic) -> Fallible<ScriptPose> {
    value
        .clone()
        .try_cast::<ScriptPose>()
        .ok_or_else(|| fail(format!("a Pose, not {}", value.type_name())))
}

fn json_number(value: f64) -> Value {
    serde_json::Number::from_f64(value).map_or(Value::Null, Value::Number)
}

/// A JSON value as Rhai's maps, arrays and numbers: for free-form data, `props` and
/// `properties`, alone.
pub fn dynamic(value: &Value) -> Dynamic {
    match value {
        Value::Null => Dynamic::UNIT,
        Value::Bool(flag) => (*flag).into(),
        Value::Number(number) => match number.as_i64() {
            Some(int) => int.into(),
            None => number.as_f64().unwrap_or(f64::NAN).into(),
        },
        Value::String(text) => text.clone().into(),
        Value::Array(items) => Dynamic::from_array(items.iter().map(dynamic).collect()),
        Value::Object(fields) => {
            let mut map = Map::new();
            for (key, value) in fields {
                map.insert(key.as_str().into(), dynamic(value));
            }
            map.into()
        }
    }
}

/// A Rhai value as JSON: Earth's types as their GeoJSON or message form, and `()`, booleans,
/// numbers, text, arrays and maps as themselves.
pub fn json(value: &Dynamic) -> Fallible<Value> {
    if value.is_unit() {
        return Ok(Value::Null);
    }
    if let Some(position) = value.read_lock::<Position>() {
        return Ok(position.value());
    }
    if let Some(shape) = value.read_lock::<Shape>() {
        return Ok(shape.value());
    }
    if let Some(feature) = value.read_lock::<Feature>() {
        return Ok(feature.value());
    }
    if let Some(model) = value.read_lock::<Model>() {
        return serde_json::to_value(&*model).map_err(fail);
    }
    if let Some(pose) = value.read_lock::<ScriptPose>() {
        return Ok(pose.value());
    }
    if let Some(entity) = value.read_lock::<ScriptEntity>() {
        return Ok(entity.value());
    }
    if let Ok(flag) = value.as_bool() {
        return Ok(Value::Bool(flag));
    }
    if let Ok(int) = value.as_int() {
        return Ok(Value::from(int));
    }
    if let Ok(float) = value.as_float() {
        return serde_json::Number::from_f64(float)
            .map(Value::Number)
            .ok_or_else(|| fail("a number is finite"));
    }
    if let Some(text) = value.read_lock::<ImmutableString>() {
        return Ok(Value::String(text.to_string()));
    }
    if let Ok(c) = value.as_char() {
        return Ok(Value::String(c.to_string()));
    }
    if let Some(array) = value.read_lock::<Array>() {
        return array
            .iter()
            .map(json)
            .collect::<Fallible<Vec<_>>>()
            .map(Value::Array);
    }
    if let Some(map) = value.read_lock::<Map>() {
        let mut fields = serde_json::Map::new();
        for (key, value) in map.iter() {
            fields.insert(key.to_string(), json(value)?);
        }
        return Ok(Value::Object(fields));
    }
    Err(fail(format!("a {} is not data", value.type_name())))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn engine() -> Engine {
        let mut engine = Engine::new();
        register(&mut engine);
        engine
    }

    fn run<T: Clone + Send + Sync + 'static>(source: &str) -> T {
        engine()
            .eval::<T>(source)
            .unwrap_or_else(|error| panic!("{source}: {error}"))
    }

    fn with_text<T: Clone + Send + Sync + 'static>(text: &str, source: &str) -> T {
        let mut scope = rhai::Scope::new();
        scope.push_constant("text", text.to_owned());
        engine()
            .eval_with_scope::<T>(&mut scope, source)
            .unwrap_or_else(|error| panic!("{source}: {error}"))
    }

    const COUNTY: &str = include_str!("../tests/data/stockholm-county.geojson");
    const COUNTRIES: &str = include_str!("../tests/data/countries-fiji-russia-sweden.geojson");
    const PLACES: &str = include_str!("../tests/data/places-nordic.geojson");

    #[test]
    fn positions_and_the_measures_are_typed() {
        let measured = run::<Array>(
            r#"
            let a = position(59.3278, 18.0552);
            let b = destination(a, 135.0, 1500);
            [type_of(a), type_of(b), bearing(a, b), distance(a, b),
             distance(a.lat, a.lon, b.lat, b.lon), b.alt]
            "#,
        );
        assert_eq!(measured[0].clone().into_string().unwrap(), "Position");
        assert_eq!(measured[1].clone().into_string().unwrap(), "Position");
        assert!((measured[2].as_float().unwrap() - 135.0).abs() < 1e-6);
        assert!((measured[3].as_float().unwrap() - 1500.0).abs() < 1e-6);
        assert!((measured[4].as_float().unwrap() - 1500.0).abs() < 1e-6);
        assert!(measured[5].is_unit(), "no altitude reads ()");
        let refused = engine().eval::<Dynamic>("position(91, 0)").unwrap_err();
        assert!(refused.to_string().contains("latitude"), "{refused}");
        let refused = engine()
            .eval::<Dynamic>("let p = position(1, 2);\np.lon = 200;")
            .unwrap_err();
        assert!(refused.to_string().contains("line 2"), "{refused}");
    }

    #[test]
    fn each_shape_builder_gives_a_typed_shape_earth_draws() {
        let shapes = run::<Array>(
            r#"
            let a = position(59.32, 18.05, 600.0);
            [
                line([a, position(59.33, 18.09, 650.0)]),
                polygon([position(59.3, 18.0, 500), position(59.3, 18.1, 500), position(59.35, 18.1, 500)]),
                polygon([position(59.3, 18.0), position(59.3, 18.1), position(59.35, 18.1)],
                        [[position(59.31, 18.06), position(59.31, 18.08), position(59.32, 18.07)]]).ground(),
                circle(position(59.6519, 17.9186), 9000).volume(-100, 1200),
                point(position(59.3275, 18.0546)).ground(),
            ]
            "#,
        );
        let shapes: Vec<Shape> = shapes
            .into_iter()
            .map(|shape| shape.try_cast::<Shape>().expect("a Shape"))
            .collect();
        for shape in &shapes {
            assert_eq!(shape.problem(), None, "{shape:?}");
        }
        let Geometry::Polygon(rings) = &shapes[1].geometry else {
            panic!("a polygon")
        };
        assert_eq!(rings[0].len(), 4, "the ring closes itself");
        assert_eq!(shapes[2].altitude_mode, AltitudeMode::ClampToGround);
        assert_eq!(shapes[3].volume, Some((-100.0, 1200.0)));
        assert!(matches!(shapes[4].geometry, Geometry::Point(_)));
        let read = run::<Array>(
            r#"let s = circle(position(59.6, 17.9), 9000).volume(-100, 1200);
               [s.kind, s.parts, s.altitude_mode, s.floor, s.ceiling, s.problem]"#,
        );
        assert_eq!(read[0].clone().into_string().unwrap(), "Circle");
        assert_eq!(read[1].as_int().unwrap(), 1);
        assert_eq!(read[3].as_float().unwrap(), -100.0);
        assert!(read[5].is_unit());
        // A line without heights is not drawn in the air, and says why.
        let problem = run::<String>("line([position(59.3, 18.0), position(59.3, 18.1)]).problem");
        assert!(problem.contains("altitude"), "{problem}");
        // Only Positions make a shape.
        assert!(
            engine()
                .eval::<Dynamic>("line([[18.0, 59.3, 1.0], [18.1, 59.3, 1.0]])")
                .is_err()
        );
    }

    #[test]
    fn natural_earth_s_county_reads_as_a_typed_feature_and_draws_on_the_ground() {
        let read = with_text::<Array>(
            COUNTY,
            r#"let features = geojson(text);
               let f = features[0];
               [features.len(), type_of(f), type_of(f.geometry), f.geometry.kind,
                f.properties.name, f.index, f.geometry.problem, f.geometry.ground().problem,
                f.geometry.positions.len()]"#,
        );
        assert_eq!(read[0].as_int().unwrap(), 1);
        assert_eq!(read[1].clone().into_string().unwrap(), "Feature");
        assert_eq!(read[2].clone().into_string().unwrap(), "Shape");
        assert_eq!(read[3].clone().into_string().unwrap(), "MultiPolygon");
        assert_eq!(read[4].clone().into_string().unwrap(), "Stockholm");
        assert_eq!(read[5].as_int().unwrap(), 0);
        assert!(
            !read[6].is_unit(),
            "without heights it is not drawn in the air"
        );
        assert!(read[7].is_unit(), "on the ground it is");
        assert_eq!(read[8].as_int().unwrap(), 902);
    }

    #[test]
    fn countries_across_the_antimeridian_and_wide_ones_say_whether_they_draw() {
        let read = with_text::<Array>(
            COUNTRIES,
            r#"let out = [];
               for f in geojson(text) {
                   out.push([f.properties.ADMIN, f.geometry.ground().problem]);
               }
               out"#,
        );
        let verdicts: Vec<(String, bool)> = read
            .into_iter()
            .map(|pair| {
                let pair = pair.try_cast::<Array>().unwrap();
                (pair[0].clone().into_string().unwrap(), pair[1].is_unit())
            })
            .collect();
        assert!(
            verdicts.contains(&("Fiji".to_owned(), true)),
            "Fiji's islands each lie within 80° of their own middle: {verdicts:?}"
        );
        assert!(
            verdicts.contains(&("Sweden".to_owned(), true)),
            "{verdicts:?}"
        );
        let russia = verdicts.iter().find(|(name, _)| name == "Russia").unwrap();
        let mainland = features(COUNTRIES)
            .unwrap()
            .into_iter()
            .find(|f| f.properties.get("ADMIN").and_then(Value::as_str) == Some("Russia"));
        let problem = mainland
            .and_then(|f| f.geometry)
            .map(|shape| Shape {
                altitude_mode: AltitudeMode::ClampToGround,
                ..shape
            })
            .and_then(|shape| shape.problem());
        assert_eq!(
            russia.1,
            problem.is_none(),
            "the script's verdict is the check's"
        );
    }

    #[test]
    fn places_are_points_and_every_form_of_geojson_reads_as_features() {
        let names = with_text::<Array>(
            PLACES,
            r#"let out = [];
               for f in geojson(text) {
                   let shape = f.geometry.ground();
                   if shape.kind == "Point" && shape.problem == () { out.push(slug(f.properties.name)); }
               }
               out"#,
        );
        let names: Vec<String> = names
            .into_iter()
            .map(|n| n.into_string().unwrap())
            .collect();
        assert_eq!(names.len(), 5);
        assert!(names.contains(&"Reykjav-k".to_owned()), "{names:?}");
        assert!(names.contains(&"K-benhavn".to_owned()), "{names:?}");
        let forms = [
            (
                r#"{"type":"Polygon","coordinates":[[[18,59],[18.1,59],[18.1,59.1],[18,59]]]}"#,
                1,
            ),
            (
                r##"{"type":"Feature","id":7,"properties":{"fill":"#f00"},"geometry":{"type":"Polygon","coordinates":[[[18,59],[18.1,59],[18.1,59.1],[18,59]]]}}"##,
                1,
            ),
            (
                r#"{"type":"MultiPoint","coordinates":[[18,59],[18.1,59],[18.2,59]]}"#,
                3,
            ),
            (
                r#"{"type":"Feature","properties":{},"geometry":{"type":"GeometryCollection","geometries":[{"type":"Point","coordinates":[18,59]},{"type":"LineString","coordinates":[[18,59],[18.1,59]]}]}}"#,
                2,
            ),
            (r#"{"type":"Feature","properties":{},"geometry":null}"#, 1),
            (
                r#"{"type":"Feature","properties":{},"geometry":{"type":"Polygon","coordinates":[[[18,59],[18.1,59],[18,59]]]}}"#,
                1,
            ),
        ];
        for (text, count) in forms {
            assert_eq!(features(text).unwrap().len(), count, "{text}");
        }
        let feature = &features(forms[1].0).unwrap()[0];
        assert_eq!(feature.id, Value::from(7));
        assert_eq!(
            feature.tint().as_deref(),
            Some("#ff0000"),
            "simplestyle's `fill`"
        );
        let open = &features(forms[5].0).unwrap()[0];
        assert!(
            open.geometry.is_none() && open.problem.is_some(),
            "an open ring says why"
        );
        assert!(features("[1, 2]").is_err());
    }

    #[test]
    fn simplify_keeps_the_county_whole_with_fewer_positions_and_combine_joins_areas() {
        let read = with_text::<Array>(
            COUNTY,
            r#"let county = geojson(text)[0].geometry.ground();
               let coarse = county.simplify(500);
               let fine = county.simplify(0.001);
               let both = combine([coarse, coarse]);
               [county.positions.len(), coarse.positions.len(), fine.positions.len(),
                coarse.problem, both.kind, both.parts, coarse.bytes < county.bytes]"#,
        );
        let (all, coarse, fine) = (
            read[0].as_int().unwrap(),
            read[1].as_int().unwrap(),
            read[2].as_int().unwrap(),
        );
        assert!(coarse < all / 2, "{coarse} of {all}");
        assert_eq!(fine, all, "a tolerance under a millimetre drops nothing");
        assert!(read[3].is_unit(), "the simplified county still draws");
        assert_eq!(read[4].clone().into_string().unwrap(), "MultiPolygon");
        assert!(read[6].as_bool().unwrap());
        let refused = engine()
            .eval::<Dynamic>("combine([point(position(1, 2)), point(position(3, 4))])")
            .unwrap_err();
        assert!(refused.to_string().contains("not points"), "{refused}");
    }

    #[test]
    fn an_entity_is_typed_and_checked_where_it_is_set() {
        let entity = run::<ScriptEntity>(
            r##"let e = entity("tower");
               e.label = "Tower";
               e.tint = "#E8423A";
               e.pose = pose(position(59.33, 18.06, 40), 90, 0, 0);
               e.props = #{floors: 12};
               e"##,
        );
        assert_eq!(entity.entity.label.as_deref(), Some("Tower"));
        assert_eq!(entity.entity.tint.map(Tint::rgb), Some([0xe8, 0x42, 0x3a]));
        assert_eq!(entity.pose.unwrap().heading, 90.0);
        assert_eq!(entity.entity.props["floors"], 12);
        for (source, cause) in [
            (r#"entity("has space")"#, "an id"),
            (r#"let e = entity("a"); e.tint = "red";"#, "tint"),
            (r#"let e = entity("a"); e.label = "";"#, "label"),
            (
                r#"let e = entity("a"); e.pose = position(1, 2);"#,
                "a Pose or ()",
            ),
            (
                r#"let e = entity("a"); e.model = model("https://models.example/m.glb"); e.shape = point(position(1, 2));"#,
                "no model",
            ),
            (r#"pose(position(1, 2), 0, 95, 0)"#, "pitch"),
        ] {
            let error = engine().eval::<Dynamic>(source).unwrap_err().to_string();
            assert!(error.contains(cause), "{source}: {error}");
        }
        let value = json(&Dynamic::from(entity)).unwrap();
        assert_eq!(value["pose"]["lat"], 59.33);
        assert_eq!(value["tint"], "#e8423a");
    }

    #[test]
    fn values_that_are_not_data_do_not_cross() {
        let engine = Engine::new();
        let function = engine.eval::<Dynamic>("|x| x + 1").unwrap();
        assert!(json(&function).is_err());
        assert!(json(&Dynamic::from(f64::NAN)).is_err());
        assert_eq!(
            slug("  Stockholm City Hall ").unwrap(),
            "Stockholm-City-Hall"
        );
        assert!(slug("   ").is_err());
    }

    #[test]
    fn a_model_is_its_url() {
        let url = "https://models.example/rq-180.glb?v=1";
        let read: String = engine().eval(&format!(r#"model("{url}").url"#)).unwrap();
        assert_eq!(read, url);
        let entity = engine()
            .eval::<Dynamic>(&format!(
                r#"let e = entity("a"); e.model = model("{url}"); e"#
            ))
            .unwrap();
        assert_eq!(json(&entity).unwrap()["model"], url);
        for source in [
            r#"model("file:///m.glb")"#,
            r#"model("models/m.glb")"#,
            r#"model("r", "main", "m.glb")"#,
        ] {
            assert!(engine().eval::<Dynamic>(source).is_err(), "{source}");
        }
    }
}
