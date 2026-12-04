//! Earth's Rhai: the measures along the Earth and the shape builders that flights, cameras
//! and scene edits share, so a function means the same in each. A point is a map,
//! `#{lat, lon}` or `#{lat, lon, alt}`, or a GeoJSON position `[lon, lat]` or
//! `[lon, lat, alt]`. A shape is a map with GeoJSON's fields, which a script reads and
//! changes as data. Values cross between Rhai and JSON field by field, never through Serde,
//! whose numbers a dependency enabling `serde_json`'s `arbitrary_precision` changes.
use rhai::{Array, Dynamic, Engine, EvalAltResult, ImmutableString, Map};
use serde_json::Value;

use crate::geo;

/// A script's result, or why it failed.
pub type Fallible<T> = Result<T, Box<EvalAltResult>>;

/// A number a script may have written as an integer.
pub fn number(value: &Dynamic) -> Fallible<f64> {
    value
        .as_float()
        .or_else(|_| value.as_int().map(|value| value as f64))
        .map_err(|kind| format!("a number, not {kind}").into())
}

/// A point's `lat`, `lon` and `alt` from a map or a GeoJSON position.
pub fn point(value: &Dynamic) -> Fallible<(f64, f64, Option<f64>)> {
    if let Some(map) = value.read_lock::<Map>() {
        let field = |name: &str| -> Fallible<f64> {
            number(
                map.get(name)
                    .ok_or_else(|| format!("a point has its `{name}`"))?,
            )
        };
        let alt = map.get("alt").map(number).transpose()?;
        return Ok((field("lat")?, field("lon")?, alt));
    }
    if let Some(array) = value.read_lock::<Array>()
        && (2..=3).contains(&array.len())
    {
        return Ok((
            number(&array[1])?,
            number(&array[0])?,
            array.get(2).map(number).transpose()?,
        ));
    }
    Err("a point is `#{lat, lon}`, `#{lat, lon, alt}` or `[lon, lat, alt]`".into())
}

/// A point as a GeoJSON position.
fn position(value: &Dynamic) -> Fallible<Dynamic> {
    let (lat, lon, alt) = point(value)?;
    let mut position: Array = vec![lon.into(), lat.into()];
    if let Some(alt) = alt {
        position.push(alt.into());
    }
    Ok(Dynamic::from_array(position))
}

fn positions(points: &Array) -> Fallible<Array> {
    points.iter().map(position).collect()
}

/// A ring of points as positions, closed by repeating its first.
fn ring(points: &Array) -> Fallible<Dynamic> {
    let mut ring = positions(points)?;
    let same = |a: &Dynamic, b: &Dynamic| -> Fallible<bool> {
        let (a, b) = (point(a)?, point(b)?);
        Ok(a.0 == b.0 && a.1 == b.1)
    };
    if let (Some(first), Some(last)) = (ring.first().cloned(), ring.last())
        && !same(&first, last)?
    {
        ring.push(first);
    }
    Ok(Dynamic::from_array(ring))
}

fn shape(kind: &str) -> Map {
    let mut shape = Map::new();
    shape.insert("type".into(), kind.into());
    shape
}

fn latlon(lat: f64, lon: f64) -> Map {
    let mut point = Map::new();
    point.insert("lat".into(), lat.into());
    point.insert("lon".into(), lon.into());
    point
}

