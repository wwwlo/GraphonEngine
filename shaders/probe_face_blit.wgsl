// Flip-блит грани reflection-пробы (Этап 4 плана «аналог HDRP»): временный
// таргет куб-камеры → грань cube-array с горизонтальным зеркалом. Рамка
// грани WebGPU (таблица cube_dir в probe_prefilter.wgsl) левосторонняя
// относительно жёсткой правой камеры захвата — проекцию с зеркалом
// использовать нельзя (флипает направление треугольников и ломает cull
// переиспользуемых пайплайнов), поэтому зеркало накладывает этот блит.
// Инвариант (тест probe_face_camera_matches_cube_dir): flip∘proj грани
// отображает направление cube_dir(face, uv) ровно в uv — сэмпл gi_apply
// попадает в захваченную геометрию.

#import "common.wgsl"

@group(1) @binding(0) var src_tex: texture_2d<f32>;
@group(1) @binding(1) var src_sampler: sampler;

@fragment
fn fs_probe_face_blit(in: VsOut) -> @location(0) vec4f {
    let uv = vec2f(1.0 - in.uv.x, in.uv.y);
    return vec4f(textureSampleLevel(src_tex, src_sampler, uv, 0.0).rgb, 1.0);
}
