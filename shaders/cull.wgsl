// GPU-driven куллинг (фаза 5): фрустум-отсечение инстансов по сферам границ
// и компакция видимых в per-mesh списки; instanceCount indirect-аргументов
// пишется атомарно. Один диспетч: cs_cull (ceil(N/64)) работает по инстансу;
// счётчики обнуляет CPU перезаписью заголовка и аргументов каждый кадр.
//
// Прозрачные (стекло, objects.info.z = transmission-флаг) уходят в ОТДЕЛЬНЫЕ
// per-mesh списки и аргументы forward-пасса — GBuffer их не рисует.
//
// Окклюзионный отсев (Hi-Z): после фрустума статика (флаг moved из записи —
// трекинг трансформов рендерера по object_id) тестирует сферу bounds против
// пирамиды глубины КАДРА N−1 — на момент gpu_cull в ней лежат глубины
// прошлого кадра, репроекция идёт через frame.prev_view_proj. Результат —
// не только выкидывание из cull-списков, но и ФЛАГ ВИДИМОСТИ по слоту
// инстанса (occl_flags): мировой контент рисуется CPU-бакетами (SG/sectioned
// возвращаются ниже, не компактируясь), поэтому реальный отсев делает
// extract на CPU по readback флагов. Тестируются ВСЕ инстансы (включая
// прозрачных и SG/sectioned). Гистерезис: N кадров подряд в окклюзии,
// счётчик с привязкой к id объекта (слот пула переиспользуется между
// объектами). Теневые кастеры отсевом не тронуты (окклюзированный в камере
// кастер всё ещё может бросать видимую тень).
//
// Раскладка cull-буфера в словах u32 — ДИНАМИЧЕСКАЯ, от числа мешей
// (зеркалит resources.rs; кап снят, слово 0 — заголовок с mesh_count):
//   [0..2]   заголовок: [0] mesh_count, [1] живое число инстансов кадра, [2] ёмкость списка
//            (шейдер считает базы отсюда; инстансы сверх счётчика — протухшие
//            записи прошлого кадра, их пропускать)
//   [4..4+3*n*LOD_MAX*8]  indirect-аргументы: opaque, затем прозрачные,
//            затем непрозрачный forward, по 8 слов на слот (меш, уровень):
//            {indexCount, instanceCount, firstIndex, baseVertex,
//            firstInstance, паддинг×3}
//   [далее]  списки видимых с базы list_base (конец аргументов, поднят до
//            кратного 64 слов — 256 Б, динамические offset'ы), слот (меш m,
//            уровень l) с базы list_base + (m*LOD_MAX+l)*MAX_INSTANCES
//   [trans_list_base]  списки прозрачных — те же формулы от тех же n
//   [fwd_list_base]  списки непрозрачного forward — за trans-списками

#import "common.wgsl"
#import "objects.wgsl"

@group(1) @binding(0) var<storage, read> instances: array<Object>;
@group(1) @binding(1) var<storage, read_write> cull: array<atomic<u32>>;
// Окклюзионный куллинг: settings = x вкл (0/1), y порог кадров в окклюзии,
// z глубинный запас (NDC z ∈ [0,1]), w сдвиг выбора mip (−2..2);
// prev_cam_pos — позиция камеры кадра N−1 (глубина передней точки сферы).
struct OcclParams {
    settings: vec4f,
    prev_cam_pos: vec4f,
}
@group(1) @binding(2) var<uniform> occl_params: OcclParams;
// Отдельная MAX-пирамида непрозрачной глубины кадра N−1.
@group(1) @binding(3) var hi_z: texture_2d<f32>;
// Гистерезис: 2 слова на инстанс — [id объекта, счётчик кадров в окклюзии].
@group(1) @binding(4) var<storage, read_write> occl_counters: array<atomic<u32>>;
// Статистика: [0] = число отсечённых окклюзией (readback; CPU обнуляет).
@group(1) @binding(5) var<storage, read_write> occl_stats: array<atomic<u32>>;
// Флаги видимости по слоту инстанса (0 = видим — буфер нулевой; 1 =
// окклюзирован). Readback → фильтр в extract (CPU-бакетный путь рисования).
@group(1) @binding(6) var<storage, read_write> occl_flags: array<atomic<u32>>;

const ARGS_BASE: u32 = 4u;
const ARGS_STRIDE: u32 = 8u;
const LIST_ALIGN: u32 = 64u; // 256 Б — шаг динамических offset'ов
// Слотов LOD-уровней на меш (49d) — зеркалит CULL_LOD_MAX в resources.rs.
const LOD_MAX: u32 = 4u;

// Строки матрицы (WGSL-матрицы колоночно-мажорные) для Gribb-Hartmann.
fn row(m: mat4x4f, r: i32) -> vec4f {
    return vec4f(m[0][r], m[1][r], m[2][r], m[3][r]);
}

