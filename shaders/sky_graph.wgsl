// Шаблон sky-графа: fullscreen-оценка неба в equirect-бейк. Кодогенератор
// shader_graph.rs заменяет блок между %SG_BEGIN%/%SG_END% — итог обязан
// определить sg_color (радианс по направлению). Прелюд разворачивает uv
// текселя в направление ОБРАТНО к сэмплингу sky.wgsl (az = atan2(z,x)/2π+0.5,
// polar = acos(y)/π), так что бейк бит-в-бит ложится в env-сэмпл.
// Интенсивность (frame.sky.y) НЕ применяется здесь — её умножает sky.wgsl,
// как и для HDRI.
// Биндинги group(1) — те же, что у пост-графа (bgl_sg_post): SceneColor/
// SceneDepth-ноды легальны, но читают кадр — бейк идёт до sky-пасса.

#import "common.wgsl"

@group(1) @binding(0) var scene_color: texture_2d<f32>;
@group(1) @binding(1) var g_depth: texture_depth_2d;
@group(1) @binding(2) var linear_sampler: sampler;
@group(1) @binding(3) var material_tex: texture_2d_array<f32>;
@group(1) @binding(5) var material_data_tex: texture_2d_array<f32>;

@fragment
fn fs_sky_graph(in: VsOut) -> @location(0) vec4f {
    let sg_polar = in.uv.y * 3.14159265359;
    let sg_az = (in.uv.x - 0.5) * 6.28318530718;
    let sg_sp = sin(sg_polar);
    let sg_sky_dir = vec3f(sg_sp * cos(sg_az), cos(sg_polar), sg_sp * sin(sg_az));
    //%SG_BEGIN%
    let sg_color = sky_radiance(sg_sky_dir, 1.0);
    //%SG_END%
    return vec4f(sg_color, 1.0);
}
