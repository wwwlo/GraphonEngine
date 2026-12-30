//! Layout-математика буферов кадра: cull/shadow/graph-слоты и размеры uniform-блоков (этап R2: механический вынос из resources.rs без изменения логики).

use super::*;
pub(crate) const FRAME_BASE_UNIFORM_SIZE: u64 = 1024;
/// Frame.sky.w: planar capture cannot sample a different world's environment.
pub(crate) const FRAME_IBL_ENABLE_OFFSET: u64 = 812;
/// Frame.gi_accum.y; validated against Naga layout in ambient_cube tests.
pub(crate) const FRAME_GI_RESET_OFFSET: u64 = 820;
/// Frame.shadows.z: reset WebRay history when typed terrain is atomically (un)published.
pub(crate) const FRAME_PT_RESET_OFFSET: u64 = 776;
pub(crate) const FRAME_DITHER_UNIFORM_SIZE: u64 =
    FRAME_BASE_UNIFORM_SIZE + 16 + (super::blue_noise::BLUE_NOISE_TILE.pow(2) as u64);
/// Frame.ssrtgi_filter.w is the last scalar; effective legacy GI cache flags.
pub(crate) const FRAME_SSRTGI_WORLD_FLAGS_OFFSET: u64 = FRAME_UNIFORM_SIZE - 4;
pub const FRAME_UNIFORM_SIZE: u64 = FRAME_DITHER_UNIFORM_SIZE + 3 * 16;
/// Uniform-массив точечного света (этап 36):
/// 32 × { vec4 pos_radius, vec4 color, vec4 dir_kind, vec4 cone } = 64 Б.
pub const LIGHTS_UNIFORM_SIZE: u64 = (MAX_POINT_LIGHTS * 64) as u64;
/// Separate private uniform range; the public lights binding still exposes
/// exactly the original 32 records. Its 2048-byte offset is 256-byte aligned.
pub(crate) const CLOUD_PROJECTION_BINDING: u32 = 6;
pub(crate) const CLOUD_PROJECTION_BYTES: u64 = 16;
// Beyond native material slots. The offset is aligned even on a 256-byte UBO backend.
pub(crate) const CELESTIAL_BINDING: u32 = 96;
pub(crate) const CELESTIAL_OFFSET: u64 = LIGHTS_UNIFORM_SIZE + UNIFORM_SLOT_BYTES;
pub(crate) const CELESTIAL_BYTES: u64 = (crate::celestial::SKY_OPTICS_ROWS * 16) as u64;
/// Параметры пост-стека (Beautify-каталог): 17 × vec4 (PostParams в
/// shaders/common.wgsl, сборка — build_post_params в stage.rs).
pub const POST_PARAMS_SIZE: u64 = 272;
/// Sixteen legacy sphere records, followed by typed local medium records.
pub const FOG_VOLUMES_UNIFORM_SIZE: u64 = (crate::snapshot::MAX_FOG_VOLUMES * 32
    + super::fog_media::MAX_MEDIA * super::fog_media::RECORD_FLOATS * 4)
    as u64;
/// info, wind, profile, domain, 8 Gaussian layers, sky and scattering (vec4 each).
pub const FOG_PARAMS_UNIFORM_SIZE: u64 = ((6 + crate::snapshot::MAX_FOG_BANDS) * 16) as u64;
/// Шаг слота динамического uniform-биндинга, байт: дефолт
/// wgpu Limits::min_uniform_buffer_offset_alignment. Адаптерный лимит
/// намеренно не запрашивается — код полагается на дефолт 256 (буферы-слоты
/// и динамические offset'ы ниже обязаны ходить этим шагом).
pub const UNIFORM_SLOT_BYTES: u64 = 256;
/// Параметры cs_tessellate на меш (TessParams в tessellate.wgsl): 3 × vec4 =
/// 48 Б; слот UNIFORM_SLOT_BYTES на меш, динамический offset = MeshId·256.
pub const TESS_PARAMS_SIZE: u64 = 64;
/// Сетка кластеров света (фаза 3, приём Bevy): 16×16 экран × 16 слайсов глубины.
pub const CLUSTER_TILES: u32 = 16;
pub const CLUSTER_SLICES: u32 = 16;
/// Индексированные списки кластеров (38b, вместо битмасок): на кластер
/// слово-счётчик + до 16 индексов огней. Перебор 32 бит на пиксель заменён
/// циклом по своим огням; скрытый лимит «32 огня на кластер» капится 16.
pub const CLUSTER_LIST_CAP: u32 = 16;
pub const CLUSTER_STRIDE: u32 = 1 + CLUSTER_LIST_CAP;
pub const CLUSTER_BUFFER_SIZE: u64 =
    (CLUSTER_TILES * CLUSTER_TILES * CLUSTER_SLICES * CLUSTER_STRIDE * 4) as u64;
/// Уровни пирамиды bloom (пост-стек Beautify): down — даунсемплы ½…1/32
/// внутреннего размера, up — прогрессивный апсемпл 1/16…½ с ре-аддом.
/// Размеры таргетов и счётчики пассов выводятся из этих констант — правка
/// числа уровней в одном месте больше не ломает остальные.
pub const BLOOM_DOWN_LEVELS: usize = 5;
pub const BLOOM_UP_LEVELS: usize = 4;
/// Четыре варианта входа первого down плюс один вход на каждый следующий уровень.
pub const BLOOM_DOWN_GROUPS: usize = BLOOM_DOWN_LEVELS + 3;
/// Прокси сцены для GI-фолбэка: заголовок + сферы + OBB + узлы BVH (фаза 5).
/// Буфер растёт динамически — см. `ensure_gi_proxy_capacity`.
pub const GI_PROXY_BUFFER_SIZE: u64 = 8192;
/// One legal storage slot until the first skinned draw. Size follows actual packed bytes.
pub const SKIN_PALETTE_INITIAL: u64 = 1;
/// The conformance readback uses the real renderer buffers; shipping allocations
/// do not need COPY_SRC.
pub(crate) fn skin_storage_usage() -> BufferUsages {
    let usage = BufferUsages::STORAGE | BufferUsages::COPY_DST;
    if cfg!(test) {
        usage | BufferUsages::COPY_SRC
    } else {
        usage
    }
}
/// Начальная ёмкость буфера частиц в записях (этап 17); растёт через
/// `ensure_particle_capacity`.
pub const PARTICLE_INITIAL_CAPACITY: u64 = 4096;
/// Размер буфера частиц в байтах: записи по 112 Б без выравнивания —
/// биндится целиком, индексация через instance_index.
pub const fn particle_buffer_size(records: u64) -> u64 {
    records * (crate::snapshot::PARTICLE_RECORD_FLOATS as u64) * 4
}
/// Запись инстанса в storage-буфере: 3 mat4 + 9 vec4 (params2 = webray-
/// материалы: transmission, ior; params3 = слои карт normal/MR/emissive (44b)
/// + порог среза альфы; params4.x = секция меша для per-section теней;
/// params5 = флаг moved окклюзионного куллинга; params6 = render_path
/// (0 deferred / 1 forward — пасс forward_lit) и alpha_mode (0 cutoff /
/// 1 hashed — Wyman'17)). 84 f32 = 336 байт.
pub const INSTANCE_RECORD_SIZE: u64 = 336;
/// Раскладка cull-буфера в словах u32 (зеркалит shaders/cull.wgsl) —
/// ДИНАМИЧЕСКАЯ, от фактического числа мешей библиотеки (кап снят): слово 0
/// — заголовок с mesh_count, дальше indirect-аргументы (по 8 слов на меш,
/// opaque затем прозрачные), за ними выровненные на 256 байт списки видимых.
/// Биндинг списка использует динамическое смещение
/// (min_storage_buffer_offset_alignment). Шейдер вычисляет те же базы из
/// mesh_count заголовка — расхождение формул недопустимо.
// Header: mesh count, live instances, global capacity, phase region word offset.
pub const CULL_ARGS_BASE: u64 = 4;
pub const CULL_ARGS_STRIDE: u64 = 8;
/// Слотов LOD-уровней на меш в раскладке cull-буфера (49d) — зеркалит
/// LOD_MAX в shaders/cull.wgsl. Аргументы и списки ключуются (меш, уровень);
/// у ассета с меньшим числом уровней хвостовые слоты пустые (indexCount=0,
/// пассы не диспетчат; cs_cull пишет только слоты выбранного уровня).
pub const CULL_LOD_MAX: u64 = 4;

