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
// Header: mesh count, live count, instance capacity, phase-region offset.
// Indirect records are 8 words: standard five draw words, list base word,
// list capacity, reserved. CPU reserves aligned ranges from actual membership.
// GPU compacts early and candidate indices into dense phase arrays.

#import "common.wgsl"
#import "objects.wgsl"

@group(1) @binding(0) var<storage, read> instances: array<Object>;
@group(1) @binding(1) var<storage, read_write> cull: array<atomic<u32>>;
// Окклюзионный куллинг: settings = x вкл (0/1), y порог кадров в окклюзии,
// z глубинный запас (NDC z ∈ [0,1]), w сдвиг выбора mip (−2..2);
// prev_cam_pos — позиция камеры кадра N−1 (w = MAX Hi-Z cell budget).
// lod = enabled, bias, hysteresis, first GPU-procedural Object slot.
struct OcclParams {
    settings: vec4f,
    prev_cam_pos: vec4f,
    lod: vec4f,
}
@group(1) @binding(2) var<uniform> occl_params: OcclParams;
// Отдельная MAX-пирамида непрозрачной глубины кадра N−1.
@group(1) @binding(3) var hi_z: texture_2d<f32>;
// Persistent history: object hash, occlusion hysteresis, last visibility,
 // frame epoch, selected GPU LOD.
@group(1) @binding(4) var<storage, read_write> occl_counters: array<atomic<u32>>;
// Статистика: [0] = число отсечённых окклюзией (readback; CPU обнуляет).
@group(1) @binding(5) var<storage, read_write> occl_stats: array<atomic<u32>>;
// Флаги видимости по слоту инстанса (0 = видим — буфер нулевой; 1 =
// окклюзирован). Readback → фильтр в extract (CPU-бакетный путь рисования).
@group(1) @binding(6) var<storage, read_write> occl_flags: array<atomic<u32>>;

const ARGS_BASE: u32 = 4u;
const ARGS_STRIDE: u32 = 8u;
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
fn occlusion_culled(center: vec3f, radius: f32, vp: mat4x4f) -> bool {
    let rect = occlusion_rect(center, radius, vp);
    if (!rect.valid) { return false; }
    let dims0 = textureDimensions(hi_z, 0);
    let extent = (rect.max_uv - rect.min_uv) * vec2f(dims0);
    let size_px = max(max(extent.x, extent.y), 1.0);
    var mip = u32(clamp(
        floor(log2(size_px)) + clamp(occl_params.settings.w, -2.0, 2.0),
        0.0, f32(textureNumLevels(hi_z) - 1u),
    ));
    // Expand by a pixel to cover rasterization/rounding at rectangle edges.
    let p0 = vec2u(max(floor(rect.min_uv * vec2f(dims0)) - vec2f(1.0), vec2f(0.0)));
    let p1 = vec2u(min(ceil(rect.max_uv * vec2f(dims0)) + vec2f(1.0), vec2f(dims0 - vec2u(1u))));
    var dims = textureDimensions(hi_z, mip);
    var t0 = min(p0 >> vec2u(mip), dims - vec2u(1u));
    var t1 = min(p1 >> vec2u(mip), dims - vec2u(1u));
    let budget = u32(clamp(occl_params.prev_cam_pos.w, 1.0, 256.0));
    // Coarser MAX cells can only make the test less aggressive.
    loop {
        let span = t1 - t0 + vec2u(1u);
        if (span.x * span.y <= budget || mip + 1u >= textureNumLevels(hi_z)) { break; }
        mip += 1u;
        dims = textureDimensions(hi_z, mip);
        t0 = min(p0 >> vec2u(mip), dims - vec2u(1u));
        t1 = min(p1 >> vec2u(mip), dims - vec2u(1u));
    }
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
    let base = i * 5u;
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
    let base = i * 5u;
    if (atomicLoad(&occl_counters[base]) != id) {
        atomicStore(&occl_counters[base], id);
    }
    atomicStore(&occl_counters[base + 1u], 0u);
}

