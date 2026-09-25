// GPU-driven куллинг (фаза 5): фрустум-отсечение инстансов по сферам границ
// и компакция видимых в per-mesh списки; instanceCount indirect-аргументов
// пишется атомарно. Диспетчи: cs_zero (1 workgroup) обнуляет счётчики,
// cs_cull (ceil(N/64)) работает по инстансу.
//
// Прозрачные (стекло, objects.info.z = transmission-флаг) уходят в ОТДЕЛЬНЫЕ
// per-mesh списки и аргументы forward-пасса — GBuffer их не рисует.
//
// Раскладка cull-буфера (в словах u32; зеркалится в resources.rs,
// MAX_MESHES = 8 — этап 7, библиотека мешей):
//   [0..4]   заголовок (паддинг; счётчик компакции живёт в instanceCount
//            аргументов)
//   [4..68]  indirect-аргументы, по 8 слов на меш: {indexCount, instanceCount,
//            firstIndex, baseVertex, firstInstance, паддинг×3}
//   [68..132] indirect-аргументы прозрачных (те же 8 слов × MAX_MESHES)
//   [192..192+8*MAX]   скомпакченные списки, меш m с базы 192 + m*MAX
//            (база выровнена на 256 Б — динамические offset'ы)
//   [192+8*MAX ..]  списки прозрачных, база TRANS_LIST_BASE

#import "common.wgsl"
#import "objects.wgsl"

@group(1) @binding(0) var<storage, read> instances: array<Object>;
@group(1) @binding(1) var<storage, read_write> cull: array<atomic<u32>>;

const MAX_INSTANCES: u32 = 4096u;
const MAX_MESHES: u32 = 8u;
const LIST_BASE: u32 = 192u;
const ARGS_BASE: u32 = 4u;
const ARGS_STRIDE: u32 = 8u;
const TRANS_ARGS_BASE: u32 = ARGS_BASE + MAX_MESHES * ARGS_STRIDE; // 68
const TRANS_LIST_BASE: u32 = LIST_BASE + MAX_MESHES * MAX_INSTANCES;

// Строки матрицы (WGSL-матрицы колоночно-мажорные) для Gribb-Hartmann.
fn row(m: mat4x4f, r: i32) -> vec4f {
    return vec4f(m[0][r], m[1][r], m[2][r], m[3][r]);
}

@compute @workgroup_size(64)
fn cs_zero(@builtin(global_invocation_id) gid: vec3u) {
    // instanceCount всех 2*MAX_MESHES аргументов (opaque + transparent) —
    // это и есть счётчики компакции.
    if (gid.x < 2u * MAX_MESHES) {
        let base = select(ARGS_BASE, TRANS_ARGS_BASE, gid.x >= MAX_MESHES);
        let m = gid.x % MAX_MESHES;
        atomicStore(&cull[base + m * ARGS_STRIDE + 1u], 0u);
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
