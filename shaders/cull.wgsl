// GPU-driven куллинг (фаза 5): фрустум-отсечение инстансов по сферам границ
// и компакция видимых в per-mesh списки; instanceCount indirect-аргументов
// пишется атомарно. Диспетчи: cs_zero (1 workgroup) обнуляет счётчики,
// cs_cull (ceil(N/64)) работает по инстансу.
//
// Прозрачные (стекло, objects.info.z = transmission-флаг) уходят в ОТДЕЛЬНЫЕ
// per-mesh списки и аргументы forward-пасса — GBuffer их не рисует.
//
// Раскладка cull-буфера (в словах u32; зеркалится в resources.rs):
//   [0..3]   счётчики mesh 0..2 (атомарные)
//   [3]      паддинг
//   [4..28]  indirect-аргументы, по 8 слов на меш: {indexCount, instanceCount,
//            firstIndex, baseVertex, firstInstance, паддинг×3}
//   [28..52] indirect-аргументы прозрачных (те же 8 слов × 3 меша)
//   [64..64+3*MAX]   скомпакченные списки, меш m с базы 64 + m*MAX
//   [64+3*MAX .. 64+6*MAX]  списки прозрачных, база TRANS_LIST_BASE

#import "common.wgsl"
#import "objects.wgsl"

@group(1) @binding(0) var<storage, read> instances: array<Object>;
@group(1) @binding(1) var<storage, read_write> cull: array<atomic<u32>>;

const MAX_INSTANCES: u32 = 4096u;
const LIST_BASE: u32 = 64u;
const ARGS_BASE: u32 = 4u;
const ARGS_STRIDE: u32 = 8u;
const TRANS_ARGS_BASE: u32 = 28u;   // 4 + 3*8 — аргументы forward-пасса
const TRANS_LIST_BASE: u32 = 64u + 3u * MAX_INSTANCES;

// Строки матрицы (WGSL-матрицы колоночно-мажорные) для Gribb-Hartmann.
fn row(m: mat4x4f, r: i32) -> vec4f {
    return vec4f(m[0][r], m[1][r], m[2][r], m[3][r]);
}

@compute @workgroup_size(64)
fn cs_zero(@builtin(global_invocation_id) gid: vec3u) {
    // Счётчики мешей и instanceCount всех шести аргументов (3 opaque + 3 trans).
    var words = array<u32, 10>(0u, 1u, 2u,
                              ARGS_BASE + 1u, ARGS_BASE + ARGS_STRIDE + 1u, ARGS_BASE + 2u * ARGS_STRIDE + 1u,
                              TRANS_ARGS_BASE + 1u, TRANS_ARGS_BASE + ARGS_STRIDE + 1u, TRANS_ARGS_BASE + 2u * ARGS_STRIDE + 1u,
                              3u);
    if (gid.x < 10u) {
        atomicStore(&cull[words[gid.x]], 0u);
    }
}

@compute @workgroup_size(64)
fn cs_cull(@builtin(global_invocation_id) gid: vec3u) {
    let i = gid.x;
    if (i >= arrayLength(&instances)) {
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

    let mesh = u32(instances[i].info.x);
    let transparent = instances[i].info.z > 0.5;
    // Само instanceCount indirect-аргумента — счётчик компакции: атомарное
    // добавление даёт и слот в списке, и финальное число инстансов.
    let args_base = select(ARGS_BASE, TRANS_ARGS_BASE, transparent);
    let list_base = select(LIST_BASE, TRANS_LIST_BASE, transparent);
    let slot = atomicAdd(&cull[args_base + mesh * ARGS_STRIDE + 1u], 1u);
    atomicStore(&cull[list_base + mesh * MAX_INSTANCES + slot], i);
}