/// Треть cull-буфера, к которой относится indirect-аргумент меша:
/// непрозрачный (gbuffer), прозрачный (стекло) или непрозрачный forward
/// (пасс forward_lit — shading поверх gi_applied; списки те же, что и у
/// opaque, но пайплайны свои).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum CullRegion {
    /// Аргументы gbuffer-пасса (opaque), первая треть аргументов.
    Opaque,
    /// Аргументы forward-пасса прозрачных, за opaque-регионом.
    Transparent,
    /// Аргументы forward_lit-пасса (непрозрачный forward), за trans-регионом.
    Forward,
}

/// Число u32 на persistent history одного инстанса в cull.wgsl:
/// object id, occlusion hysteresis, visibility, frame epoch, selected GPU LOD.
pub const OCCLUSION_HISTORY_WORDS: u64 = 5;
pub fn occlusion_history_size(instance_capacity: u64) -> u64 {
    instance_capacity * OCCLUSION_HISTORY_WORDS * std::mem::size_of::<u32>() as u64
}

/// Начальная ёмкость cull-буфера и слотов теней в мешах (растёт с библиотекой).
pub const INITIAL_MESH_CAPACITY: u64 = 8;
/// Слов в аргументах одной трети (opaque, прозрачные или forward):
/// n мешей × LOD_MAX слотов × 8 слов.
pub fn cull_args_words(mesh_count: u64) -> u64 {
    mesh_count * CULL_LOD_MAX * CULL_ARGS_STRIDE
}
/// Слово-смещение аргументов (меш m, уровень l) внутри одной трети.
pub fn cull_args_slot(m: u64, l: u64) -> u64 {
    (m * CULL_LOD_MAX + l) * CULL_ARGS_STRIDE
}
/// Аргументы forward-пасса прозрачных (n × LOD_MAX × 8 слов) сразу за opaque.
pub fn cull_trans_args_base(mesh_count: u64) -> u64 {
    CULL_ARGS_BASE + cull_args_words(mesh_count)
}
/// Аргументы непрозрачного forward-пасса (forward_lit) — за trans-регионом.
pub fn cull_forward_args_base(mesh_count: u64) -> u64 {
    cull_trans_args_base(mesh_count) + cull_args_words(mesh_count)
}
/// База списков: конец forward-аргументов, поднят до кратного
/// UNIFORM_SLOT_BYTES (64 слова) для динамических offset'ов.
pub fn cull_list_base(mesh_count: u64) -> u64 {
    (cull_forward_args_base(mesh_count) + cull_args_words(mesh_count))
        .next_multiple_of(UNIFORM_SLOT_BYTES / 4)
}
/// Upper bound for all three regions together. Each live instance belongs
/// to at most one bucket; only nonempty buckets consume alignment padding.
pub fn cull_compact_words(mesh_count: u64, instance_capacity: u64) -> u64 {
    // Two-Phase GPU LOD may move any live instance to any baked LOD of its
    // mesh. Capacity planning therefore reserves the per-mesh membership
    // upper bound for every LOD; a live instance still occupies only one list.
    let count = instance_capacity * CULL_LOD_MAX;
    let buckets = (mesh_count * CULL_LOD_MAX * 3).min(count);
    (count + buckets * (UNIFORM_SLOT_BYTES / 4 - 1)).next_multiple_of(UNIFORM_SLOT_BYTES / 4)
}

/// Reserve one aligned range per populated bucket; empty draws share a
/// harmless zero-count offset. Offsets are words, counts are instances.
pub fn cull_compact_ranges(mesh_count: u64, counts: &[u32], instance_capacity: u64) -> Vec<u32> {
    assert_eq!(counts.len() as u64, mesh_count * CULL_LOD_MAX * 3);
    assert!(counts.iter().map(|&n| u64::from(n)).sum::<u64>() <= instance_capacity * CULL_LOD_MAX);
    let base = cull_list_base(mesh_count);
    let mut next = base;
    let offsets = counts
        .iter()
        .map(|&count| {
            if count == 0 {
                return base as u32;
            }
            let offset = next;
            next += u64::from(count).next_multiple_of(UNIFORM_SLOT_BYTES / 4);
            offset as u32
        })
        .collect();
    assert!(next <= cull_graph_words_base(mesh_count, instance_capacity));
    offsets
}

/// CPU graph/section lists are kept independent of the compact GPU ranges.
pub fn cull_graph_words_base(mesh_count: u64, instance_capacity: u64) -> u64 {
    cull_list_base(mesh_count) + cull_compact_words(mesh_count, instance_capacity)
}
/// Initial camera draw-slot reservation, not a per-frame maximum. Sorted glass
/// can require a slot per instance; additional slots use GraphDrawCapacity.
/// The legacy constant name also anchors fixed sky/post uniform page indices.
pub const MAX_GRAPH_DRAWS: usize = 2048;
/// Максимум draw-слотов MaterialPass за кадр (переходы pass-list'а).
pub const MAX_MATERIAL_PASS_DRAWS: usize = 128;
/// Camera-visible geometry draw slots compacted by Two-Phase. Surface/forward/
/// glass slots and geometry MaterialPass slots share the same GPU compactor;
/// fullscreen MaterialPass entries never consume this capacity.
pub const MAX_CAMERA_CULL_DRAWS: usize = MAX_GRAPH_DRAWS + MAX_MATERIAL_PASS_DRAWS;
/// Страниц параметров под пост-цепочку (SG8): после слотов surface/glass.
pub const MAX_POST_STACK_ENTRIES: usize = 16;
/// Independent budgets for scene, rendered camera, and combined local-volume graphs.
pub const SG_POST_PARAM_PAGES: usize = MAX_POST_STACK_ENTRIES * 3;
/// Максимум compute-графов в стеке сцены (SG15): страниц параметров под них
/// заложено в graph_params_buffer сразу за пост-цепочкой.
pub const MAX_SG_COMPUTE_STACK: usize = 8;
/// База страниц параметров теневых SG-бакетов (per-графный срез альфы в
/// тенях): за surface/glass-слотами, пост-цепочкой и compute-стеком.
pub const SG_SHADOW_PARAM_BASE: usize = SG_SKY_PARAM_PAGE + 1;
/// Particle-страницы: по одной на систему, после теневого региона.
pub const SG_PARTICLE_PARAM_BASE: usize = SG_SHADOW_PARAM_BASE + MAX_SHADOW_GRAPH_DRAWS;
/// Страницы MaterialPass — после particle-страниц.
pub const SG_MATERIAL_PASS_PARAM_BASE: usize =
    SG_PARTICLE_PARAM_BASE + crate::snapshot::MAX_PARTICLE_SYSTEMS;
