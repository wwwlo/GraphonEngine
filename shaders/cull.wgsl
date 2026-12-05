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
//   [0..2]   заголовок: [0] mesh_count, [1] живое число инстансов кадра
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
// Пирамида глубины кадра N−1 (MIN-даунсэмпл: минимум = ближайший окклюдер).
@group(1) @binding(3) var hi_z: texture_2d<f32>;
// Гистерезис: 2 слова на инстанс — [id объекта, счётчик кадров в окклюзии].
@group(1) @binding(4) var<storage, read_write> occl_counters: array<atomic<u32>>;
// Статистика: [0] = число отсечённых окклюзией (readback; CPU обнуляет).
@group(1) @binding(5) var<storage, read_write> occl_stats: array<atomic<u32>>;
// Флаги видимости по слоту инстанса (0 = видим — буфер нулевой; 1 =
// окклюзирован). Readback → фильтр в extract (CPU-бакетный путь рисования).
@group(1) @binding(6) var<storage, read_write> occl_flags: array<atomic<u32>>;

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

// Экранный покрытие сферы в uv-координатах пирамиды + глубина центра
// (NDC z ∈ [0,1], 0 у ближней плоскости). valid = false — проекция невозможна
// или нестабильна (за спиной прошлой камеры, сфера на ближней плоскости):
// вызывающий трактует инстанс как видимый (консервативно). Радиус — максимум
// обеих сторон по каждой оси: rect ≥ истинного покрытия, занижение грозило
// бы пропуском окклюдера поверх видимой части сферы.
struct OcclRect {
    valid: bool,
    min_uv: vec2f,
    max_uv: vec2f,
    z_center: f32,
}

fn occlusion_rect(center: vec3f, radius: f32, vp: mat4x4f) -> OcclRect {
    var r: OcclRect;
    r.valid = false;
    let c = vp * vec4f(center, 1.0);
    // Ортокамера держит w = 1 — проверка срабатывает только на перспективе.
    if (c.w <= radius * 2.0) {
        // За спиной/на ближней плоскости прошлой камеры — тест нестабилен.
        return r;
    }
    let ndc_c = c.xyz / c.w;
    let px = (vp * vec4f(center + vec3f(radius, 0.0, 0.0), 1.0)).xyz / c.w;
    let nx = (vp * vec4f(center - vec3f(radius, 0.0, 0.0), 1.0)).xyz / c.w;
    let py = (vp * vec4f(center + vec3f(0.0, radius, 0.0), 1.0)).xyz / c.w;
    let ny = (vp * vec4f(center - vec3f(0.0, radius, 0.0), 1.0)).xyz / c.w;
    // Смещения считаем относительно делителя ЦЕНТРА: для малых сфер это
    // близко к истине, асимметрию перспективы покрывает max двух сторон.
    let rx = max(abs(px.x - ndc_c.x), abs(nx.x - ndc_c.x));
    let ry = max(abs(py.y - ndc_c.y), abs(ny.y - ndc_c.y));
    // NDC xy = (2u−1, 1−2v) — инверсия из common.wgsl.
    let u_min = (ndc_c.x - rx) * 0.5 + 0.5;
    let u_max = (ndc_c.x + rx) * 0.5 + 0.5;
    let v_min = (1.0 - (ndc_c.y + ry)) * 0.5;
    let v_max = (1.0 - (ndc_c.y - ry)) * 0.5;
    r.min_uv = vec2f(u_min, v_min);
    r.max_uv = vec2f(u_max, v_max);
    r.z_center = ndc_c.z;
    r.valid = true;
    return r;
}

// Тап пирамиды: вне экрана — «небо» (1.0 дальше любого z_center, безопасно).
fn hz_tap(p: vec2i, dims: vec2i, mip: u32) -> f32 {
    if (p.x < 0 || p.y < 0 || p.x >= dims.x || p.y >= dims.y) {
        return 1.0;
    }
    return textureLoad(hi_z, p, mip).x;
}

// Тест сферы против пирамиды: 5 тапов (углы + центр rect) на mip'е, чей
// тексел ≈ размеру rect. Окклюзия только если ВСЕ тапы ближе глубины
// передней точки сферы с запасом: MIN-агрегация размазывала окклюдера
// по экранно-соседним блокам грубого мипа (ложный отсев при частичном
// перекрытии блока), AND требует реального покрытия rect — частично
// перекрытый объект остаётся видимым (консервативно). z_front (не центр):
// иначе собственная передняя крышка объекта в пирамиде ближе центра на
// Δz > margin и роняет сам себя (самоокклюзия на близких дистанциях);
// d_min собственного rect ≈ z_front ± квантование мипа — margin перекрывает.
fn occlusion_culled(center: vec3f, radius: f32) -> bool {
    let rect = occlusion_rect(center, radius, frame.prev_view_proj);
    if (!rect.valid) {
        return false;
    }
    let dims0 = vec2f(textureDimensions(hi_z));
    let px = (rect.max_uv - rect.min_uv) * dims0;
    let size_px = max(max(px.x, px.y), 1.0);
    let mip_f = clamp(
        floor(log2(size_px)) + occl_params.settings.w,
        0.0,
        f32(textureNumLevels(hi_z)) - 1.0,
    );
    let mip = u32(mip_f);
    let dims = vec2i(textureDimensions(hi_z, mip));
    let t0 = vec2i(rect.min_uv * vec2f(dims));
    let t1 = vec2i(rect.max_uv * vec2f(dims));
    let dir = normalize(center - occl_params.prev_cam_pos.xyz);
    let front = center - dir * radius;
    let cf = frame.prev_view_proj * vec4f(front, 1.0);
    if (cf.w <= 0.0) {
        return false; // за спиной прошлой камеры — консервативно видим
    }
    let z_front = cf.z / cf.w;
    let zt = z_front - occl_params.settings.z;
    let taps = array<vec2i, 5>(
        t0,
        vec2i(t1.x, t0.y),
        vec2i(t0.x, t1.y),
        t1,
        (t0 + t1) / vec2i(2),
    );
    var occluded = true;
    for (var k = 0; k < 5; k++) {
        occluded = occluded && hz_tap(taps[k], dims, mip) < zt;
    }
    return occluded;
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
    planes[4] = row(m, 3) + row(m, 2);
    planes[5] = row(m, 3) - row(m, 2);
    for (var p = 0; p < 6; p++) {
        if (dot(planes[p].xyz, center) + planes[p].w < -radius) {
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

    let trans_args = ARGS_BASE + mesh_count * LOD_MAX * ARGS_STRIDE;
    let fwd_args = trans_args + mesh_count * LOD_MAX * ARGS_STRIDE;
    let list_base = (fwd_args + mesh_count * LOD_MAX * ARGS_STRIDE + LIST_ALIGN - 1u)
        & ~(LIST_ALIGN - 1u);
    let trans_list = list_base + mesh_count * LOD_MAX * MAX_INSTANCES;
    let fwd_list = trans_list + mesh_count * LOD_MAX * MAX_INSTANCES;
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
    atomicStore(&cull[list + slot_idx * MAX_INSTANCES + slot], i);
}
