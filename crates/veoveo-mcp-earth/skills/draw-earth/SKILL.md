---
name: draw-earth
description: Draw on the Earth globe for a person - points, routes, areas, airspaces and other volumes, and GeoJSON datasets such as boundaries - in a scene they see live in their browser, with one Rhai script per call. Use when someone wants places marked, a route or zone shown, or geographic data drawn in 3D over Google's photorealistic tiles.
---

# Draw on the Earth

A scene is a named set of entities the globe shows: points, lines, areas and volumes, and aircraft or vehicles that
programs drive. You change a scene with `earth__edit_scene`, giving its `scene` name and a Rhai `script`, and you show it
to the person with `earth__open_view` and the same `scene`. Pages already showing the scene update at once, so you can
edit it again while the person watches. You do not see the globe yourself.

A script's changes apply together when it ends without an error, and not at all when it fails: the error names its line
and column, so fix the script and call again. The answer lists the ids you put and removed and the script's last value.

## The scene

| Function | What it does |
|---|---|
| `put(entity)` | Puts an entity in, or replaces yours with the same `id` |
| `remove(id)` | Removes your entity and its children |
| `get(id)` | One entity as a map, or `()` |
| `entities()` | Every entity in the scene, including ones a program drives, as maps |
| `lore(repository, branch, path)` | A text file from Lore, read as the person, such as a GeoJSON dataset; 16 MiB per call in all |

An entity is a map. Every entity has an `id` (1–64 letters, digits, `.`, `_` or `-`) and may have a `label` (1–80
characters), a `tint` (`"#rrggbb"`) and `props` (any map, which the globe does not read). Besides those it is one of:

- **A point**: `lat`, `lon` and `alt` (metres above the WGS84 ellipsoid), and optionally `heading`, `pitch` and `roll` in
  degrees and a `model`, `#{repository, branch, path}` of a `.glb` file in Lore. Without a model it shows as a dot.
- **A shape**: `shape`, made with the functions below. A shape has no `lat` or `lon` of its own; its positions place it.

You can change only what your own edits put in; a program's entities and other people's are read-only to you.

## Shapes

A point inside a shape is `#{lat, lon}`, `#{lat, lon, alt}`, or a GeoJSON position `[lon, lat]` or `[lon, lat, alt]`
(longitude first, as GeoJSON writes it).

| Function | Makes |
|---|---|
| `line(points)` | A line through the points |
| `polygon(outline)`, `polygon(outline, holes)` | An area; rings close themselves |
| `circle(centre, radius)` | An area: the points `radius` metres (1 to 1,000,000) from the centre |
| `volume(area, floor, ceiling)` | The area between two heights, metres above the ellipsoid, such as an airspace |
| `ground(shape)` | The shape painted on whatever is beneath it: ground, roofs, bridges. Altitudes are not needed |
| `geojson(text)` | GeoJSON as maps and arrays; each feature's `geometry` is a shape as it is |

Every shape is drawn where its positions are (`absolute`), so each position needs its altitude, unless the shape is a
`volume` or on the `ground`. Edges follow the Earth's curve. Lines are 2 pixels wide; areas and volumes are filled at 35%
of their tint and outlined. A volume whose floor is below the ground stands on it, as an airspace "from the surface"
does. Keep a shape within 80° of its middle.

Measures: `destination(lat, lon, bearing, metres)` gives `#{lat, lon}`; `bearing(a, b)` and `distance(a, b)` take two
points (or four numbers). Bearings are degrees clockwise from north.

## Examples

A route at altitude, a zone on the ground, a volume around an airport and a labelled point:

```rhai
let arlanda = #{lat: 59.6519, lon: 17.9186};
put(#{id: "route-a", label: "Route A", tint: "#3a74e8",
      shape: line([#{lat: 59.33, lon: 18.07, alt: 600}, #{lat: 59.45, lon: 18.00, alt: 900}, #{lat: 59.60, lon: 17.95, alt: 900}])});
put(#{id: "old-town", label: "Old Town", tint: "#e8a23a",
      shape: ground(polygon([[18.065, 59.3225], [18.078, 59.3225], [18.078, 59.3265], [18.065, 59.3265]]))});
put(#{id: "arlanda-ctr", label: "Arlanda CTR", tint: "#e8423a", shape: volume(circle(arlanda, 9000), -100, 1200)});
put(#{id: "city-hall", label: "City Hall", lat: 59.3275, lon: 18.0546, alt: 30});
```

A dataset from Lore, one entity per feature, on the ground:

```rhai
let data = geojson(lore("a7b11f8dbd4f07e0d3685e30a447acca", "main", "crates/earth-scene/tests/data/stockholm-county.geojson"));
for feature in data.features {
    put(#{id: feature.properties.iso_3166_2, label: feature.properties.name, tint: "#3a74e8",
          shape: ground(feature.geometry)});
}
```

A ring of eight points around a place, and changing one later:

```rhai
for k in 0..8 {
    let p = destination(59.3293, 18.0686, k * 45.0, 2000.0);
    put(#{id: `ring-${k}`, label: `R${k}`, lat: p.lat, lon: p.lon, alt: 50});
}
```

```rhai
let p = get("ring-3"); p.tint = "#e8423a"; put(p); remove("ring-7");
```

Then open it: `earth__open_view` with the `lat`, `lon` and `range` that take it in, and `"scene"`. A scene holds at most
256 entities; one entity's shape is at most 1 MiB. What edits put in stays until removed or until the server restarts.
