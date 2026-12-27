// Dedicated optional group, shared by visible clouds, capture and direct shadow.
@group(1) @binding(0) var thickness_map: texture_2d<f32>;
@group(1) @binding(1) var thickness_repeat: sampler;
fn local_cloud_thickness(advected_xz: vec2f, repeat_m: f32) -> f32 {
    return textureSampleLevel(thickness_map, thickness_repeat, advected_xz / max(repeat_m, 1.), 0.).r;
}
