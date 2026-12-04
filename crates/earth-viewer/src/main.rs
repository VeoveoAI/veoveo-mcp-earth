//! The Earth globe, which runs in a browser and builds for `wasm32-unknown-unknown` alone.
//! Its camera's math builds everywhere, so its tests run on any host.

#[cfg_attr(not(target_arch = "wasm32"), allow(dead_code))]
mod attitude;
#[cfg_attr(not(target_arch = "wasm32"), allow(dead_code))]
mod camera;
#[cfg_attr(not(target_arch = "wasm32"), allow(dead_code))]
mod cameras;
#[cfg_attr(not(target_arch = "wasm32"), allow(dead_code))]
mod geo;
#[cfg(target_arch = "wasm32")]
mod globe;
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
mod sky;
#[cfg_attr(not(target_arch = "wasm32"), allow(dead_code))]
mod timing;

#[cfg(target_arch = "wasm32")]
fn main() {
    globe::run();
}

#[cfg(not(target_arch = "wasm32"))]
fn main() {
    eprintln!("earth-viewer runs in a browser: build it for wasm32-unknown-unknown");
    std::process::exit(2);
}
