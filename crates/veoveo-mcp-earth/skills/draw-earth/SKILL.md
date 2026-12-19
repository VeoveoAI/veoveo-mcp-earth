---
name: draw-earth
description: Draw on the Earth globe for a person - points, routes, areas, airspaces and other volumes, and GeoJSON datasets such as boundaries and places - in a scene they see live in their browser, with one Rhai script per call. Use when someone wants places marked, a route or zone shown, or geographic data drawn in 3D over 3D tiles.
---

# Draw on the Earth

A scene is a named set of entities the globe shows: points, lines, areas and volumes, and aircraft or vehicles that
programs drive. Use `earth__edit_scene` with `earth.scene.edit`, giving the scene name and a Rhai script.
Use `earth__open_view` with `earth.globe.view` and the same scene to give the person its globe link.
Pages already showing the scene receive updates as you edit.

Find the `ai.veoveo/rhai` link on the available edit tool and read the advertised
context and validator. The context declares the revision-one profile, actual
Earth bindings, effects and limits. Call `earth__validate_scene_script` with
your source to check it before applying an edit. Validation never evaluates
fetches or writes a scene. Imports and dynamic code evaluation are disabled.
The later edit checks current authority, typed values and applies its draft
atomically.

A script's changes apply together when it ends without an error, and not at all when it fails: the error names its line
and column, so fix the script and call again. The answer lists the ids you put and removed and the script's last value.

## Earth's types

Everything a script gets from Earth, and everything it gives, is one of these types; set their fields with `=`.

| Type | Fields | Made by |
|---|---|---|
| `Position` | `lat`, `lon`, `alt` (metres above the WGS84 ellipsoid, or `()`) | `position(lat, lon)`, `position(lat, lon, alt)` |
| `Shape` | `kind`, `positions`, `parts`, `altitude_mode`, `floor`, `ceiling`, `bytes`, `problem` | `point`, `line`, `polygon`, `circle`, `combine` (below) |
| `Pose` | `position`, `heading`, `pitch`, `roll` (degrees), or `x`, `y`, `z` under a parent | `pose(position)`, `pose(position, heading, pitch, roll)`, `pose(x, y, z)` |
| `Model` | `url`, the URL of a glTF binary (`.glb`) file | `model(url)` |
| `Entity` | `id`, `label`, `tint` (`"#rrggbb"`), `shape`, `pose`, `model`, `parent`, `props` (a map) | `entity(id)` |
| `Feature` | `index`, `id`, `geometry` (a `Shape`), `problem`, `properties` (a map), `tint`, `title` | `geojson(text)` |

An id is 1–64 letters, digits, `.`, `_` or `-`; `slug(text)` makes one of any name. A label is 1–80 characters.

## The scene

| Function | What it does |
|---|---|
| `put(entity)` | Puts an `Entity` in, or replaces yours with the same `id` |
| `remove(id)` | Removes your entity and its children |
| `get(id)` | One `Entity`, or `()` |
| `entities()` | Every `Entity` in the scene, including ones a program drives |
| `fetch(url)` | The text at any `http` or `https` URL, such as a GeoJSON file; a URL of the platform this server runs on is fetched as the person; 16 MiB per call in all |

An entity is either a point with a `pose` (and optionally a `model`; without one it shows as a dot), or a `shape`, which
its positions place and which has no pose. You can change only what your own edits put in.

## Shapes

| Function | Makes |
|---|---|
| `point(position)` | A place: a dot and its label |
| `line(positions)` | A line through the positions |
| `polygon(outline)`, `polygon(outline, holes)` | An area; rings close themselves |
| `circle(centre, radius)` | An area: the points `radius` metres (1 to 1,000,000) from the centre |
| `combine(shapes)` | Areas into one multi-area, or lines into one multi-line: one entity for many features |
| `shape.ground()` | The shape painted on whatever is beneath it: ground, roofs, bridges. Altitudes are not needed |
| `shape.volume(floor, ceiling)` | An area between two heights, metres above the ellipsoid, such as an airspace |
| `shape.with_alt(metres)` | Every position at one altitude |
| `shape.simplify(metres)` | Fewer positions, none moved more than `metres`; for large boundaries |

A shape is drawn where its positions are, so each position needs its altitude, unless the shape is on the `ground()` or
a `volume`. Edges follow the Earth's curve. Lines are 2 pixels wide; areas and volumes are filled at 35% of their tint
and outlined. A volume whose floor is below the ground stands on it, as an airspace "from the surface" does. Each line
and area lies within 80° of its own middle, and one entity's shape is at most 1 MiB (`shape.bytes`; `simplify` it). A
shape's `problem` says why Earth would refuse it, or is `()`.

Measures: `destination(position, bearing, metres)` gives a `Position`; `bearing(a, b)` and `distance(a, b)` take two
`Position`s. Bearings are degrees clockwise from north.

## Examples

A route at altitude, a zone on the ground, an airspace and a labelled point:

```rhai
let route = entity("route-a");
route.label = "Route A";
route.tint = "#3a74e8";
route.shape = line([position(59.33, 18.07, 600), position(59.45, 18.00, 900), position(59.60, 17.95, 900)]);
put(route);

let old_town = entity("old-town");
old_town.label = "Old Town";
old_town.shape = polygon([position(59.3225, 18.065), position(59.3225, 18.078), position(59.3265, 18.078), position(59.3265, 18.065)]).ground();
put(old_town);

let ctr = entity("arlanda-ctr");
ctr.label = "Arlanda CTR";
ctr.tint = "#e8423a";
ctr.shape = circle(position(59.6519, 17.9186), 9000).volume(-100, 1200);
put(ctr);

let hall = entity("city-hall");
hall.label = "City Hall";
hall.pose = pose(position(59.3275, 18.0546, 30));
put(hall);
```

A dataset by its URL, one entity per feature on the ground, leaving out what Earth cannot draw:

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

A country, simplified to fit and to draw quickly:

```rhai
let countries = "https://raw.githubusercontent.com/nvkelso/natural-earth-vector/v5.1.2/geojson/ne_110m_admin_0_countries.geojson";
for f in geojson(fetch(countries)) {
    if f.properties.ADMIN != "Sweden" { continue; }
    let country = entity(f.properties.ISO_A3);
    country.label = f.properties.NAME;
    country.shape = f.geometry.ground().simplify(1000);
    put(country);
}
get("SWE").shape.positions.len()
```

Changing something later:

```rhai
let hall = get("city-hall"); hall.tint = "#e8423a"; put(hall); remove("route-a");
```

Whether a URL can be reached is the installation's network policy; a refusal comes back as the script's error, with
what answered. Then open it: `open_view` with the `lat`, `lon` and `range` that take it in, and `"scene"`. A scene holds at most
256 entities; `combine` many features into one when there are more. What edits put in stays until removed or until the
server restarts.
