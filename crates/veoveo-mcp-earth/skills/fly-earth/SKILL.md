---
name: fly-earth
description: Send a person to a place on the Earth, in a globe of 3D tiles they fly over in their browser. Use when someone wants to see a place, a building, a site or a route in 3D, or asks where something is.
---

# Fly the Earth

The Earth server shows a globe of 3D tiles on its own web origin. You send a person there with a
link; you do not see the globe yourself.

## Find a place

When you know a place's name or address but not its coordinates, call `find_place` with it as `query`, such as
`"Eiffel Tower"` or `"Stortorget 2, Stockholm"`. It answers up to five places, the likeliest first, each with its
`address`, `lat`, `lon` and a `view` that frames it. Pick the one the person means; if several fit, ask. Each search is
billed to the installation, so search once for what you need.

## Send a person to a place

Call `open_view` with the `lat` and `lon` of the place to look at, in degrees, or with a found place's `view`. The globe puts that point at the
centre of the screen and finds the ground beneath it, so you do not need its elevation. Choose the rest by what they want
to see:

| Field | Meaning | Default | Good values |
|---|---|---|---|
| `range` | Metres from the camera to the point | 1500 | 300–800 for a building, 1500–4000 for a district, 15000–60000 for a city or coast, 20000000 for the whole Earth |
| `heading` | Degrees clockwise from north the camera faces | 0 | Face the side of a building you want to show: 180 looks at it from the north |
| `pitch` | Degrees below the horizon the camera looks | -45 | -90 looks straight down; -20 to -35 shows skylines |
| `alt` | The point's metres above the WGS84 ellipsoid | the ground | Only to look at something above the ground, such as the top of a tower |
| `scene` | A scene for the globe to show, by name: 1–64 lowercase letters, digits or `-` | none | The scene you drew the places, routes or areas in |

`open_view` only opens a view; it draws nothing. To show several places, routes or areas, put them in a scene with
`edit_scene` (the `draw-earth` skill says how), then open a view that names that scene: look at a point between
them with a `range` that takes them all in, roughly twice the distance across them.

The result's `url` opens the globe there for a signed-in person, and its `app`, `ui://earth/globe`, shows the place with
a button that opens it. Give the person the link, or show the App where the host shows Apps. The person's address bar
follows their flight, so a link they copy opens what they see.

## Open a Sim view

Use `earth__open_simulation` for a caller-authorized geographic Sim run or
retained pose recording. A recording can open at an exact measured tick.
The event label comes from the run's authored world, for example Delivery or
Station inspection. **Next event** seeks to a recorded or still available
live observation. An empty view shows No qualifying events. The marker helps
a person navigate measured poses. Verify the native receipt, observation
identity or metric under Sim's evidence contract before making an economic
or scientific claim about that event.

## What the person can do

The controls are CesiumJS's:

- Drag with the left button to spin the globe; the point under the pointer stays under it.
- Scroll, or drag with the right button, to zoom toward the point under the pointer; double-click to zoom halfway to it.
- Drag with the middle button, or Ctrl and the left button, to tilt and turn around the centre of the screen.
- Drag with Shift and the left button to look around from where the camera is.
- Arrow keys or W A S D move over the ground, + and − zoom, Q and E turn.
- The compass turns the view north up, a button looks straight down, and another copies a link to the view.
- With `search=1` added to the view's address, a search box at the top left finds a place by name or address and
  flies there. Without it the page has no search box.

The globe needs WebGPU: a current Chrome, Edge, Safari or Firefox.

Each globe opening a session of the tiles is billed to the installation, so open a view when the person asks to see
a place, not speculatively.