/// Слотов под теневые SG-бакеты за кадр: тот же кап, что у граф-дро (каждый
/// кастующий SG-инстанс — бакет; region буфера и страницы параметров).
pub const MAX_SHADOW_GRAPH_DRAWS: usize = MAX_GRAPH_DRAWS;
/// Всего страниц буфера параметров графов (страница = SG_PAGE_ROWS × vec4,
/// см. shader_graph::SG_PARAMS_PAGE_FLOATS).
pub const SG_PARAMS_PAGES: usize = SG_MATERIAL_PASS_PARAM_BASE + MAX_MATERIAL_PASS_DRAWS;
/// Sky must not alias either the last Post graph or the first compute graph.
pub const SG_SKY_PARAM_PAGE: usize = MAX_GRAPH_DRAWS + SG_POST_PARAM_PAGES + MAX_SG_COMPUTE_STACK;
/// Разрешение equirect-бейка sky-графа.
pub const SKY_BAKE_WIDTH: u32 = 2048;
pub const SKY_BAKE_HEIGHT: u32 = 1024;
/// Спекулярный IBL (план отражений, Этап 1): сторона префильтрованной
/// кубмапы окружения и число мипов (128..1). Зеркалят ENV_SPEC_* в
/// shaders/env_spec_bake.wgsl; вью на мип — D2Array на 6 слоёв
/// (storage-текстура биндит один уровень, поэтому биндинг на мип).
pub const ENV_SPEC_SIZE: u32 = 128;
pub const ENV_SPEC_MIPS: u32 = 8;
/// Reflection-пробы (Этап 4 плана «аналог HDRP»): сторона грани кэша
/// проб и число мипов (128..1 — паритет env_spec: тот же estimator
/// конволюции). Куб-array держит слои равного размера, поэтому разрешение
/// — единая константа (настройка «на пробу» невозможна без раздельных
/// текстур; отступление от плана, зафиксированное в RENDER_PIPELINE.md).
/// Зеркалят PROBE_CUBE_* в shaders/probe_prefilter.wgsl.
pub const PROBE_CUBE_SIZE: u32 = 128;
pub const PROBE_CUBE_MIPS: u32 = 8;
/// Ближняя плоскость куб-камер граней захвата проб.
pub const PROBE_CAPTURE_NEAR: f32 = 0.1;
/// Сторона split-sum BRDF LUT (x = n·v, y = rough).
pub const BRDF_LUT_SIZE: u32 = 64;
/// Planar reflections (Этап 5): размер таргета отражения — доля
/// внутреннего размера кадра (Э2 плана снятия ограничений; раньше была
/// фиксированная 960×540 — цена прохода не следовала за render scale).
/// Снапшот кладёт долю в `PlanarSnapshot::scale`; диапазон клампится.
pub const PLANAR_REFLECTION_MIN_SCALE: f32 = 0.25;
/// Shared HDR format for probe and planar capture pipelines. It is independent
/// of the main camera's adapter-selected HDR format (R11G11B10 or RGBA16F).
pub const REFLECTION_CAPTURE_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba16Float;
pub const PLANAR_REFLECTION_MAX_SCALE: f32 = 1.0;
/// Дефолт доли (узел «Мир»/панель): половина линейного разрешения кадра.
pub const PLANAR_REFLECTION_DEFAULT_SCALE: f32 = 0.5;
/// Тени солнца в зеркале (Э4 плана снятия ограничений): собственный атлас
/// 2048² с тайлами 2×2 — используется ВЕРХНИЙ РЯД (2 каскада по 1024²;
/// каскадный выбор и тайлинг — общие с главным CSM, shadow_march-конвенция
/// cascade_tile(k)). Сторона тайла зеркала — planar теней, НЕ из настроек
/// атласа узла «Мир»: shadow_extra.w зеркального uniform пишется отсюда.
pub const PLANAR_SHADOW_ATLAS_SIZE: u32 = 2048;
pub const PLANAR_SHADOW_TILE: u32 = 1024;
pub const PLANAR_SHADOW_CASCADES: usize = 2;
/// Шаг списка инстансов зеркального теневого объёма на меш: кап
/// SHADOW_LIST_CAP индексов × 4 Б = 512 Б (выравнивание динамического
/// offset'а 256 Б соблюдено). Свой буфер — без участия cs_shadow_cull:
/// списки зеркала пишет prepare на CPU (все кастеры меша, v1).
pub const PLANAR_SHADOW_LIST_STRIDE: u64 = SHADOW_LIST_CAP * 4;
/// Размер таргета зеркала из внутреннего размера кадра и доли. Доля
/// клампится к диапазону (0/NaN — дефолт: `PlanarSnapshot::default()`
/// даёт 0.0, в проде extract всегда шлёт валидную); результат — не меньше
/// 8×8, округление к ближайшему целому.
pub fn planar_target_size(internal: (u32, u32), scale: f32) -> (u32, u32) {
    let scale = if scale.is_finite() && scale > 0.0 {
        scale.clamp(PLANAR_REFLECTION_MIN_SCALE, PLANAR_REFLECTION_MAX_SCALE)
    } else {
        PLANAR_REFLECTION_DEFAULT_SCALE
    };
    (
        (((internal.0 as f32) * scale).round() as u32).max(8),
        (((internal.1 as f32) * scale).round() as u32).max(8),
    )
}
/// PlanarParams: 16×f32 зеркальный view_proj + plane_y/enabled/inv_res —
/// 80 Б, слот 96. Пишется prepare'ем каждый кадр при включённой плоскости.
pub const PLANAR_PARAMS_SIZE: u64 = 96;
// Preserve the original four 96-byte records; affine X/Z rows follow the
// complete array so previously exported shaders retain the same slot offsets.
pub const PLANAR_TABLE_BYTES: u64 =
    crate::snapshot::MAX_PLANAR_CAPTURES as u64 * (PLANAR_PARAMS_SIZE + 32);
