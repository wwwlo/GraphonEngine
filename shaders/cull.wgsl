// GPU-driven куллинг (фаза 5): фрустум-отсечение инстансов по сферам границ
// и компакция видимых в per-mesh списки; instanceCount indirect-аргументов
// пишется атомарно. Один диспетч: cs_cull (ceil(N/64)) работает по инстансу;
// счётчики обнуляет CPU перезаписью заголовка и аргументов каждый кадр.
//
// Прозрачные (стекло, objects.info.z = transmission-флаг) уходят в ОТДЕЛЬНЫЕ
// per-mesh списки и аргументы forward-пасса — GBuffer их не рисует.
//
// Раскладка cull-буфера в словах u32 — ДИНАМИЧЕСКАЯ, от числа мешей
// (зеркалит resources.rs; кап снят, слово 0 — заголовок с mesh_count):
//   [0..2]   заголовок: [0] mesh_count, [1] живое число инстансов кадра
//            (шейдер считает базы отсюда; инстансы сверх счётчика — протухшие
//            записи прошлого кадра, их пропускать)
//   [4..4+2*n*LOD_MAX*8]  indirect-аргументы: opaque, затем прозрачные,
//            по 8 слов на слот (меш, уровень): {indexCount, instanceCount,
//            firstIndex, baseVertex, firstInstance, паддинг×3}
//   [далее]  списки видимых с базы list_base (конец аргументов, поднят до
//            кратного 64 слов — 256 Б, динамические offset'ы), слот (меш m,
//            уровень l) с базы list_base + (m*LOD_MAX+l)*MAX_INSTANCES
//   [trans_list_base]  списки прозрачных — те же формулы от тех же n

#import "common.wgsl"
#import "objects.wgsl"

@group(1) @binding(0) var<storage, read> instances: array<Object>;
@group(1) @binding(1) var<storage, read_write> cull: array<atomic<u32>>;

const MAX_INSTANCES: u32 = 4096u;
const ARGS_BASE: u32 = 4u;
const ARGS_STRIDE: u32 = 8u;
const LIST_ALIGN: u32 = 64u; // 256 Б — шаг динамических offset'ов
// Слотов LOD-уровней на меш (49d) — зеркалит CULL_LOD_MAX в resources.rs.
const LOD_MAX: u32 = 4u;

// Строки матрицы (WGSL-матрицы колоночно-мажорные) для Gribb-Hartmann.
fn row(m: mat4x4f, r: i32) -> vec4f {
    return vec4f(m[0][r], m[1][r], m[2][r], m[3][r]);
}

@compute @workgroup_size(64)
fn cs_cull(@builtin(global_invocation_id) gid: vec3u) {
    let i = gid.x;
    // Живое число инстансов из заголовка: буфер всегда на полный пул
    // (arrayLength = 4096), записи сверх счётчика — мусор прошлых кадров.
    if (i >= atomicLoad(&cull[1])) {
        return;
    }
    let bounds = instances[i].bounds;
    let center = bounds.xyz;
    let radius = bounds.w;

    // 6 плоскостей фрустума (Gribb-Hartmann), порядок: L R B T N F.
    let m = frame.view_proj;
    var planes: array<vec4f, 6>;
    planes[0] = row(m, 3) + row(m, 0);
    planes[1] = row(m, 3) - row(m, 0);
    planes[2] = row(m, 3) + row(m, 1);
    planes[3] = row(m, 3) - row(m, 1);
    planes[4] = row(m, 3) + row(m, 2);
    planes[5] = row(m, 3) - row(m, 2);
    for (var p = 0; p < 6; p++) {
        if (dot(planes[p].xyz, center) + planes[p].w < -radius) {
            return; // сфера целиком вне плоскости
        }
    }

    // Базы раскладки — из заголовка буфера (CPU пишет перед диспетчем),
    // формулы зеркалят cull_trans_args_base / cull_list_base /
    // cull_trans_list_base в resources.rs.
    let mesh_count = atomicLoad(&cull[0]);
    let mesh = u32(instances[i].info.x);
    if (mesh >= mesh_count) {
        return; // инстанс ссылается на меш вне библиотеки кадра
    }
    let transparent = instances[i].info.z > 0.5;
    // Шейдер-граф (SG2/SG3): инстансы с кастомной поверхностью рисуют
    // gbuffer/forward-пассы по CPU-спискам в хвосте буфера — из стандартных
    // списков исключаются целиком. Тени не страдают: shadow-пасс рисует все
    // инстансы прямым дро, минуя списки.
    if (instances[i].params2.z > 0.5) {
        return;
    }
    let trans_args = ARGS_BASE + mesh_count * LOD_MAX * ARGS_STRIDE;
    let list_base = (trans_args + mesh_count * LOD_MAX * ARGS_STRIDE + LIST_ALIGN - 1u)
        & ~(LIST_ALIGN - 1u);
    let trans_list = list_base + mesh_count * LOD_MAX * MAX_INSTANCES;
    // Уровень детализации инстанса (49d): CPU посчитал по экранному размеру
    // и положил в params4.y; кламп к капу — защита от мусора записи.
    let lod = min(u32(instances[i].params4.y + 0.5), LOD_MAX - 1u);
    let slot_idx = mesh * LOD_MAX + lod;
    // Сам instanceCount indirect-аргумента — счётчик компакции: атомарное
    // добавление даёт и слот в списке, и финальное число инстансов.
    let args_base = select(ARGS_BASE, trans_args, transparent);
    let list = select(list_base, trans_list, transparent);
    let slot = atomicAdd(&cull[args_base + slot_idx * ARGS_STRIDE + 1u], 1u);
    atomicStore(&cull[list + slot_idx * MAX_INSTANCES + slot], i);
}