// Visibility: 0 unknown, 1 early, 2 candidate, 3 frustum/invalid.
const PHASE_HEADER: u32 = 16u;
const LATE_VISIBLE: u32 = 4u;
const FINAL_OCCLUDED: u32 = 5u;
const EARLY_VISIBLE: u32 = 1u;
const OCCLUSION_CANDIDATE: u32 = 2u;
const OUTSIDE: u32 = 3u;

fn begin_visibility(i: u32, phase: u32, capacity: u32) {
    let base = i * 5u;
    let id = bitcast<u32>(instances[i].params4.w);
    let epoch = atomicLoad(&cull[phase + 7u]);
    var previous = 0u;
    let same_object_previous_frame =
        atomicLoad(&occl_counters[base]) == id &&
        atomicLoad(&occl_counters[base + 3u]) + 1u == epoch;
    if (occl_params.settings.x > 0.5 && same_object_previous_frame) {
        previous = atomicLoad(&occl_counters[base + 2u]);
    } else {
        atomicStore(&occl_counters[base], id);
        atomicStore(&occl_counters[base + 1u], 0u);
    }
    // LOD history is independent of Hi-Z validity. Camera cuts and resize
    // must disable occlusion, but must not reset LOD hysteresis each frame.
    if (!same_object_previous_frame) {
        atomicStore(
            &occl_counters[base + 4u],
            min(u32(instances[i].params4.y + 0.5), LOD_MAX - 1u),
        );
    }
    atomicStore(&cull[phase + PHASE_HEADER + 3u * capacity + i], previous);
    atomicStore(&occl_counters[base + 3u], epoch);
}

fn lod_threshold(level: u32) -> f32 {
    switch level {
        case 1u: { return 0.35; }
        case 2u: { return 0.15; }
        case 3u: { return 0.06; }
        default: { return 1e30; }
    }
}

fn mesh_lod_count(mesh_count: u32, mesh: u32) -> u32 {
    var count = 1u;
    for (var lod = 1u; lod < LOD_MAX; lod += 1u) {
        let at = ARGS_BASE + (mesh * LOD_MAX + lod) * ARGS_STRIDE;
        if (atomicLoad(&cull[at]) == 0u) {
            break;
        }
        count = lod + 1u;
    }
    return count;
}

// Mirrors frame_data::select_lod_level. Positive bias keeps detail longer;
// returning to a more detailed level requires crossing the threshold by the
// same 1.15 hysteresis used by the CPU fallback.
fn select_gpu_lod(i: u32, mesh_count: u32, mesh: u32) -> u32 {
    let base = i * 5u;
    let cpu_lod = min(u32(instances[i].params4.y + 0.5), LOD_MAX - 1u);
    if (occl_params.lod.x < 0.5 ||
        instances[i].params4.z > 0.5 ||
        instances[i].params5.z < -0.5) {
        atomicStore(&occl_counters[base + 4u], cpu_lod);
        return cpu_lod;
    }
    let count = mesh_lod_count(mesh_count, mesh);
    if (count <= 1u) {
        atomicStore(&occl_counters[base + 4u], 0u);
        return 0u;
    }

    let radius = max(instances[i].bounds.w, 0.0);
    var screen_radius = 1e30;
    if (frame.gi_accum.w > 0.5) {
        screen_radius = radius / max(frame.fog.z, 1e-6);
    } else {
        let dist = length(instances[i].bounds.xyz - frame.camera_pos.xyz);
        screen_radius = radius / (dist * max(frame.fog.z, 1e-6) + 1e-6);
    }
    let threshold_scale = exp2(-occl_params.lod.y);
    var level = 0u;
    for (var lod = 1u; lod < count; lod += 1u) {
        if (screen_radius < lod_threshold(lod) * threshold_scale) {
            level = lod;
        } else {
            break;
        }
    }

    let previous = min(atomicLoad(&occl_counters[base + 4u]), count - 1u);
    if (level < previous) {
        let threshold = lod_threshold(previous) * threshold_scale;
        if (screen_radius < threshold * max(occl_params.lod.z, 1.0)) {
            level = previous;
        }
    }
    atomicStore(&occl_counters[base + 4u], level);
    return level;
}

fn selected_lod(i: u32) -> u32 {
    return min(atomicLoad(&occl_counters[i * 5u + 4u]), LOD_MAX - 1u);
}