/// Байт-смещение страницы параметров (выравнивание динамического offset'а
/// uniform — 256 Б).
pub fn sg_params_page_offset(page: usize) -> u32 {
    (page * crate::shader_graph::SG_PARAMS_PAGE_FLOATS * 4) as u32
}
/// Размер окна биндинга страницы параметров (см. SG_PARAMS_PAGE_FLOATS).
pub(crate) const SG_PARAMS_PAGE_BYTES: u64 = crate::shader_graph::SG_PARAMS_PAGE_FLOATS as u64 * 4;
/// Записей инстансов в одном слоте граф-списка (1 КБ).
pub const GRAPH_SLOT_ENTRIES: u64 = 256;
/// Размер окна биндинга одного граф-слота.
pub(crate) const GRAPH_SLOT_BYTES: u64 = GRAPH_SLOT_ENTRIES * 4;
/// Смещение в байтах слота k региона граф-списков.
pub fn cull_graph_slot_bytes(mesh_count: u64, slot: usize, instance_capacity: u64) -> u32 {
    ((cull_graph_words_base(mesh_count, instance_capacity) + slot as u64 * GRAPH_SLOT_ENTRIES) * 4)
        as u32
}
/// База (слова) региона ТЕНЕВЫХ граф-списков — сразу за граф-слотами (тот
/// же шаг GRAPH_SLOT_ENTRIES; читает их vs_sg_shadow через cull-биндинг).
pub fn cull_shadow_graph_words_base(mesh_count: u64, instance_capacity: u64) -> u64 {
    cull_graph_words_base(mesh_count, instance_capacity)
        + MAX_GRAPH_DRAWS as u64 * GRAPH_SLOT_ENTRIES
}
/// Байт-смещение слота k теневого граф-региона.
pub fn cull_shadow_graph_slot_bytes(mesh_count: u64, slot: usize, instance_capacity: u64) -> u32 {
    ((cull_shadow_graph_words_base(mesh_count, instance_capacity)
        + slot as u64 * GRAPH_SLOT_ENTRIES)
        * 4) as u32
}
/// База (слова) региона MaterialPass-списков — за теневым граф-регионом.
pub fn cull_material_pass_words_base(mesh_count: u64, instance_capacity: u64) -> u64 {
    cull_shadow_graph_words_base(mesh_count, instance_capacity)
        + MAX_SHADOW_GRAPH_DRAWS as u64 * GRAPH_SLOT_ENTRIES
}
/// Байт-смещение слота k MaterialPass-региона.
pub fn cull_material_pass_slot_bytes(mesh_count: u64, slot: usize, instance_capacity: u64) -> u32 {
    ((cull_material_pass_words_base(mesh_count, instance_capacity)
        + slot as u64 * GRAPH_SLOT_ENTRIES)
        * 4) as u32
}
/// Phase header: early, candidates, late, outside, dispatch x/y/z, epoch.
pub const CULL_PHASE_HEADER_WORDS: u64 = 16;
/// Dense arrays: early indices, candidates, current state, previous state,
/// late indices. Final visible is the early list until late recovery exists.
pub const CULL_PHASE_ARRAYS: u64 = 6;
pub fn cull_phase_words_base(mesh_count: u64, instance_capacity: u64) -> u64 {
    cull_material_pass_words_base(mesh_count, instance_capacity)
        + MAX_MATERIAL_PASS_DRAWS as u64 * GRAPH_SLOT_ENTRIES
}
pub fn cull_late_args_base(mesh_count: u64, instance_capacity: u64) -> u64 {
    (cull_phase_words_base(mesh_count, instance_capacity)
        + CULL_PHASE_HEADER_WORDS
        + CULL_PHASE_ARRAYS * instance_capacity)
        .next_multiple_of(64)
}
pub fn cull_late_list_base(mesh_count: u64, instance_capacity: u64) -> u64 {
    (cull_late_args_base(mesh_count, instance_capacity) + 3 * cull_args_words(mesh_count))
        .next_multiple_of(64)
}
/// Independent camera graph lists; original buckets remain for reflection/shadow.
pub fn cull_camera_graph_args_base(mesh_count: u64, late: bool, instance_capacity: u64) -> u64 {
    (cull_late_list_base(mesh_count, instance_capacity)
        + cull_compact_words(mesh_count, instance_capacity))
    .next_multiple_of(64)
        + u64::from(late) * MAX_CAMERA_CULL_DRAWS as u64 * CULL_ARGS_STRIDE
}
pub fn cull_camera_graph_list_base(mesh_count: u64, late: bool, instance_capacity: u64) -> u64 {
    (cull_camera_graph_args_base(mesh_count, true, instance_capacity)
        + MAX_CAMERA_CULL_DRAWS as u64 * CULL_ARGS_STRIDE)
        .next_multiple_of(64)
        + u64::from(late) * MAX_CAMERA_CULL_DRAWS as u64 * GRAPH_SLOT_ENTRIES
}
pub fn cull_buffer_size(mesh_count: u64, instance_capacity: u64) -> u64 {
    (cull_camera_graph_list_base(mesh_count, true, instance_capacity)
        + MAX_CAMERA_CULL_DRAWS as u64 * GRAPH_SLOT_ENTRIES
        + instance_capacity)
        * 4
}
/// Live GPU reservations, in draw slots. Fixed special SG uniform pages stay in
/// their legacy locations; extra surface and shadow pages are appended after
/// the fixed prefix. Camera, shadow and MaterialPass source lists stay dense.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct GraphDrawCapacity {
    pub camera: usize,
    pub shadow: usize,
}

impl Default for GraphDrawCapacity {
    fn default() -> Self {
        Self {
            camera: MAX_GRAPH_DRAWS,
            shadow: MAX_SHADOW_GRAPH_DRAWS,
        }
    }
}

impl GraphDrawCapacity {
    fn extra_camera(self) -> u64 {
        (self.camera - MAX_GRAPH_DRAWS) as u64
    }
    fn extra_shadow(self) -> u64 {
        (self.shadow - MAX_SHADOW_GRAPH_DRAWS) as u64
    }
    fn extra_source_words(self) -> u64 {
        (self.extra_camera() + self.extra_shadow()) * GRAPH_SLOT_ENTRIES
    }
    fn camera_cull_count(self) -> u64 {
        (self.camera + MAX_MATERIAL_PASS_DRAWS) as u64
    }

    pub fn camera_page(self, slot: usize) -> usize {
        debug_assert!(slot < self.camera);
        if slot < MAX_GRAPH_DRAWS {
            slot
        } else {
            SG_PARAMS_PAGES + slot - MAX_GRAPH_DRAWS
        }
    }
    pub fn shadow_page(self, slot: usize) -> usize {
        debug_assert!(slot < self.shadow);
        if slot < MAX_SHADOW_GRAPH_DRAWS {
            SG_SHADOW_PARAM_BASE + slot
        } else {
            SG_PARAMS_PAGES + self.extra_camera() as usize + slot - MAX_SHADOW_GRAPH_DRAWS
        }
    }
    pub fn pages(self) -> usize {
        SG_PARAMS_PAGES + self.extra_camera() as usize + self.extra_shadow() as usize
    }
    pub fn source_slots(self) -> usize {
        self.camera + self.shadow + MAX_MATERIAL_PASS_DRAWS
    }

    pub fn cull_shadow_graph_slot_bytes(self, mesh: u64, slot: usize, inst: u64) -> u32 {
        cull_graph_slot_bytes(mesh, self.camera + slot, inst)
    }
    pub fn cull_material_pass_slot_bytes(self, mesh: u64, slot: usize, inst: u64) -> u32 {
        cull_graph_slot_bytes(mesh, self.camera + self.shadow + slot, inst)
    }
    pub fn cull_phase_words_base(self, mesh: u64, inst: u64) -> u64 {
        cull_phase_words_base(mesh, inst) + self.extra_source_words()
    }
    pub fn cull_late_args_base(self, mesh: u64, inst: u64) -> u64 {
        cull_late_args_base(mesh, inst) + self.extra_source_words()
    }
    pub fn cull_late_list_base(self, mesh: u64, inst: u64) -> u64 {
        cull_late_list_base(mesh, inst) + self.extra_source_words()
    }
    pub fn cull_camera_graph_args_base(self, mesh: u64, late: bool, inst: u64) -> u64 {
        cull_camera_graph_args_base(mesh, false, inst)
            + self.extra_source_words()
            + u64::from(late) * self.camera_cull_count() * CULL_ARGS_STRIDE
    }
    pub fn cull_camera_graph_list_base(self, mesh: u64, late: bool, inst: u64) -> u64 {
        (self.cull_camera_graph_args_base(mesh, true, inst)
            + self.camera_cull_count() * CULL_ARGS_STRIDE)
            .next_multiple_of(64)
            + u64::from(late) * self.camera_cull_count() * GRAPH_SLOT_ENTRIES
    }
    pub fn cull_buffer_size(self, mesh: u64, inst: u64) -> u64 {
        (self.cull_camera_graph_list_base(mesh, true, inst)
            + self.camera_cull_count() * GRAPH_SLOT_ENTRIES
            + inst)
            * 4
    }
    pub fn fits(self, mesh: u64, inst: u64, limits: &wgpu::Limits) -> bool {
        if self.camera > u32::MAX as usize
            || self.shadow > u32::MAX as usize
            || mesh > u64::from(u32::MAX)
            || inst > u64::from(u32::MAX)
        {
            return false;
        }
        let dynamic_limit = limits.max_buffer_size.min(u64::from(u32::MAX));
        let storage_limit = dynamic_limit.min(u64::from(limits.max_storage_buffer_binding_size));
        // Bound usize arithmetic (also on 32-bit hosts) before forming page indices.
        let source_bytes =
            (self.camera as u64 + self.shadow as u64 + MAX_MATERIAL_PASS_DRAWS as u64)
                * GRAPH_SLOT_BYTES;
        if source_bytes > storage_limit {
            return false;
        }
        self.cull_buffer_size(mesh, inst) <= storage_limit
            && (self.pages() as u64) * SG_PARAMS_PAGE_BYTES <= dynamic_limit
    }
    pub fn reserve(
        self,
        camera: usize,
        shadow: usize,
        mesh: u64,
        inst: u64,
        limits: &wgpu::Limits,
    ) -> Result<Self, String> {
        let needed = Self {
            camera: self.camera.max(camera),
            shadow: self.shadow.max(shadow),
        };
        if !needed.fits(mesh, inst, limits) {
            // Different scenes can peak in different streams. If retaining both
            // high-water marks fails, reclaim the unused reservation, without
            // shedding any draw from this frame.
            let exact = Self {
                camera: camera.max(MAX_GRAPH_DRAWS),
                shadow: shadow.max(MAX_SHADOW_GRAPH_DRAWS),
            };
            if exact != needed && exact.fits(mesh, inst, limits) {
                return Ok(exact);
            }
            return Err(format!("GPU draw arena cannot fit {camera} camera and {shadow} shadow slots (mesh capacity {mesh}, instance capacity {inst}; storage binding limit {} bytes, max buffer {} bytes)", limits.max_storage_buffer_binding_size, limits.max_buffer_size));
        }
        if needed == self {
            return Ok(self);
        }
        let grow = |old: usize, need: usize| {
            if need == old {
                old
            } else {
                need.next_power_of_two()
            }
        };
        let geometric = Self {
            camera: grow(self.camera, needed.camera),
            shadow: grow(self.shadow, needed.shadow),
        };
        Ok(if geometric.fits(mesh, inst, limits) {
            geometric
        } else {
            needed
        })
    }
}

