//! The Earth globe as a Bevy library, and Earth's own page built on it. The globe runs in a
//! browser and builds for `wasm32-unknown-unknown`; its camera's math, the camera scripts and
//! the scene's state build everywhere, so their tests run on any host.
//!
//! A host app adds [`EarthSources`] before `DefaultPlugins` and [`EarthPlugin`] after them,
//! as the design's "Embedding" describes. Earth's page adds [`PagePlugin`] too.

#[cfg(target_arch = "wasm32")]
mod anchor;
#[cfg_attr(not(target_arch = "wasm32"), allow(dead_code))]
mod attitude;
#[cfg_attr(not(target_arch = "wasm32"), allow(dead_code))]
mod camera;
#[cfg_attr(not(target_arch = "wasm32"), allow(dead_code))]
mod cameras;
#[cfg_attr(not(target_arch = "wasm32"), allow(dead_code))]
mod entities;
#[cfg_attr(not(target_arch = "wasm32"), allow(dead_code))]
pub mod geo;
#[cfg(target_arch = "wasm32")]
mod globe;
#[cfg(any(target_arch = "wasm32", test))]
mod input;
#[cfg_attr(not(target_arch = "wasm32"), allow(dead_code))]
mod labels;
#[cfg(target_arch = "wasm32")]
mod page;
#[cfg(target_arch = "wasm32")]
mod scene;
#[cfg_attr(not(target_arch = "wasm32"), allow(dead_code))]
mod shape_mesh;
#[cfg(target_arch = "wasm32")]
mod shapes;
#[cfg(target_arch = "wasm32")]
mod shell;
#[cfg(target_arch = "wasm32")]
mod simulation;
#[cfg(any(target_arch = "wasm32", test))]
mod simulation_guides;
#[cfg(any(target_arch = "wasm32", test))]
mod simulation_shadows;
#[cfg(any(target_arch = "wasm32", test))]
mod simulation_window;
#[cfg(target_arch = "wasm32")]
mod sky;
#[cfg(target_arch = "wasm32")]
mod surface;
#[cfg_attr(not(target_arch = "wasm32"), allow(dead_code))]
mod timing;

#[cfg(target_arch = "wasm32")]
pub use anchor::{GeoAnchor, WorldFrame};
pub use camera::View;
pub use cameras::Choice;
pub use entities::{HELD_POSES, Scene, SceneClock, SceneInput, Tracked};
#[cfg(target_arch = "wasm32")]
pub use globe::{
    ActiveCamera, CameraRequest, EarthCamera, EarthPlugin, EarthSet, EarthSources, EarthStatus,
};
#[cfg(target_arch = "wasm32")]
pub use input::EarthInput;
#[cfg(target_arch = "wasm32")]
pub use shell::{PagePlugin, run};
