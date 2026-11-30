//! A flight script: Rhai that says which entities exist, `entities()`, and where each one
//! is at a time, `pose(id, t)`. Beside Earth's measures it has `model()`, the model the
//! driver was given, so one script flies in any installation. The script reads nothing and
//! writes nothing but what it returns; each call may take a million operations.
use anyhow::{Context, Result, anyhow};
use earth_scene::{EntityId, Message, ModelRef, geo};
use rhai::{AST, Dynamic, Engine, EvalAltResult, Map, Scope};
use serde_json::Value;

/// The most operations one call of a script may take.
const MAX_OPERATIONS: u64 = 1_000_000;

/// A loaded flight script.
pub struct Flight {
    engine: Engine,
    ast: AST,
    scope: Scope<'static>,
}

/// A number from a script, which may have written it as an integer.
fn number(value: &Dynamic) -> Result<f64, Box<EvalAltResult>> {
    value
        .as_float()
        .or_else(|_| value.as_int().map(|value| value as f64))
        .map_err(|kind| format!("a number, not {kind}").into())
}

/// The engine with Earth's measures, `destination`, `bearing` and `distance`, and
/// `model()`, which is `model` as a map, or `()` without one.
pub fn engine(model: Option<ModelRef>) -> Engine {
    let mut engine = Engine::new();
    engine.set_max_operations(MAX_OPERATIONS);
    engine.set_max_expr_depths(64, 32);
    engine.set_max_call_levels(32);
    engine.on_print(|text| eprintln!("script: {text}"));
    engine.on_debug(|text, _, _| eprintln!("script: {text}"));
    let model: Dynamic = match model {
        Some(model) => {
            let mut map = Map::new();
            map.insert("repository".into(), model.repository.into());
            map.insert("branch".into(), model.branch.into());
            map.insert("path".into(), model.path.into());
            map.into()
        }
        None => Dynamic::UNIT,
    };
    engine.register_fn("model", move || model.clone());
    engine.register_fn(
        "destination",
        |lat: Dynamic,
         lon: Dynamic,
         bearing: Dynamic,
         metres: Dynamic|
         -> Result<Map, Box<EvalAltResult>> {
            let (lat, lon) = geo::destination(
                number(&lat)?,
                number(&lon)?,
                number(&bearing)?,
                number(&metres)?,
            );
            let mut point = Map::new();
            point.insert("lat".into(), lat.into());
            point.insert("lon".into(), lon.into());
            Ok(point)
        },
    );
    engine.register_fn(
        "bearing",
        |lat: Dynamic,
         lon: Dynamic,
         to_lat: Dynamic,
         to_lon: Dynamic|
         -> Result<f64, Box<EvalAltResult>> {
            Ok(geo::bearing(
                number(&lat)?,
                number(&lon)?,
                number(&to_lat)?,
                number(&to_lon)?,
            ))
        },
    );
    engine.register_fn(
        "distance",
        |lat: Dynamic,
         lon: Dynamic,
         to_lat: Dynamic,
         to_lon: Dynamic|
         -> Result<f64, Box<EvalAltResult>> {
            Ok(geo::distance(
                number(&lat)?,
                number(&lon)?,
                number(&to_lat)?,
                number(&to_lon)?,
            ))
        },
    );
    engine
}

impl Flight {
    /// The script in `source`, compiled, with `model` for `model()`.
    pub fn new(source: &str, model: Option<ModelRef>) -> Result<Self> {
        let engine = engine(model);
        let ast = engine
            .compile(source)
            .map_err(|error| anyhow!("the script does not compile: {error}"))?;
        Ok(Self {
            engine,
            ast,
            scope: Scope::new(),
        })
    }

    /// The script's entities, each an `entity` message.
    pub fn entities(&mut self) -> Result<Vec<Message>> {
        let entities: Dynamic = self
            .engine
            .call_fn(&mut self.scope, &self.ast, "entities", ())
            .map_err(|error| anyhow!("`entities()` failed: {error}"))?;
        let entities = entities
            .into_typed_array::<Dynamic>()
            .map_err(|kind| anyhow!("`entities()` returns an array, not {kind}"))?;
        entities
            .into_iter()
            .map(|entity| message("entity", entity, None))
            .collect()
    }

    /// Where `id` is at `t`, a `pose` message.
    pub fn pose(&mut self, id: &EntityId, t: f64) -> Result<Message> {
        let pose: Dynamic = self
            .engine
            .call_fn(
                &mut self.scope,
                &self.ast,
                "pose",
                (id.as_str().to_owned(), t),
            )
            .map_err(|error| anyhow!("`pose({id}, {t})` failed: {error}"))?;
        message("pose", pose, Some((id, t)))
    }
}