/// Register Earth's measures and shapes, and `geojson`.
pub fn register(engine: &mut Engine) {
    engine.register_fn(
        "destination",
        |lat: Dynamic, lon: Dynamic, bearing: Dynamic, metres: Dynamic| -> Fallible<Map> {
            let (lat, lon) = geo::destination(
                number(&lat)?,
                number(&lon)?,
                number(&bearing)?,
                number(&metres)?,
            );
            Ok(latlon(lat, lon))
        },
    );
    engine.register_fn("bearing", |a: Dynamic, b: Dynamic| -> Fallible<f64> {
        let (a, b) = (point(&a)?, point(&b)?);
        Ok(geo::bearing(a.0, a.1, b.0, b.1))
    });
    engine.register_fn(
        "bearing",
        |lat: Dynamic, lon: Dynamic, to_lat: Dynamic, to_lon: Dynamic| -> Fallible<f64> {
            Ok(geo::bearing(
                number(&lat)?,
                number(&lon)?,
                number(&to_lat)?,
                number(&to_lon)?,
            ))
        },
    );
    engine.register_fn("distance", |a: Dynamic, b: Dynamic| -> Fallible<f64> {
        let (a, b) = (point(&a)?, point(&b)?);
        Ok(geo::distance(a.0, a.1, b.0, b.1))
    });
    engine.register_fn(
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
    engine.register_fn("line", |points: Array| -> Fallible<Map> {
        let mut line = shape("LineString");
        line.insert(
            "coordinates".into(),
            Dynamic::from_array(positions(&points)?),
        );
        Ok(line)
    });
    engine.register_fn("polygon", |outline: Array| -> Fallible<Map> {
        let mut polygon = shape("Polygon");
        polygon.insert(
            "coordinates".into(),
            Dynamic::from_array(vec![ring(&outline)?]),
        );
        Ok(polygon)
    });
    engine.register_fn("polygon", |outline: Array, holes: Array| -> Fallible<Map> {
        let mut rings = vec![ring(&outline)?];
        for hole in holes {
            let hole = hole
                .try_cast::<Array>()
                .ok_or("a polygon's holes are arrays of points")?;
            rings.push(ring(&hole)?);
        }
        let mut polygon = shape("Polygon");
        polygon.insert("coordinates".into(), Dynamic::from_array(rings));
        Ok(polygon)
    });
    engine.register_fn(
        "circle",
        |centre: Dynamic, radius: Dynamic| -> Fallible<Map> {
            let mut circle = shape("Circle");
            circle.insert("center".into(), position(&centre)?);
            circle.insert("radius".into(), number(&radius)?.into());
            Ok(circle)
        },
    );
    engine.register_fn(
        "volume",
        |area: Map, floor: Dynamic, ceiling: Dynamic| -> Fallible<Map> {
            let mut volume = area;
            volume.insert("floor".into(), number(&floor)?.into());
            volume.insert("ceiling".into(), number(&ceiling)?.into());
            Ok(volume)
        },
    );
    engine.register_fn("ground", |shape: Map| -> Map {
        let mut ground = shape;
        ground.insert("altitudeMode".into(), "clampToGround".into());
        ground
    });
    engine.register_fn("geojson", |text: ImmutableString| -> Fallible<Dynamic> {
        let value: Value = serde_json::from_str(&text)
            .map_err(|error| format!("the text is not JSON: {error}"))?;
        Ok(dynamic(&value))
    });
}

/// A JSON value as Rhai's maps, arrays and numbers.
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

/// A Rhai value as JSON: `()`, booleans, numbers, text, arrays and maps.
pub fn json(value: &Dynamic) -> Fallible<Value> {
    if value.is_unit() {
        return Ok(Value::Null);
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
            .ok_or_else(|| "a number is finite".into());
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
    Err(format!("a {} is not data", value.type_name()).into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{AltitudeMode, Geometry, Shape};

    fn run(source: &str) -> Value {
        let mut engine = Engine::new();
        register(&mut engine);
        json(&engine.eval::<Dynamic>(source).expect(source)).unwrap()
    }

    #[test]
    fn the_measures_mean_the_same_with_points_or_numbers() {
        let both = run(r#"
            let a = #{lat: 59.3278, lon: 18.0552};
            let b = destination(a.lat, a.lon, 135.0, 1500);
            [bearing(a, b), bearing(a.lat, a.lon, b.lat, b.lon), distance(a, b),
             distance([a.lon, a.lat], [b.lon, b.lat])]
        "#);
        let numbers: Vec<f64> = both
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_f64().unwrap())
            .collect();
        assert!((numbers[0] - 135.0).abs() < 1e-6 && (numbers[1] - 135.0).abs() < 1e-6);
        assert!((numbers[2] - 1500.0).abs() < 1e-6 && (numbers[3] - 1500.0).abs() < 1e-6);
    }

    #[test]
    fn each_builder_gives_a_shape_earth_reads() {
        let shapes = run(r#"
            let arlanda = #{lat: 59.6519, lon: 17.9186};
            [
                line([#{lat: 59.32, lon: 18.05, alt: 600}, [18.09, 59.33, 650]]),
                polygon([[18.0, 59.3, 500], [18.1, 59.3, 500], [18.1, 59.35, 500]]),
                polygon([[18.0, 59.3], [18.1, 59.3], [18.1, 59.35]],
                        [[[18.06, 59.31], [18.08, 59.31], [18.07, 59.32]]]).ground(),
                volume(circle(arlanda, 9000), -100, 1200),
            ]
        "#);
        let shapes: Vec<Shape> = shapes
            .as_array()
            .unwrap()
            .iter()
            .map(|value| Shape::read(value).unwrap_or_else(|error| panic!("{value}: {error}")))
            .collect();
        assert!(matches!(&shapes[0].geometry, Geometry::LineString(line) if line.len() == 2));
        let Geometry::Polygon(rings) = &shapes[1].geometry else {
            panic!("a polygon")
        };
        assert_eq!(rings[0].len(), 4, "the ring is closed");
        assert_eq!(shapes[2].altitude_mode, AltitudeMode::ClampToGround);
        assert!(matches!(&shapes[2].geometry, Geometry::Polygon(rings) if rings.len() == 2));
        assert_eq!(shapes[3].volume, Some((-100.0, 1200.0)));
    }

    #[test]
    fn a_feature_collection_s_geometries_are_shapes_as_they_are() {
        let text = include_str!("../tests/data/stockholm-county.geojson");
        let mut engine = Engine::new();
        register(&mut engine);
        let mut scope = rhai::Scope::new();
        scope.push_constant("text", text.to_owned());
        let geometry = engine
            .eval_with_scope::<Dynamic>(
                &mut scope,
                "let county = geojson(text); ground(county.features[0].geometry)",
            )
            .unwrap();
        let shape = Shape::read(&json(&geometry).unwrap()).unwrap();
        assert_eq!(shape.altitude_mode, AltitudeMode::ClampToGround);
        assert!(
            matches!(&shape.geometry, Geometry::MultiPolygon(polygons) if !polygons.is_empty())
        );
        assert_eq!(shape.geometry.positions().len(), 902);
    }

    #[test]
    fn values_that_are_not_data_do_not_cross() {
        let engine = Engine::new();
        let function = engine.eval::<Dynamic>("|x| x + 1").unwrap();
        assert!(json(&function).is_err());
        assert!(json(&Dynamic::from(f64::NAN)).is_err());
    }
}
