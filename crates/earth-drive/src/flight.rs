//! A flight script: Rhai that says which entities exist, `entities()`, shapes among them,
//! and where each one is at a time, `pose(id, t)`. Beside Earth's Rhai, the measures and
//! shapes every Earth script has, it has `model()`, the model the driver was given, so one
//! script flies in any installation. The script reads nothing and writes nothing but what
//! it returns; each call may take a million operations.
use anyhow::{Context, Result, anyhow};
use earth_scene::{
    EntityId, Message, Model,
    script::{self, runtime::Host},
};
use rhai::{AST, Dynamic, Engine, Scope};

/// A loaded flight script.
pub struct Flight {
    engine: Engine,
    ast: AST,
    scope: Scope<'static>,
}

/// The engine with Earth's Rhai and `model()`, which is `model` as a `Model`, or `()`
/// without one.
pub fn engine(model: Option<Model>) -> Engine {
    let mut engine = Host::Flight.engine().expect("Earth flight profile");
    let model: Dynamic = model.map_or(Dynamic::UNIT, Dynamic::from);
    engine.register_fn("model", move || model.clone());
    engine
}

impl Flight {
    /// The script in `source`, compiled, with `model` for `model()`.
    pub fn new(source: &str, model: Option<Model>) -> Result<Self> {
        let mut engine = engine(model);
        let ast = Host::Flight
            .validate(&mut engine, source)
            .map_err(|error| anyhow!("the script does not compile: {error}"))?;
        Ok(Self {
            engine,
            ast,
            scope: Scope::new(),
        })
    }

    /// The script's entities, each an `Entity` it gave as an `entity` message.
    pub fn entities(&mut self) -> Result<Vec<Message>> {
        let entities: Dynamic = self
            .engine
            .call_fn(&mut self.scope, &self.ast, "entities", ())
            .map_err(|error| anyhow!("`entities()` failed: {error}"))?;
        let entities = entities
            .into_typed_array::<Dynamic>()
            .map_err(|kind| anyhow!("`entities()` returns an array, not {kind}"))?;
        entities
            .iter()
            .map(|value| {
                let entity = script::entity_of(value)
                    .map_err(|error| anyhow!("`entities()` gave {error}"))?;
                if entity.pose.is_some() {
                    return Err(anyhow!(
                        "`{}` takes its poses from `pose(id, t)`, not from `entities()`",
                        entity.entity.id
                    ));
                }
                Ok(Message::Entity(entity.entity))
            })
            .collect()
    }

    /// Where `id` is at `t`: the `Pose` the script gave, as a `pose` message.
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
        let pose =
            script::pose_of(&pose).map_err(|error| anyhow!("`pose({id}, {t})` gave {error}"))?;
        pose.message(id, t)
            .map(Message::Pose)
            .with_context(|| format!("the pose of `{id}` at {t}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use earth_scene::{Place, geo};

    const CIRCLE: &str = include_str!("../flights/circle.rhai");
    const SWARM: &str = include_str!("../flights/swarm.rhai");

    #[test]
    fn the_checked_flight_profile_matches_the_real_engine_without_scene_effects() {
        let host = Host::Flight;
        let mut engine = engine(None);
        let profile = host.profile();
        let interface = host.interface(&engine).unwrap();
        assert_eq!(profile.phases[host.phase()].limits, interface.limits());
        assert_eq!(interface.limits().operations.get(), 1_000_000);
        assert!(interface.metadata().to_string().contains("model"));
        assert!(profile.effects.is_empty());
        for source in [CIRCLE, SWARM] {
            assert!(host.validate(&mut engine, source).is_ok());
        }
        for source in [
            "fn entities(){[]} ",
            "fn pose(id,t){()} fn entities(){fetch(\"https://unused.invalid\")}",
            "fn entities(){[]} fn pose(id,t){eval(\"1\")}",
        ] {
            assert!(host.validate(&mut engine, source).is_err(), "{source}");
        }
    }

    #[test]
    fn the_swarm_flies_two_tinted_sides_that_never_touch() {
        let model = Model::new("https://models.example/rq-180.glb").unwrap();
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
        let model = Model::new("https://models.example/rq-180.glb").unwrap();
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
    fn a_flight_requires_both_entry_points_with_the_declared_arities() {
        use earth_scene::script::runtime::DiagnosticStage;

        for (source, cause) in [
            ("fn entities() { [] }", "expected pose with 2 parameters"),
            (
                "fn entities() { [] } fn pose(at) { at }",
                "expected pose with 2 parameters",
            ),
            (
                "fn pose(id, t) { pose(position(0, 0)) }",
                "expected entities with 0 parameters",
            ),
            (
                "fn entities() { [] } fn pose(id, t) { pose(position(0, 0)) } fn pose(at) { at }",
                "expected pose with 2 parameters",
            ),
        ] {
            let diagnostic = Host::Flight
                .validate(&mut engine(None), source)
                .unwrap_err();
            assert_eq!(diagnostic.stage, DiagnosticStage::EntryPoint);
            assert_eq!(diagnostic.message, cause);
            let error = Flight::new(source, None)
                .err()
                .expect("the flight must refuse an invalid entry point");
            assert_eq!(
                error.to_string(),
                format!("the script does not compile: {cause}")
            );
        }

        // The native one-argument pose constructor is still callable from the
        // two-argument script callback.
        let mut flight = Flight::new(
            "fn entities() { [entity(\"a\")] } fn pose(id, t) { pose(position(0, 0)) }",
            None,
        )
        .unwrap();
        assert!(matches!(
            flight.pose(&EntityId::parse("a").unwrap(), 0.0).unwrap(),
            Message::Pose(_)
        ));
    }

    #[test]
    fn a_script_s_mistakes_are_named() {
        assert!(Flight::new("fn entities( {", None).is_err());
        let mut flight = Flight::new(
            r#"fn entities() { [entity("has space")] } fn pose(id, t) { pose(position(0, 0)) }"#,
            None,
        )
        .unwrap();
        let error = flight.entities().unwrap_err().to_string();
        assert!(
            error.contains("entities()") && error.contains("an id"),
            "{error}"
        );
        let mut maps = Flight::new(
            r#"fn entities() { [#{id: "a"}] } fn pose(id, t) { pose(position(0, 0)) }"#,
            None,
        )
        .unwrap();
        let error = maps.entities().unwrap_err().to_string();
        assert!(error.contains("an Entity"), "{error}");
        let mut endless = Flight::new(
            "fn entities() { loop {} } fn pose(id, t) { pose(position(0, 0)) }",
            None,
        )
        .unwrap();
        let error = endless.entities().unwrap_err().to_string();
        assert!(
            error.contains("entities()") && error.to_ascii_lowercase().contains("operations"),
            "{error}"
        );
        let mut flight = Flight::new(
            r#"fn entities() { [] } fn pose(id, t) { pose(position(91, 0)) }"#,
            None,
        )
        .unwrap();
        let error = flight
            .pose(&EntityId::parse("a").unwrap(), 0.0)
            .unwrap_err()
            .to_string();
        assert!(
            error.contains("pose(") && error.contains("latitude"),
            "{error}"
        );
    }
}