/// A script's map as the message `kind`, with the pose's `id` and `t` when it is one,
/// checked as the server checks it.
fn message(kind: &str, value: Dynamic, pose: Option<(&EntityId, f64)>) -> Result<Message> {
    let value: Value =
        rhai::serde::from_dynamic(&value).map_err(|error| anyhow!("a {kind} is a map: {error}"))?;
    let Value::Object(mut fields) = value else {
        return Err(anyhow!("a {kind} is a map"));
    };
    fields.insert("type".to_owned(), kind.into());
    if let Some((id, t)) = pose {
        fields.insert("id".to_owned(), id.as_str().into());
        fields.insert("t".to_owned(), t.into());
    }
    Message::parse(&Value::Object(fields).to_string()).with_context(|| format!("a {kind}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use earth_scene::Place;

    const CIRCLE: &str = include_str!("../flights/circle.rhai");
    const SWARM: &str = include_str!("../flights/swarm.rhai");

    #[test]
    fn the_swarm_flies_two_tinted_sides_that_never_touch() {
        let model = ModelRef::new(
            "0123456789abcdef0123456789abcdef",
            "main",
            "models/rq-180.glb",
        )
        .unwrap();
        let mut flight = Flight::new(SWARM, Some(model)).unwrap();
        let entities: Vec<_> = flight
            .entities()
            .unwrap()
            .into_iter()
            .map(|message| match message {
                Message::Entity(entity) => entity,
                other => panic!("{other:?}"),
            })
            .collect();
        assert_eq!(entities.len(), 16);
        for (side, tint) in [("red", [0xe8, 0x42, 0x3a]), ("blue", [0x3a, 0x74, 0xe8])] {
            let of_side: Vec<_> = entities
                .iter()
                .filter(|entity| entity.id.as_str().starts_with(side))
                .collect();
            assert_eq!(of_side.len(), 8, "{side}");
            assert!(
                of_side
                    .iter()
                    .all(|entity| entity.tint.map(|t| t.rgb()) == Some(tint))
            );
        }
        // Five minutes, twice a second: every pose valid, and no two aircraft within 60 m,
        // half again the RQ-180's 40 m span.
        let mut closest = f64::MAX;
        let mut farthest = 0.0_f64;
        for step in 0..600 {
            let t = f64::from(step) * 0.5;
            let places: Vec<(f64, f64, f64)> = entities
                .iter()
                .map(|entity| {
                    let Message::Pose(pose) = flight.pose(&entity.id, t).unwrap() else {
                        panic!()
                    };
                    let Ok(Place::Earth { lat, lon, alt }) = pose.place() else {
                        panic!()
                    };
                    (lat, lon, alt)
                })
                .collect();
            // Each side circles its own centre, 1.4 km out, its wedge at most 0.5 km wider.
            for (entity, place) in entities.iter().zip(&places) {
                let centre = if entity.id.as_str().starts_with("red") {
                    (59.3275, 18.0546)
                } else {
                    (59.3275, 18.0946)
                };
                let out = geo::distance(centre.0, centre.1, place.0, place.1);
                farthest = farthest.max(out);
                assert!(out < 1900.0, "{} at {t} s is {out:.0} m out", entity.id);
            }
            for (i, a) in places.iter().enumerate() {
                for b in &places[i + 1..] {
                    let across = geo::distance(a.0, a.1, b.0, b.1);
                    closest = closest.min(across.hypot(a.2 - b.2));
                }
            }
        }
        assert!(closest > 60.0, "{closest}");
        eprintln!("closest {closest:.1} m, farthest from a centre {farthest:.0} m");
    }

    #[test]
    fn the_example_flight_circles_its_centre_banked_into_the_turn() {
        let model = ModelRef::new(
            "0123456789abcdef0123456789abcdef",
            "main",
            "models/rq-180.glb",
        )
        .unwrap();
        let mut flight = Flight::new(CIRCLE, Some(model.clone())).unwrap();
        let entities = flight.entities().unwrap();
        let [Message::Entity(entity)] = entities.as_slice() else {
            panic!("{entities:?}")
        };
        assert_eq!(entity.model.as_ref(), Some(&model));
        let bare = Flight::new(CIRCLE, None).unwrap().entities().unwrap();
        let [Message::Entity(bare)] = bare.as_slice() else {
            panic!()
        };
        assert_eq!(bare.model, None, "no model given, none named");
        let Message::Pose(start) = flight.pose(&entity.id, 0.0).unwrap() else {
            panic!()
        };
        let Message::Pose(later) = flight.pose(&entity.id, 30.0).unwrap() else {
            panic!()
        };
        let (
            Ok(Place::Earth { lat, lon, alt }),
            Ok(Place::Earth {
                lat: lat2,
                lon: lon2,
                ..
            }),
        ) = (start.place(), later.place())
        else {
            panic!()
        };
        assert_eq!(alt, 600.0);
        let centre = (59.3275, 18.0546);
        for (lat, lon) in [(lat, lon), (lat2, lon2)] {
            let radius = geo::distance(centre.0, centre.1, lat, lon);
            assert!((radius - 1500.0).abs() < 1.0, "{radius}");
        }
        // Thirty seconds at 70 m/s along the circle, and heading along it.
        let travelled = geo::distance(lat, lon, lat2, lon2);
        assert!((1900.0..2100.0).contains(&travelled), "{travelled}");
        let along = geo::bearing(centre.0, centre.1, lat, lon);
        assert!(((start.heading - along).rem_euclid(360.0) - 90.0).abs() < 1.0);
        assert!(
            start.roll > 15.0,
            "banked right into a clockwise turn: {}",
            start.roll
        );
    }

    #[test]
    fn a_script_s_mistakes_are_named() {
        assert!(Flight::new("fn entities( {", None).is_err());
        let mut flight = Flight::new(r#"fn entities() { [#{id: "has space"}] }"#, None).unwrap();
        assert!(flight.entities().is_err());
        let mut endless = Flight::new("fn entities() { loop {} }", None).unwrap();
        let error = endless.entities().unwrap_err().to_string();
        assert!(error.contains("entities"), "{error}");
        let mut flight = Flight::new(
            r#"fn entities() { [] } fn pose(id, t) { #{lat: 91, lon: 0} }"#,
            None,
        )
        .unwrap();
        assert!(flight.pose(&EntityId::parse("a").unwrap(), 0.0).is_err());
    }
}