#[cfg(test)]
mod graph_draw_capacity_tests {
    use super::*;
    #[test]
    fn forward_arena_boundary_preserves_all_reserved_pages_and_fences() {
        let old = GraphDrawCapacity::default();
        let m = 17;
        let i = 16384;
        let lim = wgpu::Limits::default();
        let layout = old.reserve(2049, 2051, m, i, &lim).unwrap();
        assert_eq!(old.reserve(2048, 2048, m, i, &lim).unwrap(), old);
        assert!(layout.camera >= 2049 && layout.shadow >= 2051);
        assert_eq!(old.pages(), SG_PARAMS_PAGES);
        assert_eq!(old.cull_buffer_size(m, i), cull_buffer_size(m, i));
        for late in [false, true] {
            assert_eq!(
                old.cull_camera_graph_args_base(m, late, i),
                cull_camera_graph_args_base(m, late, i)
            );
            assert_eq!(
                old.cull_camera_graph_list_base(m, late, i),
                cull_camera_graph_list_base(m, late, i)
            );
        }
        let mut pages = std::collections::BTreeSet::new();
        // These special pages, including post, sky, compute, particle and MaterialPass,
        // are referenced by passes outside the camera and shadow emitters.
        pages.extend(MAX_GRAPH_DRAWS..SG_SHADOW_PARAM_BASE);
        pages.extend(SG_SHADOW_PARAM_BASE + MAX_SHADOW_GRAPH_DRAWS..SG_PARAMS_PAGES);
        for slot in 0..layout.camera {
            assert!(pages.insert(layout.camera_page(slot)));
        }
        for slot in 0..layout.shadow {
            assert!(pages.insert(layout.shadow_page(slot)));
        }
        assert_eq!(
            pages.into_iter().collect::<Vec<_>>(),
            (0..layout.pages()).collect::<Vec<_>>()
        );
        let end_camera =
            u64::from(cull_graph_slot_bytes(m, layout.camera - 1, i)) + GRAPH_SLOT_BYTES;
        let start_shadow = u64::from(layout.cull_shadow_graph_slot_bytes(m, 0, i));
        let end_shadow = u64::from(layout.cull_shadow_graph_slot_bytes(m, layout.shadow - 1, i))
            + GRAPH_SLOT_BYTES;
        let start_material = u64::from(layout.cull_material_pass_slot_bytes(m, 0, i));
        assert_eq!((end_camera, end_shadow), (start_shadow, start_material));
        assert_eq!(
            start_material + MAX_MATERIAL_PASS_DRAWS as u64 * GRAPH_SLOT_BYTES,
            layout.cull_phase_words_base(m, i) * 4
        );
        let slots = layout.camera_cull_count();
        assert_eq!(
            layout.cull_camera_graph_args_base(m, true, i)
                - layout.cull_camera_graph_args_base(m, false, i),
            slots * CULL_ARGS_STRIDE
        );
        assert_eq!(
            layout.cull_camera_graph_list_base(m, true, i)
                - layout.cull_camera_graph_list_base(m, false, i),
            slots * GRAPH_SLOT_ENTRIES
        );
        assert!(
            layout.cull_camera_graph_args_base(m, true, i) + slots * CULL_ARGS_STRIDE
                <= layout.cull_camera_graph_list_base(m, false, i)
        );
        assert_eq!(
            layout.cull_buffer_size(m, i),
            4 * (layout.cull_camera_graph_list_base(m, true, i) + slots * GRAPH_SLOT_ENTRIES + i)
        );
    }

    #[test]
    fn forward_arena_reclaims_old_stream_when_next_scene_needs_other_stream() {
        let camera_heavy = GraphDrawCapacity {
            camera: 4096,
            ..Default::default()
        };
        let shadow_heavy = GraphDrawCapacity {
            shadow: 8192,
            ..Default::default()
        };
        let (m, i) = (8, 16384);
        let mut limits = wgpu::Limits::default();
        limits.max_storage_buffer_binding_size = shadow_heavy
            .cull_buffer_size(m, i)
            .max(camera_heavy.cull_buffer_size(m, i));
        assert!(camera_heavy.fits(m, i, &limits) && shadow_heavy.fits(m, i, &limits));
        assert_eq!(
            camera_heavy.reserve(100, 8192, m, i, &limits).unwrap(),
            shadow_heavy
        );
        assert!(camera_heavy.reserve(4096, 8192, m, i, &limits).is_err());
    }

    #[test]
    fn forward_arena_hardware_limit_prefers_exact_fit_and_reports_overflow() {
        let (m, i) = (8, 16384);
        let old = GraphDrawCapacity::default();
        let exact = GraphDrawCapacity {
            camera: old.camera + 1,
            ..old
        };
        let mut limits = wgpu::Limits::default();
        limits.max_storage_buffer_binding_size = exact.cull_buffer_size(m, i);
        assert_eq!(old.reserve(2049, 0, m, i, &limits).unwrap(), exact);
        assert!(old.reserve(2050, 0, m, i, &limits).is_err());
        assert!(old.reserve(usize::MAX, 0, m, i, &limits).is_err());
        assert!(old.reserve(0, usize::MAX, m, i, &limits).is_err());
        assert!(old.reserve(0, 0, u64::MAX, i, &limits).is_err());
        assert!(old.reserve(0, 0, m, u64::MAX, &limits).is_err());
    }
}

/// Слов в буфере до конца аргументов: заголовок + аргументы всех трёх
/// регионов (opaque, trans, forward).
pub fn cull_header_args_words(mesh_count: u64) -> u64 {
    cull_forward_args_base(mesh_count) + cull_args_words(mesh_count)
}