fn record_visibility(i: u32, phase: u32, capacity: u32, state: u32) {
    atomicStore(&cull[phase + PHASE_HEADER + 2u * capacity + i], state);
    atomicStore(&occl_counters[i * 5u + 2u], state);
    if (state == EARLY_VISIBLE) {
        atomicAdd(&occl_stats[2], 1u);
        let slot = atomicAdd(&cull[phase], 1u);
        if (slot < capacity) {
            atomicStore(&cull[phase + PHASE_HEADER + slot], i);
        }
    } else if (state == OCCLUSION_CANDIDATE) {
        atomicAdd(&occl_stats[5], 1u);
        let slot = atomicAdd(&cull[phase + 1u], 1u);
        if (slot < capacity) {
            atomicStore(&cull[phase + PHASE_HEADER + capacity + slot], i);
            atomicMax(&cull[phase + 4u], slot / 64u + 1u);
        }
    } else {
        atomicAdd(&occl_stats[3], 1u);
        atomicAdd(&cull[phase + 3u], 1u);
    }
}

@compute @workgroup_size(64)
fn cs_cull_early(@builtin(global_invocation_id) gid: vec3u) {
    let i = gid.x;
    // Живое число инстансов из заголовка: буфер всегда на полный пул
    // (arrayLength = 4096), записи сверх счётчика — мусор прошлых кадров.
    let capacity = atomicLoad(&cull[2]);
    let phase = atomicLoad(&cull[3]);
    if (i >= min(atomicLoad(&cull[1]), capacity)) {
        return;
    }
    begin_visibility(i, phase, capacity);
    // Negative params5.x is a main-camera-only conservative grass/scatter
    // cluster rejection, uploaded by Renderer. This pass alone consumes it:
    // shadow culling, planar/probe cameras and GI retain the full scene.
    atomicStore(&occl_flags[i], 0u);
    if (instances[i].params5.x < -0.5) {
        occlusion_reset(i);
        record_visibility(i, phase, capacity, OUTSIDE);
        return;
    }
    // The CPU eligibility table contains only extracted objects. Procedural
    // scatter slots are generated directly on the GPU and have no CPU row.
    // Canonical base-PBR scatter has static mesh bounds produced together
    // with its Object record, so it is safe to frustum/Hi-Z cull. Shader
    // Graph, sectioned and disabled candidates remain fail-open: a graph's
    // vertex deformation could otherwise extend beyond the base bounds.
    // lod.w carries the first procedural Object index (exact below 2^24).
    let procedural_pbr = i >= u32(occl_params.lod.w) &&
        instances[i].params2.z < 0.5;
    let safe = procedural_pbr ||
        atomicLoad(&cull[phase + PHASE_HEADER + 5u * capacity + i]) != 0u;
    let bounds = instances[i].bounds;
    let center = bounds.xyz;
    let radius = bounds.w;

    // Visibility flag was reset before the cluster early-out.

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
        if (safe && dot(planes[p].xyz, center) + planes[p].w < -radius * length(planes[p].xyz)) {
            occlusion_reset(i);
            record_visibility(i, phase, capacity, OUTSIDE);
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
        occlusion_reset(i);
        record_visibility(i, phase, capacity, OUTSIDE);
        return; // инстанс ссылается на меш вне библиотеки кадра
    }
    let gpu_lod = select_gpu_lod(i, mesh_count, mesh);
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
    if (occl_params.settings.x > 0.5 && safe) {
        // Moving and deformed objects with confirmed current bounds can
        // enter two-phase classification: the late test uses CURRENT Hi-Z.
        // Legacy has no same-frame recovery and must still fail open.
        if (instances[i].params5.x > 0.5 && atomicLoad(&cull[phase + 8u]) == 0u) {
            occlusion_reset(i);
        } else if (occlusion_hysteresis(i, occlusion_culled(center, radius, frame.prev_view_proj))) {
            atomicStore(&occl_flags[i], 1u);
            atomicAdd(&occl_stats[0], 1u);
            occluded = true;
        }
    } else {
        occlusion_reset(i);
    }

    record_visibility(i, phase, capacity, select(EARLY_VISIBLE, OCCLUSION_CANDIDATE, occluded));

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

    append_visible(i, mesh_count, mesh, transparent, forward, gpu_lod, ARGS_BASE);
}
fn append_visible(
    i: u32,
    mesh_count: u32,
    mesh: u32,
    transparent: bool,
    forward: bool,
    lod: u32,
    base: u32,
) {
    let trans_args = base + mesh_count * LOD_MAX * ARGS_STRIDE;
    let fwd_args = trans_args + mesh_count * LOD_MAX * ARGS_STRIDE;
    let slot_idx = mesh * LOD_MAX + min(lod, LOD_MAX - 1u);
    var args_base = base;
    if (transparent) {
        args_base = trans_args;
    } else if (forward) {
        args_base = fwd_args;
    }
    let at = args_base + slot_idx * ARGS_STRIDE;
    let list = atomicLoad(&cull[at + 5u]);
    let list_capacity = atomicLoad(&cull[at + 6u]);
    // The CPU membership count is an upper bound; CAS prevents an
    // out-of-range indirect count even if metadata is corrupted.
    loop {
        let count = atomicLoad(&cull[at + 1u]);
        if (count >= list_capacity) {
            atomicAdd(&occl_stats[1], 1u);
            break;
        }
        let result = atomicCompareExchangeWeak(&cull[at + 1u], count, count + 1u);
        if (result.exchanged) {
            atomicStore(&cull[list + count], i);
            break;
        }
    }
}

