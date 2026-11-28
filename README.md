# veoveo-mcp-earth

The Earth for Veoveo: a globe of Google's Photorealistic 3D Tiles that a person flies over in
their browser, on the server's own app origin, and a tool and an App with which an agent sends a
person to a place. The server forwards the globe's Map Tiles requests to Google and adds the
installation's key on the way, from OpenShell's custody, so no browser and no process of this
server ever holds it.

The design is [crates/veoveo-mcp-earth/DESIGN.md](crates/veoveo-mcp-earth/DESIGN.md), and the
agent manual is [AGENTS.md](AGENTS.md) with its
[crate delta](crates/veoveo-mcp-earth/AGENTS.md).

| Crate | What it is |
|---|---|
| `crates/veoveo-mcp-earth` | The server: MCP through the Hub SDK, the App, the app origin, the forwarder |
| `crates/earth-viewer` | The globe: the [VeoveoAI fork](https://github.com/VeoveoAI/bevy_3d_tiles) of `bevy_3d_tiles` in WASM on WebGPU, with CesiumJS's controls |

## Build And Check

```sh
cargo test --workspace
cargo clippy --locked --target wasm32-unknown-unknown -p earth-viewer -- -D warnings
docker build --target check .
```

The factory builds the globe and the server with [openshell/run](openshell/run) in the
environment of [openshell/image](openshell/image/Dockerfile), and asks the installation for its
Map Tiles provider in [openshell/providers.yaml](openshell/providers.yaml).

On your own machine, with your own key, after the globe steps of `openshell/run`:

```sh
GOOGLE_MAPS_API_KEY=… cargo run -p veoveo-mcp-earth --example local_globe
```

opens the app origin at `http://localhost:8809`, behind the SDK's own authentication with the
test Hub's tokens.

## License

Apache-2.0. `crates/earth-viewer/web/` holds copied browser files under their own licenses, listed
in its [README](crates/earth-viewer/web/README.md).