// Проекция охватывающего сферу AABB: extrema дробно-линейной
// функции достигаются в вершинах, если все w > 0. Near-plane crossing
// и невалидные bounds оставляем видимыми.
struct OcclRect {
    valid: bool,
    min_uv: vec2f,
    max_uv: vec2f,
    z_front: f32,
}

fn occlusion_rect(center: vec3f, radius: f32, vp: mat4x4f) -> OcclRect {
    var r: OcclRect;
    r.valid = false;
    r.min_uv = vec2f(1e20);
    r.max_uv = vec2f(-1e20);
    r.z_front = 1.0;
    for (var i = 0u; i < 8u; i += 1u) {
        let sign = vec3f(
            select(-1.0, 1.0, (i & 1u) != 0u),
            select(-1.0, 1.0, (i & 2u) != 0u),
            select(-1.0, 1.0, (i & 4u) != 0u),
        );
        let c = vp * vec4f(center + sign * radius, 1.0);
        if (!(c.w > 1e-6 && c.z > 0.0 && c.z <= c.w)) {
            return r;
        }
        let ndc = c.xyz / c.w;
        let uv = vec2f(ndc.x * 0.5 + 0.5, 0.5 - ndc.y * 0.5);
        r.min_uv = min(r.min_uv, uv);
        r.max_uv = max(r.max_uv, uv);
        r.z_front = min(r.z_front, ndc.z);
    }
    r.valid = all(r.min_uv >= vec2f(0.0)) && all(r.max_uv <= vec2f(1.0));
    return r;
}

// MAX хранит самую дальнюю глубину каждого блока, включая небо (1).
// Проверяем ВСЕ перекрытые ячейки; выбор mip меняет стоимость, но не
// корректность. Нечётный хвост каждого уровня свёрнут в последний тексел.
fn occlusion_culled(center: vec3f, radius: f32) -> bool {
    let rect = occlusion_rect(center, radius, frame.prev_view_proj);
    if (!rect.valid) { return false; }
    let dims0 = textureDimensions(hi_z, 0);
    let extent = (rect.max_uv - rect.min_uv) * vec2f(dims0);
    let size_px = max(max(extent.x, extent.y), 1.0);
    let mip = u32(clamp(
        floor(log2(size_px)) + clamp(occl_params.settings.w, -2.0, 2.0),
        0.0, f32(textureNumLevels(hi_z) - 1u),
    ));
    // Expand by a pixel to cover rasterization/rounding at rectangle edges.
    let p0 = vec2u(max(floor(rect.min_uv * vec2f(dims0)) - vec2f(1.0), vec2f(0.0)));
    let p1 = vec2u(min(ceil(rect.max_uv * vec2f(dims0)) + vec2f(1.0), vec2f(dims0 - vec2u(1u))));
    let dims = textureDimensions(hi_z, mip);
    let t0 = min(p0 >> vec2u(mip), dims - vec2u(1u));
    let t1 = min(p1 >> vec2u(mip), dims - vec2u(1u));
    let zt = rect.z_front - max(occl_params.settings.z, 0.0);
    for (var y = t0.y; y <= t1.y; y += 1u) {
        for (var x = t0.x; x <= t1.x; x += 1u) {
            if (!(textureLoad(hi_z, vec2i(i32(x), i32(y)), i32(mip)).x < zt)) {
                return false;
            }
        }
    }
    return true;
}

// Счётчик гистерезиса с привязкой к id объекта: слот пула переиспользуется
// между объектами — на смене id счётчик сбрасывается, чужие накопления
// свежий объект не роняют. Возвращает true, если пора выкинуть
// (occluded_now && накоплено ≥ порога).
fn occlusion_hysteresis(i: u32, occluded_now: bool) -> bool {
    let id = bitcast<u32>(instances[i].params4.w);
    let base = i * 2u;
    if (atomicLoad(&occl_counters[base]) != id) {
        atomicStore(&occl_counters[base], id);
        atomicStore(&occl_counters[base + 1u], 0u);
    }
    if (!occluded_now) {
        atomicStore(&occl_counters[base + 1u], 0u);
        return false;
    }
    let n = atomicAdd(&occl_counters[base + 1u], 1u) + 1u;
    return n >= u32(occl_params.settings.y + 0.5);
}

