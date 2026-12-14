// The stock forward unlit path with a bounded attenuation from the simulation sun.
import bevy_pbr::{
    decal::clustered::apply_decals,
    render::{
        forward_io::{FragmentOutput, VertexOutput},
        mesh_view_bindings::lights,
        mesh_view_types::DIRECTIONAL_LIGHT_FLAGS_SHADOWS_ENABLED_BIT,
        pbr_fragment::pbr_input_from_standard_material,
        pbr_functions::{alpha_discard, main_pass_post_lighting_processing},
        shadows::fetch_directional_shadow,
        view_transformations::position_world_to_view,
    },
};

@if(VISIBILITY_RANGE_DITHER)
import bevy_pbr::render::pbr_functions::visibility_range_dither;

@fragment
fn fragment(input: VertexOutput, @builtin(front_facing) front: bool) -> FragmentOutput {
    @if(VISIBILITY_RANGE_DITHER)
    visibility_range_dither(input.position, input.visibility_range_dither);

    var pbr = pbr_input_from_standard_material(input, front);
    pbr.material.base_color = alpha_discard(
        pbr.material.flags, pbr.material.alpha_cutoff, pbr.material.base_color,
    );
    apply_decals(&pbr);
    let base = pbr.material.base_color;
    var attenuation = 1.0;
    let view_z = position_world_to_view(pbr.world_position.xyz).z;
    for (var i = 0u; i < lights.n_directional_lights; i += 1u) {
        let light = &lights.directional_lights[i];
        if (((*light).flags & DIRECTIONAL_LIGHT_FLAGS_SHADOWS_ENABLED_BIT) == 0u || (*light).num_cascades == 0u) {
            continue;
        }
        let far = (*light).cascades[(*light).num_cascades - 1u].far_bound;
        if (-view_z < far) {
            let visibility = fetch_directional_shadow(
                i, pbr.world_position, pbr.world_normal, view_z, pbr.frag_coord.xy,
            );
            let fade = 1.0 - smoothstep(0.8 * far, far, -view_z);
            attenuation = 1.0 - 0.27 * fade * (1.0 - clamp(visibility, 0.0, 1.0));
        }
        break;
    }
    var out: FragmentOutput;
    out.color = main_pass_post_lighting_processing(pbr, vec4<f32>(base.rgb * attenuation, base.a));
    return out;
}
