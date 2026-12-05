// Экранная видимость солнца перед пространственным фильтром и shadow TAA.
#import "csm_visibility.wgsl"

@group(1) @binding(0) var g_depth: texture_depth_2d;
@group(1) @binding(1) var shadow_atlas: texture_depth_2d;
@group(1) @binding(2) var g_normal_rough: texture_2d<f32>;
@group(1) @binding(3) var linear_sampler: sampler;

@fragment
fn fs_march(in: VsOut) -> @location(0) f32 {
    let dims = vec2f(textureDimensions(g_depth));
    let pix = vec2i(in.uv * dims);
    let depth = textureLoad(g_depth, pix, 0);
    if (depth >= 1.0) {
        return 1.0;
    }
    let world = world_pos(in.uv, depth);
    let n = g1_normal_world(textureLoad(g_normal_rough, pix, 0));
    let jitter = vec2f(7.0, -13.0) * frame.params.x;
    return csm_visibility(shadow_atlas, world, n, jitter);
}
