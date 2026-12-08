//! Earth's own page: the globe with the page around its canvas, `web/index.html`. It runs in
//! a browser and builds for `wasm32-unknown-unknown` alone.

#[cfg(target_arch = "wasm32")]
fn main() {
    earth_viewer::run();
}

#[cfg(not(target_arch = "wasm32"))]
fn main() {
    eprintln!("earth-viewer runs in a browser: build it for wasm32-unknown-unknown");
    std::process::exit(2);
}
