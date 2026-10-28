// Шаблон пост-графа (этап SG4): fullscreen-пасс над готовым HDR-цветом.
// Кодогенератор shader_graph.rs заменяет блок между %SG_BEGIN%/%SG_END% —
// итог обязан определить sg_color (дефолт — identity-копия входа).
// Входы group(1): цвет кадра, глубина, сэмплер, альбедо-массив материалов.
// Цепочка графов идёт ping-pong (post_a/post_b); последний пишет light_buffer
// — composite ниже по конвейеру не меняется.

#import "common.wgsl"

@group(1) @binding(0) var scene_color: texture_2d<f32>;
@group(1) @binding(1) var g_depth: texture_depth_2d;
@group(1) @binding(2) var linear_sampler: sampler;
@group(1) @binding(3) var material_tex: texture_2d_array<f32>;
// Линейный data-массив (44b): ParamTexture выбирает массив по знаку слоя
// страницы параметров — биндинг b5 bgl_sg_post.
@group(1) @binding(5) var material_data_tex: texture_2d_array<f32>;

@fragment
fn fs_post(in: VsOut) -> @location(0) vec4f {
    //%SG_BEGIN%
    let sg_color = textureSampleLevel(scene_color, linear_sampler, in.uv, 0.0).rgb;
    //%SG_END%
    return vec4f(sg_color, 1.0);
}