/// Теневые объёмы (38c): 4 каскада CSM, с 38d ещё 36 граней точечных.
pub const MAX_SHADOW_VOLUMES: u64 = 40;
/// Six normalized vec4 planes per shadow volume (CPU-precomputed).
pub const SHADOW_CULL_PLANE_BUFFER_SIZE: u64 = MAX_SHADOW_VOLUMES * 6 * 16;
/// Начальная ёмкость теневого cull-буфера в слотах (меш×секция).
/// При более сложной библиотеке буфер растёт вместе с фактическим числом
/// слотов: отбрасывание или объединение секций меняет их alpha-материалы.
pub const INITIAL_SHADOW_SLOT_CAPACITY: u64 = 1024;
/// Реальных секций меша в теневом пассе; последний слот меша —
/// whole-диапазон (весь уровень): туда падают whole-mesh кастеры (SG) и
/// секции сверх капа.
pub const MAX_SHADOW_SECTIONS_PER_MESH: usize = 128;
/// Initial binding window for a shadow list. Unlike the old per-slot cap,
/// this is NOT a draw limit: real list spans grow to the caster population.
pub const SHADOW_LIST_CAP: u64 = 128;
/// Initial reservation of aligned list words per volume; grows geometrically.
pub const INITIAL_SHADOW_LIST_WORDS: u64 = 1024;
/// Теневые слоты меша: реальные секции (кап 128) + whole-слот.
pub fn shadow_mesh_slots(surface_count: usize) -> u64 {
    (surface_count.min(MAX_SHADOW_SECTIONS_PER_MESH) as u64) + 1
}
/// Префикс теневых слотов по мешам. Все запрошенные секции сохраняются:
/// ёмкость GPU-буфера отдельно увеличивается до итогового значения.
pub(crate) fn shadow_section_bases(mesh_slots: impl IntoIterator<Item = u64>) -> (Vec<u32>, u32) {
    let iter = mesh_slots.into_iter();
    let mut bases = Vec::with_capacity(iter.size_hint().0 + 1);
    bases.push(0u32);
    let mut total = 0u64;
    for slots in iter {
        total = total
            .checked_add(slots)
            .expect("число теневых слотов переполняет u64");
        let base = u32::try_from(total).expect("число теневых слотов переполняет u32");
        bases.push(base);
    }
    let total = bases.last().copied().expect("префикс не пуст");
    (bases, total)
}
/// Shadow-cull buffer layout (word offsets; mirrored in shadow_cull.wgsl):
/// [0..4]: volumes, instances, meshes, slots.
/// [4..5+meshes): section bases, [5+meshes..6+meshes+slots):
/// aligned per-slot list prefixes (last element is per-volume stride).
/// Then 40 volumes of indirect arguments and densely packed, aligned lists.
/// Each list has capacity for every possible shadow-casting instance in the
/// corresponding mesh/section slot. No 128-caster truncation or GPU OOB draw.
pub fn shadow_section_base_word(mesh: u64) -> u64 {
    4 + mesh
}
pub fn shadow_slot_prefix_word(mesh_count: u64, slot: u64) -> u64 {
    5 + mesh_count + slot
}
/// Exactly mirror cs_shadow_cull caster eligibility on CPU, once per frame.
/// These counts bound every shadow volume and therefore guarantee the GPU
/// never writes more entries than the reserved list for its section slot.
pub(crate) fn shadow_caster_counts(
    instances: &[crate::snapshot::InstanceSnapshot],
    section_base: &[u32],
) -> Vec<u32> {
    let mut counts = vec![0u32; section_base.last().copied().unwrap_or(0) as usize];
    for inst in instances {
        if !inst.cast_shadows
            || !inst.material.base_pass
            || inst.material.shader != 0
            || inst.uses_sided_pbr()
        {
            continue;
        }
        let mesh = inst.mesh.0 as usize;
        if mesh + 1 >= section_base.len() {
            continue;
        }
        let base = section_base[mesh];
        let sections = section_base[mesh + 1] - base;
        if sections == 0 {
            continue;
        }
        let local = inst.section.min(sections - 1);
        let slot = (base + local) as usize;
        counts[slot] = counts[slot]
            .checked_add(1)
            .expect("shadow caster count exceeds u32");
    }
    counts
}

/// Incremental CPU capacity mirror for the existing GPU shadow lists.
///
/// The GPU remains the sole owner of per-volume visibility/membership. This
/// mirror tracks only the maximum number of eligible casters in each static
/// mesh/section allocation slot. Camera movement and transforms do not
/// invalidate those capacities. A missing/gapped change journal triggers a
/// conservative full rebuild rather than risking out-of-bounds GPU writes.
#[derive(Default)]
pub(crate) struct ShadowCasterCountsCache {
    pub(crate) disable_sided_pbr: bool,
    revision: u64,
    section_base: Vec<u32>,
    object_ids: Vec<u64>,
    object_slots: Vec<Option<usize>>,
    counts: Vec<u32>,
}

impl ShadowCasterCountsCache {
    fn slot(
        &self,
        instance: &crate::snapshot::InstanceSnapshot,
        section_base: &[u32],
    ) -> Option<usize> {
        if !instance.cast_shadows
            || !instance.material.base_pass
            || instance.material.shader != 0
            || (!self.disable_sided_pbr && instance.uses_sided_pbr())
        {
            return None;
        }
        let mesh = instance.mesh.0 as usize;
        let (&start, &end) = (
            section_base.get(mesh)?,
            section_base.get(mesh.checked_add(1)?)?,
        );
        let sections = end.checked_sub(start)?;
        (sections != 0).then(|| (start + instance.section.min(sections - 1)) as usize)
    }

    fn rebuild(
        &mut self,
        instances: &[crate::snapshot::InstanceSnapshot],
        section_base: &[u32],
        revision: u64,
    ) {
        self.section_base.clear();
        self.section_base.extend_from_slice(section_base);
        self.counts.clear();
        self.counts
            .resize(section_base.last().copied().unwrap_or(0) as usize, 0);
        self.object_ids.clear();
        self.object_slots.clear();
        self.object_ids.reserve(instances.len());
        self.object_slots.reserve(instances.len());
        for instance in instances {
            let slot = self.slot(instance, section_base);
            if let Some(slot) = slot {
                self.counts[slot] = self.counts[slot]
                    .checked_add(1)
                    .expect("shadow caster count exceeds u32");
            }
            self.object_ids.push(instance.object_id);
            self.object_slots.push(slot);
        }
        self.revision = revision;
    }

    /// O(changed objects) when the extraction journal is consecutive.
    /// Fullscan fallback covers tests and external snapshots without a journal.
    pub(crate) fn update(
        &mut self,
        instances: &[crate::snapshot::InstanceSnapshot],
        section_base: &[u32],
        changes: Option<&crate::snapshot::InstanceChangeBatch>,
    ) -> &[u32] {
        let Some(changes) = changes else {
            self.rebuild(instances, section_base, 0);
            return &self.counts;
        };
        let matching_layout =
            self.section_base == section_base && self.object_slots.len() == instances.len();
        if self.revision != 0 && matching_layout && changes.revision == self.revision {
            return &self.counts;
        }
        if self.revision == 0
            || !matching_layout
            || changes.revision != self.revision.wrapping_add(1)
            || changes
                .events
                .iter()
                .any(|change| change.index >= instances.len())
        {
            self.rebuild(instances, section_base, changes.revision);
            return &self.counts;
        }
        const MEMBERSHIP: u8 = crate::snapshot::InstanceChange::CREATED
            | crate::snapshot::InstanceChange::REMOVED
            | crate::snapshot::InstanceChange::MESH
            | crate::snapshot::InstanceChange::MATERIAL
            | crate::snapshot::InstanceChange::VISIBILITY;
        for change in changes.events.iter() {
            let index = change.index;
            let instance = &instances[index];
            if change.flags & MEMBERSHIP == 0 && self.object_ids[index] == instance.object_id {
                continue;
            }
            let old = self.object_slots[index];
            let new = self.slot(instance, section_base);
            if old != new {
                if let Some(slot) = old {
                    self.counts[slot] = self.counts[slot]
                        .checked_sub(1)
                        .expect("shadow caster cache underflow");
                }
                if let Some(slot) = new {
                    self.counts[slot] = self.counts[slot]
                        .checked_add(1)
                        .expect("shadow caster cache overflow");
                }
            }
            self.object_slots[index] = new;
            self.object_ids[index] = instance.object_id;
        }
        self.revision = changes.revision;
        &self.counts
    }
}

