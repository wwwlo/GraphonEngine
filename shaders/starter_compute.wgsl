// Стартер рукописного compute-шейдера (SG16): пасс полного экрана в стеке
// сцены (настройки сцены → «Compute-графы», заменяет built-in GTAO).
// Класс — entry cs_main с @workgroup_size(8, 8, 1): размер воркгруппы
// зафиксирован диспетчем, менять нельзя. group(0) = bgl_frame_compute
// (frame g0b0, point_lights g1, post b5); group(1) = bgl_sg_compute:
// g_depth g1b0, g_normal_rough g1b1, g_depth_pyramid g1b2, chain_in g1b3,
// chain_out g1b4 (rgba8unorm, write), sg_params g1b5.
// Сэмплеров нет: textureSample в compute запрещён спекой — только textureLoad.
// chain_in/chain_out — пинг-понг стека; результат последнего графа уезжает
// в rt.ssao (значение = окклюзия, 1 = чисто).

#import "common.wgsl"

@group(1) @binding(0) var g_depth: texture_depth_2d;
@group(1) @binding(1) var g_normal_rough: texture_2d<f32>;
@group(1) @binding(2) var g_depth_pyramid: texture_2d<f32>;
@group(1) @binding(3) var chain_in: texture_2d<f32>;
@group(1) @binding(4) var chain_out: texture_storage_2d<rgba8unorm, write>;

@compute @workgroup_size(8, 8, 1)
fn cs_main(@builtin(global_invocation_id) gid: vec3<u32>) {
    let dims = textureDimensions(g_depth);
    if (gid.x >= dims.x || gid.y >= dims.y) {
        return;
    }
    // ← Здесь свой код. Пример: нейтральный «AO» без окклюзии.
    textureStore(chain_out, vec2i(gid.xy), vec4f(1.0));
}