@compute @workgroup_size(64)
fn cs_cull_late(@builtin(global_invocation_id) gid: vec3u) {
    let capacity = atomicLoad(&cull[2]);
    let phase = atomicLoad(&cull[3]);
    if (gid.x >= min(atomicLoad(&cull[phase + 1u]), capacity)) { return; }
    let i = atomicLoad(&cull[phase + PHASE_HEADER + capacity + gid.x]);
    if (i >= atomicLoad(&cull[1])) { return; }
    let bounds = instances[i].bounds;
    if (occlusion_culled(bounds.xyz, bounds.w, frame.view_proj)) {
        atomicStore(&cull[phase + PHASE_HEADER + 2u * capacity + i], FINAL_OCCLUDED);
        atomicStore(&occl_counters[i * 5u + 2u], FINAL_OCCLUDED);
        return;
    }
    atomicStore(&occl_flags[i], 0u);
    atomicSub(&occl_stats[0], 1u);
    atomicAdd(&occl_stats[4], 1u);
    occlusion_reset(i);
    atomicStore(&occl_counters[i * 5u + 2u], LATE_VISIBLE);
    atomicStore(&cull[phase + PHASE_HEADER + 2u * capacity + i], LATE_VISIBLE);
    let slot = atomicAdd(&cull[phase + 2u], 1u);
    if (slot < capacity) {
        atomicStore(&cull[phase + PHASE_HEADER + 4u * capacity + slot], i);
    }
    if (instances[i].params2.z > 0.5) { return; }
    let mesh_count = atomicLoad(&cull[0]);
    let mesh = u32(instances[i].info.x);
    let transparent = instances[i].info.z > 0.5;
    let forward = !transparent && instances[i].params6.x > 0.5;
    let lod = selected_lod(i);
    append_visible(i, mesh_count, mesh, transparent, forward, lod, ARGS_BASE);
    append_visible(
        i,
        mesh_count,
        mesh,
        transparent,
        forward,
        lod,
        atomicLoad(&cull[phase + 9u]),
    );
}

