// A line a fixed width on screen: each part a quad whose vertices hold their own end and the
// part's other end. Both ends are projected, the end behind the camera moved along the part
// to just in front of it, and each vertex pushed out on the screen across the part by half
// the width, and beyond its end by half the width, so parts meet without a gap.

import bevy_pbr::render::mesh_functions::get_world_from_local;
import bevy_pbr::render::mesh_view_bindings::view;
import bevy_pbr::render::view_transformations::position_world_to_clip;

struct Line {
    // Linear RGB and alpha.
    color: vec4<f32>,
    // The width in physical pixels.
    width_px: f32,
}

@group(constants::MATERIAL_BIND_GROUP) @binding(0) var<uniform> line: Line;

struct Vertex {
    @builtin(instance_index) instance_index: u32,
    // This vertex's end of its part, and the other end, from the anchor.
    @location(0) position: vec3<f32>,
    @location(1) other: vec3<f32>,
    // `x` the side, −1 or 1; `y` the end, −1 the part's start, 1 its end.
    @location(2) corner: vec2<f32>,
}

// How far in front of the camera an end behind it is moved, in clip space's `w`.
const NEAR_W: f32 = 0.01;

@vertex
fn vertex(in: Vertex) -> @builtin(position) vec4<f32> {
    let world_from_local = get_world_from_local(in.instance_index);
    var own = position_world_to_clip((world_from_local * vec4(in.position, 1.0)).xyz);
    var opposite = position_world_to_clip((world_from_local * vec4(in.other, 1.0)).xyz);
    if own.w < NEAR_W && opposite.w < NEAR_W {
        // The whole part is behind the camera: nothing to draw.
        return vec4(0.0, 0.0, 0.0, 1.0);
    }
    if own.w < NEAR_W {
        own = mix(own, opposite, (NEAR_W - own.w) / (opposite.w - own.w));
    } else if opposite.w < NEAR_W {
        opposite = mix(opposite, own, (NEAR_W - opposite.w) / (own.w - opposite.w));
    }
    let half_size = view.viewport.zw * 0.5;
    let here = own.xy / own.w * half_size;
    let there = opposite.xy / opposite.w * half_size;
    // From the part's start toward its end, on the screen.
    var along = (there - here) * -in.corner.y;
    if dot(along, along) < 1e-12 {
        along = vec2(1.0, 0.0);
    }
    along = normalize(along);
    let across = vec2(-along.y, along.x);
    let push = (across * in.corner.x + along * in.corner.y) * (0.5 * line.width_px);
    return vec4(own.xy + push / half_size * own.w, own.z, own.w);
}

@fragment
fn fragment() -> @location(0) vec4<f32> {
    return line.color;
}
