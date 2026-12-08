// A shape on the ground: columns from the lowest to the highest point of the tiles drawn,
// whose back faces cover every pixel where the tiles' surface could lie inside them. Each pixel
// reads the tiles' depth from the surface view, which draws the tiles alone, rebuilds the
// surface point there, and is painted only when that point lies inside its column's
// planes, every one through the Earth's centre. The pixel's depth is the surface's, tested
// against the depth buffer the models and a host's meshes wrote, so nothing in front of the
// surface is ever painted.

import bevy_pbr::render::mesh_functions::{get_world_from_local, get_local_from_world};
import bevy_pbr::render::mesh_view_bindings::view;
import bevy_pbr::render::view_transformations::{position_ndc_to_world, frag_coord_to_ndc, position_world_to_clip};

struct Ground {
    // Linear RGB and alpha.
    color: vec4<f32>,
    // A line's width in physical pixels; 0 for an area.
    width_px: f32,
    // The lowest and highest point of the tiles drawn, metres above the ellipsoid along the
    // ray from the Earth's centre.
    low_m: f32,
    high_m: f32,
}

@group(constants::MATERIAL_BIND_GROUP) @binding(0) var<uniform> ground: Ground;
// The tiles' depth, as the surface view drew them this frame.
@group(constants::MATERIAL_BIND_GROUP) @binding(1) var surface: texture_depth_2d;

struct Vertex {
    @builtin(instance_index) instance_index: u32,
    // The foot on the ellipsoid, from the anchor.
    @location(0) position: vec3<f32>,
    // Up the ray from the Earth's centre; `w` 0 at the foot of the column, 1 at its top.
    @location(5) up: vec4<f32>,
    // Which way, and how far per metre of the line's width, the vertex is pushed out.
    @location(1) out: vec3<f32>,
    @location(2) plane0: vec4<f32>,
    @location(3) plane1: vec4<f32>,
    @location(4) plane2: vec4<f32>,
}

struct VertexOutput {
    @builtin(position) position: vec4<f32>,
    @location(0) @interpolate(flat) plane0: vec4<f32>,
    @location(1) @interpolate(flat) plane1: vec4<f32>,
    @location(2) @interpolate(flat) plane2: vec4<f32>,
    @location(3) @interpolate(flat) instance_index: u32,
}

struct FragmentOutput {
    @location(0) color: vec4<f32>,
    @builtin(frag_depth) depth: f32,
}

// Metres one physical pixel spans at `distance` metres from the camera.
fn pixel_metres(distance: f32) -> f32 {
    return distance * 2.0 / (view.clip_from_view[1][1] * view.viewport.w);
}

@vertex
fn vertex(in: Vertex) -> VertexOutput {
    let world_from_local = get_world_from_local(in.instance_index);
    var local = in.position + in.up.xyz * mix(ground.low_m, ground.high_m, in.up.w);
    if ground.width_px > 0.0 {
        let at = (world_from_local * vec4(local, 1.0)).xyz;
        // Twice the half width and a metre, so the box holds the line wherever its pixels
        // fall between near and far vertices.
        let push = ground.width_px * pixel_metres(distance(at, view.world_position)) + 1.0;
        local = local + in.out * push;
    }
    let world = world_from_local * vec4(local, 1.0);
    var out: VertexOutput;
    out.position = position_world_to_clip(world.xyz);
    out.plane0 = in.plane0;
    out.plane1 = in.plane1;
    out.plane2 = in.plane2;
    out.instance_index = in.instance_index;
    return out;
}

fn side(plane: vec4<f32>, p: vec3<f32>) -> f32 {
    return dot(plane.xyz, p) + plane.w;
}

@fragment
fn fragment(in: VertexOutput) -> FragmentOutput {
    let depth = textureLoad(surface, vec2<i32>(in.position.xy), 0);
    // Reverse-Z: the far plane, the sky, is 0.
    if depth <= 0.0 {
        discard;
    }
    let ndc = vec3(frag_coord_to_ndc(in.position).xy, depth);
    let world = position_ndc_to_world(ndc);
    let p = (get_local_from_world(in.instance_index) * vec4(world, 1.0)).xyz;
    if ground.width_px > 0.0 {
        let half = 0.5 * ground.width_px * pixel_metres(distance(world, view.world_position));
        if abs(side(in.plane0, p)) > half || side(in.plane1, p) < -half
            || side(in.plane2, p) < -half {
            discard;
        }
    } else if side(in.plane0, p) < 0.0 || side(in.plane1, p) < 0.0 || side(in.plane2, p) < 0.0 {
        discard;
    }
    var out: FragmentOutput;
    out.color = ground.color;
    out.depth = depth;
    return out;
}