// Called by the shipping early and final camera compaction passes.
// max dot(n,eye) < min dot(n,p) proves all geometric front planes face away.
// Compare in object space: the min plane is not a distance to the bounding center.
fn range_cone_hidden(token: u32, h: f32, model: mat4x4f, normal: mat4x4f,
                     camera: vec3f, ortho: bool) -> bool {
    let axis_id = token & 7u;
    if ((token & 0xffff0000u) != 0xc0ad0000u || axis_id > 5u) { return false; }
    let a = model[0].xyz; let b = model[1].xyz; let c = model[2].xyz;
    let scales = vec3f(length(a), length(b), length(c));
    let lo = min(scales.x, min(scales.y, scales.z));
    let hi = max(scales.x, max(scales.y, scales.z));
    // Positive, approximately uniform, nonsingular rigid transforms only.
    if (!(lo > 0.0001 && hi < 10000.0 && hi < 1.001 * lo &&
          dot(cross(a,b),c) > 0.999 * scales.x * scales.y * scales.z)) { return false; }
    let world = select(camera - model[3].xyz, camera, ortho);
    let eye = vec3f(dot(normal[0].xyz,world), dot(normal[1].xyz,world), dot(normal[2].xyz,world));
    var axis = vec3f(0.0);
    axis[axis_id >> 1u] = select(1.0, -1.0, (axis_id & 1u) != 0u);
    let cos_theta = f32((token >> 3u) & 4095u) / 4095.0;
    let parallel = dot(axis, eye);
    let upper = max(parallel, parallel*cos_theta) +
        length(eye - parallel*axis)*sqrt(max(0.0,1.0-cos_theta*cos_theta));
    let plane = select(h, 0.0, ortho);
    let uncertainty = (1.0 + length(eye) + abs(plane))*1e-5 +
        select((length(camera) + length(model[3].xyz)) / lo * 1e-6, 0.0, ortho);
    return upper + uncertainty < plane;
}

 // One invocation per material bucket. Stable compaction preserves the
 // order of transparent instances. Only camera lists are written.
fn compact_graph(slot: u32, final_pass: bool) {
    let phase = atomicLoad(&cull[3]);
    let cap = atomicLoad(&cull[2]);
    if (slot >= atomicLoad(&cull[phase + 12u])) { return; }
    let at = atomicLoad(&cull[phase + 10u]) + slot * ARGS_STRIDE;
    let late_at = atomicLoad(&cull[phase + 11u]) + slot * ARGS_STRIDE;
    let source = atomicLoad(&cull[at + 5u]);
    let packed = atomicLoad(&cull[at + 6u]);
    let n = packed & 0x00ffffffu;
    let required_lod = packed >> 24u;
    let dest = atomicLoad(&cull[at + 7u]);
    let late_dest = atomicLoad(&cull[late_at + 7u]);
    // Late words 5..6 are padding for indexed indirect. Early count/source are untouched.
    let cone_token = atomicLoad(&cull[late_at + 5u]);
    var cone_plane = 0.0;
    var cone_camera = vec3f(0.0);
    var cone_ortho = false;
    if (cone_token != 0u) {
        cone_plane = bitcast<f32>(atomicLoad(&cull[late_at + 6u]));
        cone_ortho = abs((frame.view_proj * frame.inv_view[2]).w) < 1e-6;
        cone_camera = select(frame.inv_view[3].xyz, frame.inv_view[2].xyz, cone_ortho);
    }
    var count = 0u;
    var late_count = 0u;
    for (var j = 0u; j < n; j += 1u) {
        let i = atomicLoad(&cull[source + j]);
        if (i >= atomicLoad(&cull[1]) || selected_lod(i) != required_lod) {
            continue;
        }
        let state = atomicLoad(&cull[phase + PHASE_HEADER + 2u * cap + i]);
        if (state == EARLY_VISIBLE || (final_pass && state == LATE_VISIBLE)) {
            if (cone_token != 0u && range_cone_hidden(cone_token, cone_plane,
                instances[i].model, instances[i].normal_mat, cone_camera, cone_ortho)) {
                continue;
            }
            atomicStore(&cull[dest + count], i);
            count += 1u;
        }
        if (final_pass && state == LATE_VISIBLE) {
            atomicStore(&cull[late_dest + late_count], i);
            late_count += 1u;
        }
    }
    atomicStore(&cull[at + 1u], count);
    atomicStore(&cull[late_at + 1u], late_count);
}
@compute @workgroup_size(64)
fn cs_graph_early(@builtin(global_invocation_id) gid: vec3u) {
    compact_graph(gid.x, false);
}
@compute @workgroup_size(64)
fn cs_graph_final(@builtin(global_invocation_id) gid: vec3u) {
    compact_graph(gid.x, true);
}
