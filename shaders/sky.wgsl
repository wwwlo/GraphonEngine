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
    let dir = normalize(far_point - frame.camera_pos.xyz);

    // HDRI-небо: equirect по направлению луча. u — азимут (шов повторно
    // замыкается fract'ом), v — полярный угол (v=0 — верх карты = зенит).
    if (frame.sky.x > 0.0) {
        let az = atan2(dir.z, dir.x) / 6.28318530718 + 0.5;
        let polar = acos(clamp(dir.y, -1.0, 1.0)) / 3.14159265359;
        let env = textureSampleLevel(env_tex, env_sampler, vec2f(az, polar), 0.0);
        return vec4f(env.rgb * frame.sky.y, 1.0);
    }

    // Диск и гало солнца без ослабления интенсивностью (исторически так).
    let color = sky_radiance(dir, 1.0);
    return vec4f(color, 1.0);
}
