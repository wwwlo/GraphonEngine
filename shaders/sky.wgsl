// Небо: пишется поверх LightBuffer там, где глубина == far (ручная проверка
// вместо depth-attachment — проще и без конфликтов биндингов).
// Фаза 1: процедурный градиент + солнечный диск; кубмапа/LUT — фаза 2.

#import "common.wgsl"

@group(1) @binding(0) var g_depth: texture_depth_2d;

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
    let dir = normalize(far_point - frame.camera_pos.xyz);

    // Диск и гало солнца без ослабления интенсивностью (исторически так).
    let color = sky_radiance(dir, 1.0);
    return vec4f(color, 1.0);
}
