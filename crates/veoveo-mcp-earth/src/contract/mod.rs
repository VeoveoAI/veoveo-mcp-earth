//! The server's public types. Consumers select `default-features = false,
//! features = ["contract"]`, which builds without a database or runtime dependency.

mod calls;
pub use calls::EarthProvider;
mod permissions;
mod place;
mod resource;
mod scene;
pub mod script;
mod simulation;
mod view;

pub use permissions::{EarthPermission, EarthScope};
pub use place::{FindPlaceRequest, FoundPlaces, MAX_PLACES, Place, PlaceError, framing_range};
pub use resource::{EarthDocument, EarthResource, EarthResourceError};
pub use scene::{EditSceneRequest, MAX_SCRIPT_BYTES, SceneEdit};
pub use simulation::{OpenSimulation, RerouteSimulation, SimulationLink, SimulationSource};
pub use view::{OpenViewRequest, View, ViewError, ViewLink, scene_name};
