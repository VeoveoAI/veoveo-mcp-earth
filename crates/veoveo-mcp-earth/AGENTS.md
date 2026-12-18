# Earth MCP Server — Agent Manual

Delta over the repository root `AGENTS.md`. [`DESIGN.md`](DESIGN.md) is the design and operational contract.

## Purpose

Shows the Earth: `open_view` makes the link that opens the globe at a view, the App `ui://earth/globe` opens it, and the
app origin serves the globe, a WebGPU WASM build of the forked `bevy_3d_tiles`, with the forwarder that carries its Map
Tiles requests to Google with the installation's key.

## Invariants

- Owns the `earth://` URI scheme. It has no tables. Identity: slug `earth`, MCP `/earth/mcp`, port 8809, app origin
  `earth.{apps domain}`.
- The Map Tiles key exists only in OpenShell's custody. The process holds the placeholder in `GOOGLE_MAPS_API_KEY`, the
  forwarder adds it as `key` and drops any `key` the browser sent, and nothing logs a forwarded URL's query.
- The forwarder takes only `GET /tiles/v1/3dtiles/…`, stores nothing, and records each session's opening request in the
  usage ledger for the person before forwarding it; a refused record refuses the request.
- The globe asks only its own origin: its files, the decoders and the tiles. The App frames nothing and loads nothing.
- A tool argument never names a tenant or a person: those come from the forwarded identity.
- Ready `Routes` bind typed tool requests and readers to their output, permission and cache policy. Discovery,
  registration, annotations and dispatch derive from those routes; do not maintain a separate requirements table.
- `bevy_3d_tiles` comes from the VeoveoAI fork by Git revision. A change it needs goes to the fork first, recorded in its
  `VEOVEO_FORK.md`, then this repository re-pins it. Copied browser files change only as `crates/earth-viewer/web/README.md`
  records.
- `skills/fly-earth/` is the server's skill. The setup's test holds that the instructions name every skill, and
  `tests/mcp.rs` that the manifest names exactly the skill's files, each with the digest and size of its text.

## Build And Test

- `cargo test -p veoveo-mcp-earth`.
- `cargo test -p veoveo-mcp-earth --no-default-features --features contract` checks the contract alone.
- `cargo build --locked --profile wasm-release --target wasm32-unknown-unknown -p earth-viewer` builds the globe.
- `tests/mcp.rs` calls the server through the SDK's test Hub; `tests/forwarder.rs` runs the forwarder against a local
  stand-in for Google.
- `cargo run -p veoveo-mcp-earth --example local_globe`, with your own `GOOGLE_MAPS_API_KEY` and a built `target/globe`,
  serves the app origin at `http://localhost:8809` behind the SDK's authentication with the test Hub's tokens.
- `docker build --target check .` is a recommended option for component checks.
