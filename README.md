<h1 align="center">Earth</h1>

<p align="center">
  <b>A 3D globe for people and their agents.</b><br>
  Fly over a world of 3D tiles in the browser, and fill it with live scenes: aircraft, routes, airspaces and whole
  datasets, written in one typed Rhai script.
</p>

<p align="center">
  <img src="assets/readme/tail.webp" alt="A red aircraft banking over Stockholm, seen from its tail camera, with an airspace volume and a route behind it">
</p>

<https://github.com/user-attachments/assets/03310815-e4b6-45ae-8fae-36bcbba55b76>

<p align="center"><sub>Earth in a minute and a half, silent and captioned: two swarms over Stockholm and the cameras of one
aircraft, then shapes in the air and on the ground, and a dataset fetched by URL. All of it is the deployed globe,
recorded in a browser.</sub></p>

## What Earth does

- **A globe of 3D tiles, on WebGPU.** Any current browser flies over the whole planet with the controls people know,
  and a link opens it at any view.
- **Live scenes.** Programs stream entities over a WebSocket: models at their poses, 30 times a second, smooth through
  late and bursty networks. Pick one and ride along with a follow, orbit or tower camera, or from the cameras built into
  its model.
- **Shapes and data.** Points, lines, areas with holes, circles and volumes, drawn at their altitudes or painted on the
  ground and the roofs beneath them. GeoJSON loads from any URL, a country across the antimeridian included.
- **One typed scripting language.** Scene edits, flights and cameras are Rhai with Earth's own types, `Position`,
  `Shape`, `Feature`, `Pose` and `Entity`, so a script reads and sets real fields, checked where it sets them.