/// Persistent allocation populations for canonical PBR camera draw slots.
/// Actual visible indices and LOD choice remain GPU-owned in cull.wgsl.
/// This cache replaces the per-frame O(objects) capacity planning walk when
/// extraction supplies a consecutive instance change journal.
#[derive(Default)]
pub(crate) struct PbrSlotPopulationCache {
    pub(crate) disable_sided_pbr: bool,
    revision: u64,
    mesh_count: usize,
    ids: Vec<u64>,
    slots: Vec<Option<usize>>,
    canonical: Vec<bool>,
    noncanonical: usize,
    counts: Vec<u32>,
}

impl PbrSlotPopulationCache {
    fn canonical(&self, instance: &crate::snapshot::InstanceSnapshot) -> bool {
        instance.material.shader == 0
            && (self.disable_sided_pbr || !instance.uses_sided_pbr())
            && !instance.sectioned
            && !instance.transparent
            && instance.material.base_pass
    }

    fn slot(
        &self,
        instance: &crate::snapshot::InstanceSnapshot,
        mesh_count: usize,
    ) -> Option<usize> {
        if instance.material.shader != 0
            || (!self.disable_sided_pbr && instance.uses_sided_pbr())
            || instance.sectioned
            || !instance.material.base_pass
            || instance.mesh.0 as usize >= mesh_count
        {
            return None;
        }
        let region = if instance.transparent {
            1
        } else if instance.material.forward {
            2
        } else {
            0
        };
        Some(region * mesh_count + instance.mesh.0 as usize)
    }

    fn rebuild(
        &mut self,
        instances: &[crate::snapshot::InstanceSnapshot],
        mesh_count: usize,
        revision: u64,
    ) {
        self.mesh_count = mesh_count;
        self.ids.clear();
        self.slots.clear();
        self.canonical.clear();
        self.counts.clear();
        self.counts.resize(mesh_count.saturating_mul(3), 0);
        self.noncanonical = 0;
        for instance in instances {
            let slot = self.slot(instance, mesh_count);
            let canonical = self.canonical(instance);
            if let Some(slot) = slot {
                self.counts[slot] = self.counts[slot]
                    .checked_add(1)
                    .expect("canonical PBR list capacity exceeds u32");
            }
            self.noncanonical += usize::from(!canonical);
            self.ids.push(instance.object_id);
            self.slots.push(slot);
            self.canonical.push(canonical);
        }
        self.revision = revision;
    }

    pub(crate) fn update(
        &mut self,
        instances: &[crate::snapshot::InstanceSnapshot],
        mesh_count: usize,
        changes: Option<&crate::snapshot::InstanceChangeBatch>,
    ) {
        let Some(changes) = changes else {
            self.rebuild(instances, mesh_count, 0);
            return;
        };
        let matching_layout = self.mesh_count == mesh_count && self.slots.len() == instances.len();
        if self.revision != 0 && matching_layout && changes.revision == self.revision {
            return;
        }
        if self.revision == 0
            || !matching_layout
            || changes.revision != self.revision.wrapping_add(1)
            || changes
                .events
                .iter()
                .any(|change| change.index >= instances.len())
        {
            self.rebuild(instances, mesh_count, changes.revision);
            return;
        }
        const MEMBERSHIP: u8 = crate::snapshot::InstanceChange::CREATED
            | crate::snapshot::InstanceChange::REMOVED
            | crate::snapshot::InstanceChange::MESH
            | crate::snapshot::InstanceChange::MATERIAL
            | crate::snapshot::InstanceChange::VISIBILITY;
        for change in changes.events.iter() {
            let index = change.index;
            let instance = &instances[index];
            if change.flags & MEMBERSHIP == 0 && self.ids[index] == instance.object_id {
                continue;
            }
            let old = self.slots[index];
            let new = self.slot(instance, mesh_count);
            if old != new {
                if let Some(slot) = old {
                    self.counts[slot] = self.counts[slot]
                        .checked_sub(1)
                        .expect("canonical PBR list capacity underflow");
                }
                if let Some(slot) = new {
                    self.counts[slot] = self.counts[slot]
                        .checked_add(1)
                        .expect("canonical PBR list capacity overflow");
                }
            }
            let canonical = self.canonical(instance);
            if canonical != self.canonical[index] {
                if canonical {
                    self.noncanonical -= 1;
                } else {
                    self.noncanonical += 1;
                }
            }
            self.slots[index] = new;
            self.canonical[index] = canonical;
            self.ids[index] = instance.object_id;
        }
        self.revision = changes.revision;
    }

    pub(crate) fn counts(&self) -> &[u32] {
        &self.counts
    }

    pub(crate) fn is_canonical_pbr_only(&self) -> bool {
        self.noncanonical == 0
    }
}

/// Sorted list of occupied mesh/section slots. Shared by all CSM cascades and
/// point faces, avoiding repeated scans of every instance per volume.
pub(crate) fn shadow_live_pairs(section_base: &[u32], slot_counts: &[u32]) -> Vec<(u32, Vec<u32>)> {
    let mut pairs = Vec::new();
    for mesh in 0..section_base.len().saturating_sub(1) {
        let start = section_base[mesh] as usize;
        let end = section_base[mesh + 1] as usize;
        let locals: Vec<u32> = (start..end)
            .filter(|&slot| slot_counts[slot] != 0)
            .map(|slot| (slot - start) as u32)
            .collect();
        if !locals.is_empty() {
            pairs.push((mesh as u32, locals));
        }
    }
    pairs
}

