//! The server's public types. Consumers select `default-features = false,
//! features = ["contract"]`, which builds without a database or runtime dependency.

mod calls;
pub use calls::EarthProvider;
mod permissions;
mod resource;
mod view;

pub use permissions::{EarthPermission, EarthScope};
pub use resource::{EarthDocument, EarthResource, EarthResourceError};
pub use view::{Marker, OpenViewRequest, View, ViewError, ViewLink};
