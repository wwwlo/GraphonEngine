// Аддитивное применение накопленного непрямого освещения (pathtrace.wgsl,
// ветка mode ≠ PathTrace) к LightBuffer — тот же приём, что deferred_light
// (аддитивный блендинг поверх уже накопленного света, приём Flax).
// Sky-пиксели не трогает (небо рисует стадия sky). Тонмаппинг общий —
// композит; интенсивность физическая (1.0). Включение/выключение —
// snapshot.indirect_enabled (KeyG в приложении, GRAPHON_INDIRECT в screenshot);
// при активном indirect SSRTGI (gi_trace/gi_apply) пропускается.

#import "common.wgsl"

@group(1) @binding(0) var indirect_tex: texture_2d<f32>;
@group(1) @binding(1) var g_depth: texture_depth_2d;
@group(1) @binding(2) var linear_sampler: sampler;
// Пост-полированный накопитель (фаза 5h B): frame.shadows.w > 0.5 → pol.
@group(1) @binding(3) var indirect_pol_tex: texture_2d<f32>;

@fragment
fn fs_indirect_apply(in: VsOut) -> @location(0) vec4f {
    let dims = textureDimensions(g_depth);
    let depth = textureLoad(g_depth, vec2i(in.uv * vec2f(dims)), 0);
    if (depth >= 1.0) {
        return vec4f(0.0);
    }
    let raw = textureSampleLevel(indirect_tex, linear_sampler, in.uv, 0.0).rgb;
    let pol = textureSampleLevel(indirect_pol_tex, linear_sampler, in.uv, 0.0).rgb;
    return vec4f(select(raw, pol, frame.shadows.w > 0.5), 0.0);
}