- **Simulation viewing.** Follow a caller-authorized geographic Sim run or open its retained recording at a selected
  tick. [Simulation view and access](crates/veoveo-mcp-earth/DESIGN.md#private-simulation-views)
- **Made for agents.** An agent finds a place, draws a scene with one script, and sends the person a link that opens it.

Open Earth from Home or bookmark `/apps/earth/globe` on the Hub's public host.
The example at `/embedded/` on Earth's registered app origin runs with colored track
markers. Supply an authorized GLB URL through its `model` query parameter to draw
the model instead.

## Gallery

<table>
  <tr>
    <td width="50%"><img src="assets/readme/swarm.webp" alt="Two swarms of eight aircraft over Stockholm, labelled, with a route and a landmark"><br><sub><b>Live entities.</b> Two swarms of eight, fed by a driver 30 times a second.</sub></td>
    <td width="50%"><img src="assets/readme/airspace.webp" alt="An airspace volume over Arlanda and a route climbing to it from the city"><br><sub><b>Shapes in the air.</b> A 9 km airspace from the ground to 1,200 m, and a route climbing toward it.</sub></td>
  </tr>
  <tr>
    <td width="50%"><img src="assets/readme/ground.webp" alt="Stockholm's Old Town painted green with a hole, a red ring around the palace and a white walking line, all draped over the buildings"><br><sub><b>Shapes on the ground.</b> An area with a hole, a ring and a line, painted over streets and roofs.</sub></td>
    <td width="50%"><img src="assets/readme/data.webp" alt="The Nordic countries and their capitals drawn on the globe from Natural Earth"><br><sub><b>Datasets by URL.</b> Natural Earth's Nordic countries and capitals, fetched and drawn by one script.</sub></td>
  </tr>
  <tr>
    <td width="50%"><img src="assets/readme/follow.webp" alt="A follow camera behind the last aircraft of a red swarm, the rest of the swarm ahead over the city"><br><sub><b>Ride an entity.</b> The follow camera behind the last aircraft of a swarm.</sub></td>
    <td width="50%"><img src="assets/readme/sensor.webp" alt="The view from an aircraft's downward sensor camera over the city"><br><sub><b>See what it sees.</b> The aircraft's sensor, looking 30° down with a narrow view.</sub></td>
  </tr>
</table>

## Draw a scene with one script

An agent calls `edit_scene` with a scene's name and a script. Everything the script puts in reaches every page
showing the scene at once, and all of it applies together, or none of it when the script fails, with the line that did.

```rhai
let ctr = entity("arlanda-ctr");
ctr.label = "Arlanda CTR";
ctr.tint = "#e8423a";
ctr.shape = circle(position(59.6519, 17.9186), 9000).volume(-100, 1200);
put(ctr);

let route = entity("route-a");
route.label = "Route A";
route.tint = "#ffd23a";
route.shape = line([position(59.3275, 18.0546, 600), position(59.45, 18.00, 900), position(59.62, 17.95, 900)]);
put(route);

let old_town = entity("old-town");
old_town.label = "Old Town";
old_town.tint = "#3ae87a";
old_town.shape = polygon(
    [position(59.3220, 18.0640), position(59.3220, 18.0790), position(59.3275, 18.0790), position(59.3275, 18.0640)],
    [[position(59.3240, 18.0690), position(59.3240, 18.0740), position(59.3258, 18.0740), position(59.3258, 18.0690)]]
).ground();
put(old_town);
```

Datasets come by URL. `geojson` reads any GeoJSON into typed features, and a shape's `problem` says why Earth would
refuse it, so a script leaves out what it cannot draw instead of failing:

```rhai
let places = "https://raw.githubusercontent.com/nvkelso/natural-earth-vector/v5.1.2/geojson/ne_110m_populated_places_simple.geojson";
let nordic = ["Sweden", "Norway", "Finland", "Denmark", "Iceland"];
let left_out = [];
for f in geojson(fetch(places)) {
    if !nordic.contains(f.properties.adm0name) { continue; }
    let place = entity(slug(f.properties.name));
    place.label = f.properties.name;
    place.shape = f.geometry.ground();
    if place.shape.problem == () { put(place); } else { left_out.push([f.index, place.shape.problem]); }
}
left_out
```

Then `open_view` gives the link that opens the globe there, showing the scene. The
[draw-earth skill](crates/veoveo-mcp-earth/skills/draw-earth/SKILL.md) gives every type and function.

## Fly entities with a driver

A driver streams changes into a scene with both `earth.globe.view` and `earth.scene.edit`.
The reference driver, `earth-drive`, runs a flight script: which entities
exist, and where each one is at a time. This one circles Stockholm City Hall
([flights/circle.rhai](crates/earth-drive/flights/circle.rhai)):

```rhai
// An aircraft circling Stockholm City Hall, 1.5 km out and 600 m up at 70 m/s, banked
// into the turn. `model()` is the model the driver was given with `--model`.
fn entities() {
    let rq180 = entity("rq180");
    rq180.label = "RQ-180";
    rq180.model = model();
    rq180.props = #{speed: 70};
    [rq180]
}

fn pose(id, t) {
    let centre = position(59.3275, 18.0546);
    let radius = 1500.0;
    let speed = 70.0;
    let around = (speed * t / radius).to_degrees() % 360.0;
    let at = destination(centre, around, radius);
    at.alt = 600.0;
    pose(at, (around + 90.0) % 360.0, 0.0, atan(speed * speed / (9.81 * radius)).to_degrees())
}
```

```sh
earth-drive crates/earth-drive/flights/swarm.rhai --scene swarm-1 \
    --origin https://earth.apps.example --hub https://hub.example --model https://models.example/rq-180.glb
```

The driver flies as the person signed in with the SDK's command line, keeps its sign-in through renewals, and joins
again by itself when its connection ends; only Ctrl-C stops it.

## Write your own camera

Every camera but the free one is a Rhai script, and a scene can offer its own. The built-in `follow`
([cameras/follow.rhai](crates/earth-viewer/cameras/follow.rhai)):

```rhai
// Behind and above its entity, turning with its heading over half a second and ignoring
// its roll. Drag orbits and the wheel zooms around the entity.
fn title() { "Follow" }

fn start(scene, target, option) {
    if target == () { return (); }
    let entity = scene.entities[target];
    if entity == () { return (); }
    #{target: target, range: 120.0, turn: 0.0, pitch: -12.0, heading: entity.heading}
}

fn frame(input, scene) {
    let entity = scene.entities[this.target];
    if entity == () { return (); }
    this.turn -= input.drag.x * 0.25;
    this.pitch = clamp(this.pitch - input.drag.y * 0.25, -89.0, 10.0);
    this.range = clamp(this.range * exp(-input.wheel * 0.15), 5.0, 100000.0);
    this.heading = ease_angle(this.heading, entity.heading, input.dt, 0.5);
    look_at(entity.position, this.range, this.heading + this.turn, this.pitch)
}
```

## For agents

| Surface | What it does |
|---|---|
| `open_view` | The link that opens the globe at a view: a point, a distance, a heading and a pitch, and the scene it shows |
| `edit_scene` | Runs a Rhai script against a scene: `put`, `get`, `entities`, `remove` and `fetch`, with Earth's types and shapes |
| `find_place` | Up to five places for a name or an address, each with a view that frames it |
| `ui://earth/globe` | The App: the place a view shows, and the button that opens the globe there |
| [fly-earth](crates/veoveo-mcp-earth/skills/fly-earth/SKILL.md), [draw-earth](crates/veoveo-mcp-earth/skills/draw-earth/SKILL.md) | The skills: sending a person to a place, and drawing in a scene |

The design is [crates/veoveo-mcp-earth/DESIGN.md](crates/veoveo-mcp-earth/DESIGN.md), and the agent manual is
[AGENTS.md](AGENTS.md) with its [crate delta](crates/veoveo-mcp-earth/AGENTS.md).

## How it is built

| Crate | What it is |
|---|---|
| `crates/veoveo-mcp-earth` | The server: MCP through the Hub SDK, the App, the app origin with the globe's files, the scenes and their edits, and the forwarder that adds the installation's tiles key on the way, from OpenShell's custody, so no browser and no process of the server holds it |
| `crates/earth-viewer` | The globe: the [VeoveoAI fork](https://github.com/VeoveoAI/bevy_3d_tiles) of `bevy_3d_tiles` in WASM on WebGPU, with the cameras, the entities and the shapes |
| `crates/earth-scene` | What the server, the globe and drivers share: the scene's messages, shapes, and Earth's Rhai |
| `crates/earth-drive` | The reference driver |

## Build and check

```sh
cargo test --workspace
cargo clippy --locked --target wasm32-unknown-unknown -p earth-viewer -- -D warnings
```

Docker is another option for running component checks.

```sh
docker build --target check .
```

The factory builds the globe and the server with [openshell/run](openshell/run) in the environment of
[openshell/image](openshell/image/Dockerfile), and asks the installation for its tiles provider in
[openshell/providers.yaml](openshell/providers.yaml).

On your own machine, with your own key for the tiles source, after the globe steps of `openshell/run`:

```sh
GOOGLE_MAPS_API_KEY=… cargo run -p veoveo-mcp-earth --example local_globe
```

opens the app origin at `http://localhost:8809`, behind the SDK's own authentication with the test Hub's tokens.

### Chrome on Linux with NVIDIA

Open `chrome://flags/#enable-vulkan`, set **Vulkan** to **Enabled**, and restart Chrome.

## License

Apache-2.0. `crates/earth-viewer/web/` holds copied browser files under their own licenses, listed in its
[README](crates/earth-viewer/web/README.md).
