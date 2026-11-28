---
name: fly-earth
description: Send a person to a place on the Earth, in a globe of Google's photorealistic 3D tiles they fly over in their browser. Use when someone wants to see a place, a building, a site or a route in 3D, or asks where something is.
---

# Fly the Earth

The Earth server shows a globe of Google's photorealistic 3D tiles on its own web origin. You send a person there with a
link; you do not see the globe yourself.

## Send a person to a place

Call `earth__open_view` with the place's `lat` and `lon` in degrees. Choose the rest by what they want to see:

| Field | Meaning | Default | Good values |
|---|---|---|---|
| `height` | Camera metres above the WGS84 ellipsoid | 1500 | 300–800 for a building or street, 1500–5000 for a district, 20000–100000 for a city or coast, 20000000 for the whole Earth |
| `heading` | Degrees clockwise from north the camera faces | 0 | Face the side of a building you want to show |
| `pitch` | Degrees below the horizon | -45 | -90 looks straight down; -20 to -35 shows skylines |

Heights are above the ellipsoid, not the ground: add the terrain's elevation in high places, such as about 2400 m in
Bogotá or 3600 m in La Paz.

The result's `url` opens the globe there for a signed-in person, and its `app`, `ui://earth/globe`, shows the place with
a button that opens it. Give the person the link, or show the App where the host shows Apps. The person's address bar
follows their flight, so a link they copy opens what they see.

## What the person can do

The controls are CesiumJS's:

- Drag with the left button to spin the globe; the point under the pointer stays under it.
- Scroll, or drag with the right button, to zoom toward the point under the pointer.
- Drag with the middle button, or Ctrl and the left button, to tilt and turn around the centre of the screen.
- Drag with Shift and the left button to look around from where the camera is.

The globe needs WebGPU: a current Chrome, Edge, Safari or Firefox.

Each globe opening a session of Google's tiles is billed to the installation, so open a view when the person asks to see
a place, not speculatively.
