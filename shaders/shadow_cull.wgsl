// GPU-driven отсев кастеров теней (38c): индексированные списки по ОБЪЁМАМ
// теней — каскады CSM сейчас, с 38d ещё грани точечных источников. Один
// диспетч по инстансу: инстанс с cast_shadows (params2.w, этап 38a)
// тестируется сферой границ против 6 плоскостей (Gribb-Hartmann) VP каждого
// активного объёма; прошедшие атомарно компактируются в per-(объём, меш)
// списки + instanceCount indirect-аргументов. Уходит N-кратный овердрев
// прежнего «все инстансы на каждый меш» и куллинг-пустота за фрустумом
// объёма; vs_shadow берёт инстанс из списка косвенно.
//
// SG-инстансы (params2.z) и прозрачные КАСТУЮТ — теневой пасс и раньше
// рисовал их без фильтра (исключение из cs_cull касалось только gbuffer).
//
// Раскладка shadow_cull-буфера (слова u32; зеркалит resources.rs):
//   [0] volume_count, [1] живое число инстансов, [2] mesh_count, [3] паддинг
//   [4 ..)           indirect-аргументы (объём v, меш m, секция s): {indexCount,
//                    instanceCount, firstIndex, baseVertex, firstInstance, паддинг×3}
//   [list_base ..)   списки по 256 слов на (объём, меш, секция), 256 Б-выравнивание
// Секции (пер-section тени листвы): секция берётся из params4.x инстанса;
// каждая секция рисует свой диапазон индексов со своими материалами.

#import "objects.wgsl"

@group(0) @binding(0) var<storage, read> instances: array<Object>;
@group(0) @binding(1) var<storage, read_write> shadow_cull: array<atomic<u32>>;
@group(0) @binding(2) var<uniform> volume_vps: array<mat4x4f, 40u>;

const MAX_VOLUMES: u32 = 40u;
const ARGS_BASE: u32 = 4u;
const ARGS_STRIDE: u32 = 8u;
const SECTIONS: u32 = 4u; // resources::SHADOW_SECTIONS
const LIST_CAP: u32 = 256u; // resources::SHADOW_LIST_CAP (слоты ×4, память та же)
const LIST_ALIGN: u32 = 64u; // 256 Б — шаг динамических offset'ов

// Строки матрицы (WGSL-матрицы колоночно-мажорные) для Gribb-Hartmann.
fn row(m: mat4x4f, r: i32) -> vec4f {
    return vec4f(m[0][r], m[1][r], m[2][r], m[3][r]);
}

@compute @workgroup_size(64)
fn cs_shadow_cull(@builtin(global_invocation_id) gid: vec3u) {
    let i = gid.x;
    // Живое число инстансов из заголовка: записи сверх счётчика — мусор
    // прошлого кадра (буфер всегда на полный пул).
    if (i >= atomicLoad(&shadow_cull[1])) {
        return;
    }
    let inst = instances[i];
    // cast_shadows (38a): флаг в params2.w; 0 — объект исключён из теней.
    if (inst.params2.w < 0.5) {
        return;
    }
    let mesh_count = atomicLoad(&shadow_cull[2]);
    let mesh = u32(inst.info.x);
    if (mesh >= mesh_count) {
        return; // инстанс ссылается на меш вне библиотеки кадра
    }
    // Секция меша (params4.x): слотинг per (объём, меш, секция) — каждая
    // секция рисует свой диапазон индексов со своими материалами. Секции
    // сверх капа не кастуют.
    let section = u32(inst.params4.x + 0.5);
    if (section >= SECTIONS) {
        return;
    }
    let center = inst.bounds.xyz;
    let radius = inst.bounds.w;
    let volumes = atomicLoad(&shadow_cull[0]);
    let list_base = (ARGS_BASE + MAX_VOLUMES * mesh_count * SECTIONS * ARGS_STRIDE
        + LIST_ALIGN - 1u) & ~(LIST_ALIGN - 1u);
    for (var v = 0u; v < volumes; v++) {
        let m = volume_vps[v];
        // 6 плоскостей фрустума объёма (Gribb-Hartmann), порядок: L R B T N F.
        var planes: array<vec4f, 6>;
        planes[0] = row(m, 3) + row(m, 0);
        planes[1] = row(m, 3) - row(m, 0);
        planes[2] = row(m, 3) + row(m, 1);
        planes[3] = row(m, 3) - row(m, 1);
        planes[4] = row(m, 3) + row(m, 2);
        planes[5] = row(m, 3) - row(m, 2);
        var outside = false;
        for (var p = 0; p < 6; p++) {
            if (dot(planes[p].xyz, center) + planes[p].w < -radius) {
                outside = true;
            }
        }
        if (outside) {
            continue; // сфера целиком вне одной из плоскостей
        }
        // У каскадов Z-пэд (csm.rs) уже покрывает кастеров над/за сценой;
        // для 90°-граней точечных пирамида near..radius — та же математика.
        let slot = (v * mesh_count + mesh) * SECTIONS + section;
        let args = ARGS_BASE + slot * ARGS_STRIDE;
        let list = list_base + slot * LIST_CAP;
        // instanceCount аргумента — счётчик компакции: атомарное добавление
        // даёт и слот в списке, и финальное число инстансов. Страховка от
        // переполнения капа списка (256 кастеров одного меша-секции в
        // одном объёме) — лишние отбрасываются, не портя соседний слот.
        let s = atomicAdd(&shadow_cull[args + 1u], 1u);
        if (s < LIST_CAP) {
            atomicStore(&shadow_cull[list + s], i);
        }
    }
}