/// Return prefix offsets in words, aligned to dynamic storage binding offsets.
/// Empty slots reserve no list words; a trailing buffer guard covers the binding
/// size of an empty last slot.
pub fn shadow_list_prefix(counts: &[u32]) -> (Vec<u32>, u64) {
    let mut prefix = Vec::with_capacity(counts.len() + 1);
    prefix.push(0u32);
    let mut count = 0u64;
    let mut max_slot = SHADOW_LIST_CAP;
    for &live in counts {
        let span = u64::from(live).next_multiple_of(UNIFORM_SLOT_BYTES / 4);
        count = count
            .checked_add(span)
            .expect("shadow list prefix overflow");
        prefix.push(u32::try_from(count).expect("shadow list exceeds u32 offsets"));
        max_slot = max_slot.max(span);
    }
    (prefix, max_slot)
}
/// The header now stores both mesh section bases and per-slot list prefixes.
pub fn shadow_args_base(mesh_count: u64, total_slots: u64) -> u64 {
    (6 + mesh_count + total_slots).next_multiple_of(UNIFORM_SLOT_BYTES / 4)
}
pub fn shadow_args_slot(v: u64, slot: u64, mesh_count: u64, total_slots: u64) -> u64 {
    shadow_args_base(mesh_count, total_slots) + (v * total_slots + slot) * CULL_ARGS_STRIDE
}
pub fn shadow_list_base(mesh_count: u64, total_slots: u64) -> u64 {
    (shadow_args_base(mesh_count, total_slots)
        + MAX_SHADOW_VOLUMES * total_slots * CULL_ARGS_STRIDE)
        .next_multiple_of(UNIFORM_SLOT_BYTES / 4)
}
/// Absolute list word offset; offsets within each volume depend on the exact
/// caster population rather than 128 words for every possible slot.
pub fn shadow_list_slot(
    v: u64,
    slot: u64,
    mesh_count: u64,
    total_slots: u64,
    prefix: &[u32],
) -> u64 {
    debug_assert_eq!(prefix.len(), total_slots as usize + 1);
    shadow_list_base(mesh_count, total_slots)
        + v * u64::from(prefix[total_slots as usize])
        + u64::from(prefix[slot as usize])
}
pub fn shadow_args_bytes(v: u64, slot: u64, mesh_count: u64, total_slots: u64) -> u64 {
    shadow_args_slot(v, slot, mesh_count, total_slots) * 4
}
pub fn shadow_list_bytes(
    v: u64,
    slot: u64,
    mesh_count: u64,
    total_slots: u64,
    prefix: &[u32],
) -> u32 {
    u32::try_from(shadow_list_slot(v, slot, mesh_count, total_slots, prefix) * 4)
        .expect("shadow list dynamic binding offset exceeds u32")
}
/// Reserve for all 40 volumes, plus one full bind window for an empty trailing
/// slot. Capacity is maintained independently for mesh/slots and list words.
pub fn shadow_cull_buffer_size(
    mesh_capacity: u64,
    slot_capacity: u64,
    volume_list_capacity: u64,
    max_binding_words: u64,
) -> u64 {
    let slots = slot_capacity.max(INITIAL_SHADOW_SLOT_CAPACITY);
    (shadow_list_base(mesh_capacity, slots)
        + MAX_SHADOW_VOLUMES * volume_list_capacity
        + max_binding_words)
        * 4
}
/// Размер буфера списка SSR-промахов (фаза 5c): слово 0 — счётчик, далее
/// пиксель на слово. Вместимость — ровно пикселей внутреннего кадра:
/// компакция даёт ≤ 1 записи на пиксель, переполнение исключено. Старый
/// фиксированный кап 1920×1080 переполнялся на окнах крупнее (и при render
/// scale > 1): хвост промахов улетал за буфер — OOB-записи и отсутствие
/// BVH-фолбэка у этих пикселей (чёрная полоса внизу кадра). Буфер
/// пересоздаётся в ensure_size вместе с таргетами.
pub fn ssr_miss_list_size(internal: (u32, u32)) -> u64 {
    (1 + internal.0.max(1) as u64 * internal.1.max(1) as u64) * 4
}
/// Workgroup path tracer'а (зеркалит shaders/pathtrace.wgsl).
pub const PT_WORKGROUP: u32 = 8;
/// Размер накопителя path tracer'а: пиксель = vec4f (rgb-сумма, счётчик).
pub fn pt_accum_size(internal: (u32, u32)) -> u64 {
    internal.0.max(1) as u64 * internal.1.max(1) as u64 * 16
}
/// Cascade view-proj: одна mat4.
pub const SHADOW_VP_SIZE: u64 = 64;
/// Декаль: model + inv_model + color_alpha + params + layers + prev_model.
pub const DECAL_RECORD_SIZE: u64 = 240;
pub const DECAL_PAGES_OFFSET: u64 = DECAL_RECORD_SIZE * MAX_DECALS as u64;
pub const DECAL_TILES_OFFSET: u64 =
    DECAL_PAGES_OFFSET + MAX_DECALS as u64 * crate::shader_graph::SG_PARAMS_PAGE_FLOATS as u64 * 4;
pub const DECAL_STORAGE_MIN_SIZE: u64 =
    DECAL_TILES_OFFSET + (crate::passes::decals::TILE_WORDS * 4) as u64;

/// Allocate for the largest supported render target, avoiding resize-time rebinding.
pub fn decal_storage_size(max_dimension: u32) -> u64 {
    let (cols, rows) = crate::passes::decals::tile_grid((max_dimension, max_dimension));
    DECAL_TILES_OFFSET
        + u64::from(cols) * u64::from(rows) * (crate::passes::decals::TILE_WORDS * 4) as u64
}
/// Срезов по глубине в froxel-объёме тумана.
pub const FOG_SLICES: u32 = 64;
/// Экранных пикселей на фроксель по XY.
pub const FOG_TILE: u32 = 16;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn two_phase_camera_compaction_regions_do_not_overlap() {
        let meshes = 7;
        let early_args =
            cull_camera_graph_args_base(meshes, false, INITIAL_INSTANCE_CAPACITY as u64);
        let late_args = cull_camera_graph_args_base(meshes, true, INITIAL_INSTANCE_CAPACITY as u64);
        assert_eq!(
            late_args - early_args,
            MAX_CAMERA_CULL_DRAWS as u64 * CULL_ARGS_STRIDE
        );

        let early_lists =
            cull_camera_graph_list_base(meshes, false, INITIAL_INSTANCE_CAPACITY as u64);
        let late_lists =
            cull_camera_graph_list_base(meshes, true, INITIAL_INSTANCE_CAPACITY as u64);
        assert!(early_lists >= late_args + MAX_CAMERA_CULL_DRAWS as u64 * CULL_ARGS_STRIDE);
        assert_eq!(
            late_lists - early_lists,
            MAX_CAMERA_CULL_DRAWS as u64 * GRAPH_SLOT_ENTRIES
        );
        assert!(
            cull_buffer_size(meshes, INITIAL_INSTANCE_CAPACITY as u64)
                >= (late_lists
                    + MAX_CAMERA_CULL_DRAWS as u64 * GRAPH_SLOT_ENTRIES
                    + INITIAL_INSTANCE_CAPACITY as u64)
                    * 4
        );
    }

    #[test]
    fn cull_layout_grows_for_thirty_thousand_instances() {
        let meshes = 7;
        let capacity = 32_768;
        let mut counts = vec![0u32; (meshes * CULL_LOD_MAX * 3) as usize];
        counts[0] = 30_000;
        let ranges = cull_compact_ranges(meshes, &counts, capacity);
        let end = u64::from(ranges[0]) + u64::from(counts[0]);
        assert!(end <= cull_graph_words_base(meshes, capacity));
        assert!(
            cull_buffer_size(meshes, capacity)
                > cull_buffer_size(meshes, INITIAL_INSTANCE_CAPACITY as u64)
        );
        assert_eq!(occlusion_history_size(capacity), capacity * 5 * 4);
    }

    #[test]
    fn planar_target_size_scales_and_clamps() {
        // Дефолт: половина кадра.
        assert_eq!(
            planar_target_size((1280, 720), PLANAR_REFLECTION_DEFAULT_SCALE),
            (640, 360)
        );
        // Достижимость прежнего фиксированного размера (паритет Э1: тот же
        // 960×540 при 0.75 от 1280×720).
        assert_eq!(planar_target_size((1280, 720), 0.75), (960, 540));
        // Кламп диапазона.
        assert_eq!(planar_target_size((1280, 720), 0.1), (320, 180));
        assert_eq!(planar_target_size((1280, 720), 2.0), (1280, 720));
        // Мусорная доля — дефолт (PlanarSnapshot::default() даёт 0.0).
        assert_eq!(planar_target_size((1000, 500), 0.0), (500, 250));
        assert_eq!(planar_target_size((1000, 500), f32::NAN), (500, 250));
        // Минимальный размер и округление (half away from zero).
        assert_eq!(planar_target_size((10, 10), 0.25), (8, 8));
        assert_eq!(planar_target_size((999, 501), 0.5), (500, 251));
    }
}
