// The sky behind the tiles: one triangle over the whole screen at the far plane, coloured
// per pixel by how much air its ray passes through over the Earth.

import bevy_pbr::render::mesh_view_bindings::view;

struct Sky {
    // The local vertical at the camera, in the world frame.
    up: vec3<f32>,
    // The camera's height above the ellipsoid, metres.
    height: f32,
}

@group(constants::MATERIAL_BIND_GROUP) @binding(0) var<uniform> sky: Sky;

const EARTH_RADIUS: f32 = 6371000.0;
// The air thins by e with every SCALE metres of height, and ends at TOP: a scale height
// about twice the real one, so that the rim stays visible from orbit.
const SCALE: f32 = 15000.0;
const TOP: f32 = 150000.0;
// Samples on each side of the ray's lowest point.
const SAMPLES: i32 = 8;
// Linear RGB.
const ZENITH: vec3<f32> = vec3(0.045, 0.16, 0.62);
const HORIZON: vec3<f32> = vec3(0.50, 0.68, 0.90);
const GROUND: vec3<f32> = vec3(0.010, 0.014, 0.020);

struct VertexOutput {
    @builtin(position) position: vec4<f32>,
    @location(0) ndc: vec2<f32>,
}

// The mesh is the triangle (-1,-1), (3,-1), (-1,3) in clip space, which covers the
// screen; depth 0 is the far plane of Bevy's reverse-Z projection.
@vertex
fn vertex(@location(0) position: vec3<f32>) -> VertexOutput {
    var out: VertexOutput;
    out.position = vec4(position.xy, 0.0, 1.0);
    out.ndc = position.xy;
    return out;
}

// Where a ray from `r` metres from the centre, at cosine `mu` to the vertical, crosses a
// sphere: t² + 2·r·mu·t + c = 0 with c = r² − radius², which the caller forms from
// heights so that f32 keeps it. x = near, y = far, z = 1 when it crosses.
fn crossings(r: f32, mu: f32, c: f32) -> vec3<f32> {
    let b = r * mu;
    let disc = b * b - c;
    if disc < 0.0 {
        return vec3(0.0);
    }
    let far = -b + sqrt(disc);
    if far <= 0.0 {
        return vec3(0.0);
    }
    // The product of the roots is c: the near one without cancellation.
    return vec3(c / far, far, 1.0);
}

// The air along t ∈ [start, end] of the ray, in units of the column straight up from sea
// level: sampled more densely toward `start`, where the ray is lowest.
fn air_along(r: f32, mu: f32, start: f32, end: f32) -> f32 {
    let length = end - start;
    if length <= 0.0 {
        return 0.0;
    }
    var air = 0.0;
    for (var i = 0; i < SAMPLES; i++) {
        let s = (f32(i) + 0.5) / f32(SAMPLES);
        let t = start + length * s * s;
        // The height at t: |p + t·d| − R, formed without subtracting Earth-sized numbers.
        let h = r - EARTH_RADIUS;
        let reach = sqrt(r * r + 2.0 * r * mu * t + t * t);
        let height = (h * (2.0 * EARTH_RADIUS + h) + 2.0 * r * mu * t + t * t) / (reach + EARTH_RADIUS);
        air += exp(-max(height, 0.0) / SCALE) * 2.0 * s * length / f32(SAMPLES);
    }
    return air / SCALE;
}

@fragment
fn fragment(in: VertexOutput) -> @location(0) vec4<f32> {
    let on_near = view.view_from_clip * vec4(in.ndc, 1.0, 1.0);
    let dir = normalize((view.world_from_view * vec4(on_near.xyz / on_near.w, 0.0)).xyz);
    let h = max(sky.height, 0.0);
    let r = EARTH_RADIUS + h;
    let mu = dot(dir, sky.up);

    let shell = crossings(r, mu, (h - TOP) * (2.0 * EARTH_RADIUS + h + TOP));
    if shell.z == 0.0 {
        return vec4(0.0, 0.0, 0.0, 1.0);
    }
    let enter = max(shell.x, 0.0);
    var leave = shell.y;
    let ground = crossings(r, mu, h * (2.0 * EARTH_RADIUS + h));
    let on_ground = mu < 0.0 && ground.z == 1.0;
    if on_ground {
        leave = min(leave, max(ground.x, 0.0));
    }
    // Split at the ray's lowest point, where the air is thickest.
    let lowest = clamp(-r * mu, enter, leave);
    let air = air_along(r, -mu, -lowest, -enter) + air_along(r, mu, lowest, leave);
    // 1 straight up from sea level, about 26 along the horizon.
    let colour = mix(ZENITH, HORIZON, smoothstep(1.0, 12.0, air)) * (1.0 - exp(-1.6 * air));
    if on_ground {
        return vec4(mix(GROUND, colour, 1.0 - exp(-0.5 * air)), 1.0);
    }
    return vec4(colour, 1.0);
}
