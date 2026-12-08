// GPU-driven отсев кастеров теней (38c): индексированные списки по ОБЪЁМАМ
// теней — каскады CSM сейчас, с 38d ещё грани точечных источников. Один
// диспетч по инстансу: инстанс с cast_shadows (params2.w, этап 38a)
// тестируется сферой границ против 6 плоскостей (Gribb-Hartmann) VP каждого
// активного объёма; прошедшие атомарно компактируются в per-(объём, меш)
// списки + instanceCount indirect-аргументов. Уходит N-кратный овердрев
// прежнего «все инстансы на каждый меш» и куллинг-пустота за фрустумом
// объёма; vs_shadow берёт инстанс из списка косвенно.
//
// SG-инстансы (params5.w) теневой траверс НЕ включает (см. cs_shadow_cull:
// они рисуются CPU-бакетами shadow_graph_draws per-графными пайплайнами);
// прозрачные и СЕКЦИОНИРОВАННЫЕ НЕ-SG (params2.z) кастуют этими списками,
// как и раньше — params2.z их не отсекает (флаг шире: SG + секции 41c).
//
// Раскладка shadow_cull-буфера (слова u32; зеркалит resources.rs):
//   [0] volume_count, [1] живое число инстансов, [2] mesh_count, [3] total_slots
//   [4 .. 4+mesh_count+1)  section_base — префикс теневых слотов по мешам
//   [args_base ..)    indirect-аргументы (объём v, слот s): {indexCount,
//                     instanceCount, firstIndex, baseVertex, firstInstance, паддинг×3}
//   [5+mesh_count ..) префиксы списков по слотам, включая финальный stride
//   [list_base ..)    плотно упакованные списки по реальным кастерам
// Слоты меша — реальные секции (кап 128) + последний whole-слот (весь
// уровень): whole-mesh кастеры (SG, сэнтинел u32::MAX в params4.x) и секции
// сверх капа попадают в него, секции 0..n-1 — в свои.

#import "objects.wgsl"

@group(0) @binding(0) var<storage, read> instances: array<Object>;
@group(0) @binding(1) var<storage, read_write> shadow_cull: array<atomic<u32>>;
@group(0) @binding(2) var<uniform> volume_vps: array<mat4x4f, 40u>;

const MAX_VOLUMES: u32 = 40u;
const ARGS_STRIDE: u32 = 8u;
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
    // SG-инстансы (params5.w — материал-граф) траверс НЕ включает: они
    // рисуются теневыми SG-пайплайнами по CPU-бакетам (shadow_graph_draws)
    // с per-графным срезом альфы — двойное дро из списков дало бы полный
    // силуэт поверх вырезанного. Секционированные НЕ-SG (params2.z без
    // params5.w) кастуют этим списком, как и до введения бакетов: уход
    // по params2.z лишал бы их теней (бакеты их не собирают — не SG).
    if (inst.params5.w > 0.5) {
        return;
    }
    let mesh_count = atomicLoad(&shadow_cull[2]);
    let mesh = u32(inst.info.x);
    if (mesh >= mesh_count) {
        return; // инстанс ссылается на меш вне библиотеки кадра
    }
    // Теневые слоты меша (41c + whole-слот): префикс section_base из
    // заголовка; секция инстанса (params4.x) маппится как на CPU —
    // реальная секция в свой слот, whole-mesh сэнтинел и секции сверх
    // капа — в последний слот меша (весь уровень).
    let total = atomicLoad(&shadow_cull[3]);
    let base = atomicLoad(&shadow_cull[4u + mesh]);
    let sections = atomicLoad(&shadow_cull[5u + mesh]) - base;
    let raw = u32(inst.params4.x + 0.5);
    var section = raw;
    if (raw >= sections - 1u) {
        section = sections - 1u;
    }
    let slot = base + section;
    let center = inst.bounds.xyz;
    let radius = inst.bounds.w;
    let volumes = atomicLoad(&shadow_cull[0]);
    // Runtime prefix table reserves exactly the number of eligible casters
    // per mesh/section slot. The last prefix is the aligned volume stride.
    let prefix_base = 5u + mesh_count;
    let list_start = atomicLoad(&shadow_cull[prefix_base + slot]);
    let list_end = atomicLoad(&shadow_cull[prefix_base + slot + 1u]);
    let volume_stride = atomicLoad(&shadow_cull[prefix_base + total]);
    let args_base = (6u + mesh_count + total + LIST_ALIGN - 1u) & ~(LIST_ALIGN - 1u);
    let list_base = (args_base + MAX_VOLUMES * total * ARGS_STRIDE + LIST_ALIGN - 1u)
        & ~(LIST_ALIGN - 1u);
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
            // Orthographic cascade matrices do not have unit-length rows.
            // Account for their scale, as in the main-camera GPU culler.
            if (dot(planes[p].xyz, center) + planes[p].w < -radius * length(planes[p].xyz)) {
                outside = true;
                break;
            }
        }
        if (outside) {
            continue; // сфера целиком вне одной из плоскостей
        }
        // У каскадов Z-пэд (csm.rs) уже покрывает кастеров над/за сценой;
        // для 90°-граней точечных пирамида near..radius — та же математика.
        let args = args_base + (v * total + slot) * ARGS_STRIDE;
        let list = list_base + v * volume_stride + list_start;
        // Prefix counts were computed conservatively for all non-SG shadow
        // casters. Volume rejection can only reduce the final count.
        let s = atomicAdd(&shadow_cull[args + 1u], 1u);
        if (s < list_end - list_start) {
            atomicStore(&shadow_cull[list + s], i);
        } else {
            // Defensive clamp: an unexpected CPU/GPU eligibility mismatch
            // must not produce an indirect draw reading past the list.
            atomicMin(&shadow_cull[args + 1u], list_end - list_start);
        }
    }
}
