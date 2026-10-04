// Стартер рукописного post-шейдера (SG16): fullscreen-пасс цепочки
// пост-стека (настройки сцены → «Пост-графы»). Класс — entry fs_post;
// вершинный vs_fullscreen приходит из common.wgsl, свой не нужен.
// group(1) = bgl_sg_post: scene_color g1b0, g_depth g1b1,
// linear_sampler g1b2, material_tex g1b3, sg_params g1b4.
// Выход — RGBA16F; последний граф цепочки пишет light_buffer.

#import "common.wgsl"

@group(1) @binding(0) var scene_color: texture_2d<f32>;
@group(1) @binding(1) var g_depth: texture_depth_2d;
@group(1) @binding(2) var linear_sampler: sampler;

@fragment
fn fs_post(in: VsOut) -> @location(0) vec4f {
    // ← Здесь свой код. Пример: сепия поверх кадра.
    let c = textureSampleLevel(scene_color, linear_sampler, in.uv, 0.0).rgb;
    let luma = dot(c, vec3f(0.2126, 0.7152, 0.0722));
    return vec4f(vec3f(1.0, 0.85, 0.6) * luma, 1.0);
}
