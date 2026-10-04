// Шаблон compute-графа (этап SG15): полный экран одним вычислительным
// пассом. Кодогенератор shader_graph.rs заменяет блок между
// %SG_BEGIN%/%SG_END% — итог обязан определить sg_color (vec4).
// Входы group(1): глубина, GBuffer1 (нормаль/шероховатость), пирамида
// глубин и вход цепочки стека (пинг-понг sg_chain_a/b); выход — chain_out,
// последний граф стека пишет сразу в rt.ssao (потребители не меняются).
// Группа(0) — bgl_frame_compute (frame uniform). Сэмплеров нет:
// textureSample в compute запрещён WGSL-спекой — только textureLoad.

#import "common.wgsl"

@group(1) @binding(0) var g_depth: texture_depth_2d;
@group(1) @binding(1) var g_normal_rough: texture_2d<f32>;
@group(1) @binding(2) var g_depth_pyramid: texture_2d<f32>;
@group(1) @binding(3) var chain_in: texture_2d<f32>;
@group(1) @binding(4) var chain_out: texture_storage_2d<rgba8unorm, write>;

@compute @workgroup_size(8, 8, 1)
fn cs_main(@builtin(global_invocation_id) gid: vec3<u32>) {
    let sg_dims = textureDimensions(g_depth);
    if (gid.x >= sg_dims.x || gid.y >= sg_dims.y) {
        return;
    }
        // Шейдер-граф «golden-compute»: 1 нод, 0 связей (сгенерировано, не правится руками).
    let sg_color = vec4f(1.0);

    textureStore(chain_out, vec2i(gid.xy), sg_color);
}
