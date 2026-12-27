// Небо: пишется поверх LightBuffer там, где глубина == far (ручная проверка
// вместо depth-attachment — проще и без конфликтов биндингов).
// Фаза 1: процедурный градиент + солнечный диск. HDRI (equirect .exr):
// frame.sky.x > 0 — сэмпл env-текстуры вместо градиента (солнце и гало
// уже в самой карте).

#import "common.wgsl"

@group(1) @binding(0) var g_depth: texture_depth_2d;
@group(1) @binding(1) var env_tex: texture_2d<f32>;
@group(1) @binding(2) var env_sampler: sampler;

@fragment
fn fs_sky(in: VsOut) -> @location(0) vec4f {
    let dims = textureDimensions(g_depth);
    let pix = vec2i(in.uv * vec2f(dims));
    let depth = textureLoad(g_depth, pix, 0);
    if (depth < 1.0) {
        discard;
    }

    // Направление луча через дальнюю плоскость.
    let far_point = world_pos(in.uv, 1.0);
    var dir = normalize(far_point - frame.camera_pos.xyz);
    if frame.sky.x > 1.5 && frame.gi_accum.w > 0.5 {
        dir = normalize(-frame.inv_view[2].xyz);
    }

    return vec4f(resolved_sky(env_tex, env_sampler, dir, 1.0), 1.0);
}

// Probe frame uniform contains the individual cube-face inverse projection.
@fragment
fn fs_probe_sky(in: VsOut) -> @location(0) vec4f {
    let dir = normalize(world_pos(in.uv, 1.0) - frame.camera_pos.xyz);
    return vec4f(resolved_sky(env_tex, env_sampler, dir, 1.0), 1.0);
}
