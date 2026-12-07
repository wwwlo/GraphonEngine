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

// Only the opt-in VGSF pipeline uses the second attachment.
struct ShadowMarchGuided {
    @location(0) visibility: f32,
    @location(1) guide: vec2f,
}

@fragment
fn fs_march_guided(in: VsOut) -> ShadowMarchGuided {
    let dims = vec2f(textureDimensions(g_depth));
    let pix = vec2i(in.uv * dims);
    let depth = textureLoad(g_depth, pix, 0);
    if (depth >= 1.0) {
        return ShadowMarchGuided(1.0, vec2f(-1.0, 0.0));
    }
    let world = world_pos(in.uv, depth);
    let normal = g1_normal_world(textureLoad(g_normal_rough, pix, 0));
    let jitter = vec2f(7.0, -13.0) * frame.params.x;
    let sample = csm_visibility_info(shadow_atlas, world, normal, jitter);
    // For ortho the half-height is constant; perspective grows with depth.
    let half_height = frame.fog.z * select(linear_depth(depth), 1.0, frame.gi_accum.w > 0.5);
    let radius_px = sample.penumbra * dims.y / max(2.0 * half_height, 1e-5);
    return ShadowMarchGuided(sample.visibility,
        vec2f(clamp(sample.blocker_gap, -1.0, 65504.0), clamp(radius_px, 0.0, 32.0)));
}