// Движущийся объект: не тестируем, счётчик обнуляем — накопление после
// остановки начинается с нуля.
fn occlusion_reset(i: u32) {
    let id = bitcast<u32>(instances[i].params4.w);
    let base = i * 2u;
    if (atomicLoad(&occl_counters[base]) != id) {
        atomicStore(&occl_counters[base], id);
    }
    atomicStore(&occl_counters[base + 1u], 0u);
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

    // Флаг видимости по умолчанию (0 = видим). Ранние выходы (фрустум,
    // SG/секции ниже) оставляют его видимым — консервативно.
    atomicStore(&occl_flags[i], 0u);

    // 6 плоскостей фрустума (Gribb-Hartmann), порядок: L R B T N F.
    let m = frame.view_proj;
    var planes: array<vec4f, 6>;
    planes[0] = row(m, 3) + row(m, 0);
    planes[1] = row(m, 3) - row(m, 0);
    planes[2] = row(m, 3) + row(m, 1);
    planes[3] = row(m, 3) - row(m, 1);
    planes[4] = row(m, 2);
    planes[5] = row(m, 3) - row(m, 2);
    for (var p = 0; p < 6; p++) {
        if (dot(planes[p].xyz, center) + planes[p].w < -radius * length(planes[p].xyz)) {
            return; // сфера целиком вне плоскости
        }
    }

    // Базы раскладки — из заголовка буфера (CPU пишет перед диспетчем),
    // формулы зеркалят cull_trans_args_base / cull_forward_args_base /
    // cull_list_base / cull_trans_list_base / cull_forward_list_base
    // в resources.rs.
    let mesh_count = atomicLoad(&cull[0]);
    let mesh = u32(instances[i].info.x);
    if (mesh >= mesh_count) {
        return; // инстанс ссылается на меш вне библиотеки кадра
    }
    let transparent = instances[i].info.z > 0.5;
    // Непрозрачный forward (пасс forward_lit, 2026-11-11): материал помечен
    // render_path = Forward — компактим в третий регион; gbuffer его не
    // рисует цветом (masked-заливка depth/velocity/mask идёт по этим же
    // спискам). Приоритет прозрачности: стекло остаётся в trans-регионе.
    let forward = !transparent && instances[i].params6.x > 0.5;

    // Окклюзионный отсев (Hi-Z против пирамиды глубины кадра N−1). Идёт
    // ДО исключения SG/секций: их рисует CPU-бакетный путь, который тоже
    // консультируется флагом (readback → бакетирование). Тестируются все —
    // включая прозрачных (полностью окклюдированное стекло невидимо).
    var occluded = false;
    if (occl_params.settings.x > 0.5) {
        if (instances[i].params5.x > 0.5) {
            occlusion_reset(i);
        } else if (occlusion_hysteresis(i, occlusion_culled(center, radius))) {
            atomicStore(&occl_flags[i], 1u);
            atomicAdd(&occl_stats[0], 1u);
            occluded = true;
        }
    } else {
        occlusion_reset(i);
    }

    // Шейдер-граф (SG2/SG3), секции (41c) и pass-only материал
    // (base_pass=false): стандартные indirect-списки их не рисуют. Первые
    // два случая рисуются CPU-бакетами в хвосте буфера; pass-only инстанс
    // получает только MaterialPass-дро. Окклюзия выше уже обновила флаги
    // для CPU-бакетов. Тени pass-only отсечены записью params2.w.
    if (instances[i].params2.z > 0.5) {
        return;
    }
    // Окклюзированные PBR-инстансы не компактируем — indirect-дро их
    // пропустит (CPU-бакеты их уже не собрали).
    if (occluded) {
        return;
    }

    let list_capacity = atomicLoad(&cull[2]);
    if (list_capacity == 0u) { return; }
    let trans_args = ARGS_BASE + mesh_count * LOD_MAX * ARGS_STRIDE;
    let fwd_args = trans_args + mesh_count * LOD_MAX * ARGS_STRIDE;
    let list_base = (fwd_args + mesh_count * LOD_MAX * ARGS_STRIDE + LIST_ALIGN - 1u)
        & ~(LIST_ALIGN - 1u);
    let trans_list = list_base + mesh_count * LOD_MAX * list_capacity;
    let fwd_list = trans_list + mesh_count * LOD_MAX * list_capacity;
    // Уровень детализации инстанса (49d): CPU посчитал по экранному размеру
    // и положил в params4.y; кламп к капу — защита от мусора записи.
    let lod = min(u32(instances[i].params4.y + 0.5), LOD_MAX - 1u);
    let slot_idx = mesh * LOD_MAX + lod;
    // Сам instanceCount indirect-аргумента — счётчик компакции: атомарное
    // добавление даёт и слот в списке, и финальное число инстансов.
    var args_base = ARGS_BASE;
    var list = list_base;
    if (transparent) {
        args_base = trans_args;
        list = trans_list;
    } else if (forward) {
        args_base = fwd_args;
        list = fwd_list;
    }
    let slot = atomicAdd(&cull[args_base + slot_idx * ARGS_STRIDE + 1u], 1u);
    if (slot < list_capacity) {
        atomicStore(&cull[list + slot_idx * list_capacity + slot], i);
    } else {
        atomicSub(&cull[args_base + slot_idx * ARGS_STRIDE + 1u], 1u);
    }
}
