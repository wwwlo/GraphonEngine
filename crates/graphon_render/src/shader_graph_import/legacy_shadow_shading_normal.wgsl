#import "csm_visibility.wgsl"

@group(1) @binding(6) var sg_shadow_atlas: texture_depth_2d;
@group(1) @binding(7) var sg_shadow_sampler: sampler;

fn sg_custom_shadow(world: vec3f, normal: vec3f) -> f32 {
    let strength = clamp(frame.shadows.x, 0.0, 1.0);
    if (strength <= 0.0001) {
        return 1.0;
    }
    // До shadow TAA используем стабильную в мире ориентацию диска.
    let vis = csm_visibility(sg_shadow_atlas, world, normal, vec2f(0.0));
    return mix(1.0, vis, strength);
}
