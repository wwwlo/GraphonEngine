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

@group(1) @binding(6) var dither_coverage_tex: texture_2d<f32>;

// These samples exist only after the camera resolve. A zero sample count
// denotes an unavailable guide, including ordinary opaque pixels.
// Only authored Before TAA pipelines specialize this constant. Current-frame
// reconstructed coverage does not exist until temporal reconstruction finishes.
override sg_pre_taa: bool = false;
fn sg_dither_coverage(uv: vec2f) -> vec4f {
    if sg_pre_taa || frame.dither.w < 1.5 { return vec4f(1.0,1.0,0.0,0.0); }
    let dims = vec2i(textureDimensions(dither_coverage_tex));
    let p = clamp(vec2i(uv*vec2f(dims)),vec2i(0),dims-1);
    let s = textureLoad(dither_coverage_tex,p,0);
    return select(vec4f(1.0,1.0,0.0,0.0),s,s.w>0.0);
}
// Post graphs run after reconstruction, so noise here must not alternate.
fn sg_post_blue_noise_screen(uv: vec2f, channel: f32) -> f32 {
    let t=sg_blue_noise_screen(uv,channel);
    return select(t,1.0-t,!sg_pre_taa && frame.dither.y>0.5 && frame.dither.x>0.5);
}
fn sg_post_blue_noise_position(position: vec3f, scale: f32, channel: f32) -> f32 {
    let t=sg_blue_noise_position(position,scale,channel);
    return select(t,1.0-t,!sg_pre_taa && frame.dither.y>0.5 && frame.dither.x>0.5);
}

@fragment
fn fs_post(in: VsOut) -> @location(0) vec4f {
    //%SG_BEGIN%
    let sg_color = textureSampleLevel(scene_color, linear_sampler, in.uv, 0.0).rgb;
    //%SG_END%
    return vec4f(sg_color, 1.0);
}
