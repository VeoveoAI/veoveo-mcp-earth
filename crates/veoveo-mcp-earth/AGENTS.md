# Earth MCP Server — Agent Manual

Delta over the repository root `AGENTS.md`. [`DESIGN.md`](DESIGN.md) is the design and operational contract.

## Purpose

Shows the Earth: `open_view` makes the link that opens the globe at a view, the App `ui://earth/globe` opens it, and the
app origin serves the globe, a WebGPU WASM build of the forked `bevy_3d_tiles`, with the forwarder that carries each
tile provider's requests with the installation's credential for it. No provider is built in: Google's is one entry of
the providers' configuration.

## Invariants

- Owns the `earth://` URI scheme. It has no tables. Identity: slug `earth`, MCP `/earth/mcp`, port 8809, app origin
  `earth.{apps domain}`.
- Every tile provider's credential exists only in OpenShell's custody. The process holds its placeholder in the variable
  the providers' configuration names; the forwarder puts it where the provider takes it and drops whatever the browser
  sent there, and nothing logs a forwarded URL's query or a credential's header.
- The forwarder takes only `GET /tiles/{provider}/…` for a provider offered, stores nothing, and records each billed
  request in the usage ledger for the person before forwarding it; a refused record refuses the request.
- A scene's tileset is read file by file through `/tilesets/{url}/{name}` as the person, as models are, and nothing is
  stored. Each source's own cache headers decide how long the browser keeps a file; Earth keeps no store of its own.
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
- `tests/mcp.rs` calls the server through the SDK's test Hub; `tests/forwarder.rs` runs the forwarder against local
  stand-ins for two providers, and `tests/tilesets.rs` the tileset route against the SDK's in-process Hub.
- `cargo run -p veoveo-mcp-earth --example local_globe`, with your own `GOOGLE_MAPS_API_KEY` and a built `target/globe`,
  serves the app origin at `http://localhost:8809` behind the SDK's authentication with the test Hub's tokens.
- `docker build --target check .` runs the gate.
