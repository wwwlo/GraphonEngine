//! Межкадровые ресурсы рендера: GBuffer-таргеты, теневой атлас, uniform-буферы,
//! пайплайны и бинд-группы. Пересоздаются только при изменении размера кадра.
//!
//! Раскладка uniform'ов зеркалит шейдеры (см. shaders/*.wgsl); размеры — константы
//! ниже, WGSL-структуры обязаны совпадать с ними побайтно.

use std::collections::HashMap;

use wgpu::{
    BindGroup, BindGroupDescriptor, BindGroupEntry, BindGroupLayout, BindGroupLayoutDescriptor,
    BindingResource, BlendComponent, BlendFactor, BlendOperation, BlendState, Buffer, BufferBinding, BufferDescriptor,
    BufferSize, BufferUsages, ColorTargetState, ColorWrites, CompareFunction, ComputePipeline,
    ComputePipelineDescriptor, DepthStencilState, Device, Extent3d, Face, FilterMode, FragmentState,
    MultisampleState, PipelineLayoutDescriptor, PrimitiveState, PrimitiveTopology, Queue,
    RenderPipeline, RenderPipelineDescriptor, Sampler, SamplerDescriptor, ShaderModuleDescriptor,
    ShaderSource, Texture, TextureDescriptor, TextureDimension, TextureFormat, TextureUsages,
    TextureView, TextureViewDescriptor, TextureViewDimension, VertexAttribute, VertexBufferLayout,
    VertexFormat, VertexState, VertexStepMode,
};

use crate::csm::{POINT_FACE_TOTAL, POINT_SHADOW_ATLAS_SIZE, SHADOW_ATLAS_SIZE};
use crate::draw_list::SHADOW_CASCADES;
use crate::mesh::{skin_layout, vertex_layout, CpuMesh, GpuMesh, MeshId, MeshLibrary};
use crate::passes::gbuffer as gbuffer_spec;
use crate::shader_graph::{SgKind, ShaderGraph};
use crate::shader_graph_universal::free_source;
use crate::snapshot::{
    FrameFnSource, InstanceSnapshot, SgFnGraph, SgFrameGraph, MAX_DECALS, MAX_INSTANCES,
    MAX_POINT_LIGHTS,
};
mod bgl_specs;

use bgl_specs::*;

/// Размер Frame-uniform (см. Frame в shaders/*.wgsl):
/// 4 mat4 + 9 vec4 + 4 mat4 (csm) + prev_view_proj + taa + fog + post +
/// shadows + pt_temporal + sky + gi_accum + shadow_params + gtao + viewport.
pub const FRAME_UNIFORM_SIZE: u64 = 880;
/// Uniform-массив точечного света (этап 36):
/// 32 × { vec4 pos_radius, vec4 color, vec4 dir_kind, vec4 cone } = 64 Б.
pub const LIGHTS_UNIFORM_SIZE: u64 = (MAX_POINT_LIGHTS * 64) as u64;
/// Параметры пост-стека (Beautify-каталог): 14 × vec4 (PostParams в
/// shaders/composite.wgsl, сборка — build_post_params в stage.rs).
pub const POST_PARAMS_SIZE: u64 = 224;
/// Uniform-массив туманных объёмов: 16 × { vec4 center_radius, vec4 tint_density }.
pub const FOG_VOLUMES_UNIFORM_SIZE: u64 = (crate::snapshot::MAX_FOG_VOLUMES * 32) as u64;
/// Параметры лент тумана и шума (FogParams в fog_scatter.wgsl):
/// info + wind + hm1 + hm2 (4 × vec4) + 8 × vec4 (kind, density, level,
/// softness) = 192 Б.
pub const FOG_PARAMS_UNIFORM_SIZE: u64 = ((4 + crate::snapshot::MAX_FOG_BANDS) * 16) as u64;
/// Шаг слота динамического uniform-биндинга, байт: дефолт
/// wgpu Limits::min_uniform_buffer_offset_alignment. Адаптерный лимит
/// намеренно не запрашивается — код полагается на дефолт 256 (буферы-слоты
/// и динамические offset'ы ниже обязаны ходить этим шагом).
pub const UNIFORM_SLOT_BYTES: u64 = 256;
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
/// Бинд-групп down: по одной на пасс + 2 на вход TAA по паритету кадра.
pub const BLOOM_DOWN_GROUPS: usize = BLOOM_DOWN_LEVELS + 1;
/// Прокси сцены для GI-фолбэка: заголовок + сферы + OBB + узлы BVH (фаза 5).
/// Буфер растёт динамически — см. `ensure_gi_proxy_capacity`.
pub const GI_PROXY_BUFFER_SIZE: u64 = 8192;
/// Начальная вместимость SH-буфера проб (байт); бейки перезаписывают буфер,
/// рост идёт через ensure_probe_capacity (округление 64 КБ).
const PROBE_SH_INITIAL: u64 = 4096;
/// Начальная ёмкость палитры скиннинга в матрицах (этап 13c): 4 персонажа
/// по 64 джойнта; растёт через `ensure_skin_capacity`.
pub const SKIN_PALETTE_INITIAL: u64 = 256;
/// Начальная ёмкость буфера частиц в записях (этап 17); растёт через
/// `ensure_particle_capacity`.
pub const PARTICLE_INITIAL_CAPACITY: u64 = 4096;
/// Размер буфера частиц в байтах: записи по 48 Б без выравнивания —
/// биндится целиком, индексация через instance_index.
pub const fn particle_buffer_size(records: u64) -> u64 {
    records * (crate::snapshot::PARTICLE_RECORD_FLOATS as u64) * 4
}
/// Запись инстанса в storage-буфере: 3 mat4 + 8 vec4 (params2 = webray-
/// материалы: transmission, ior; params3 = слои карт normal/MR/emissive (44b)
/// + порог среза альфы; params4.x = секция меша для per-section теней;
/// params5 = флаг moved окклюзионного куллинга). 80 f32 = 320 байт.
pub const INSTANCE_RECORD_SIZE: u64 = 320;
/// Раскладка cull-буфера в словах u32 (зеркалит shaders/cull.wgsl) —
/// ДИНАМИЧЕСКАЯ, от фактического числа мешей библиотеки (кап снят): слово 0
/// — заголовок с mesh_count, дальше indirect-аргументы (по 8 слов на меш,
/// opaque затем прозрачные), за ними выровненные на 256 байт списки видимых.
/// Биндинг списка использует динамическое смещение
/// (min_storage_buffer_offset_alignment). Шейдер вычисляет те же базы из
/// mesh_count заголовка — расхождение формул недопустимо.
pub const CULL_ARGS_BASE: u64 = 4;
pub const CULL_ARGS_STRIDE: u64 = 8;
/// Слотов LOD-уровней на меш в раскладке cull-буфера (49d) — зеркалит
/// LOD_MAX в shaders/cull.wgsl. Аргументы и списки ключуются (меш, уровень);
/// у ассета с меньшим числом уровней хвостовые слоты пустые (indexCount=0,
/// пассы не диспетчат; cs_cull пишет только слоты выбранного уровня).
pub const CULL_LOD_MAX: u64 = 4;

/// Половина cull-буфера, к которой относится indirect-аргумент меша:
/// непрозрачный forward-регион или прозрачный (за ним).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum CullRegion {
    /// Аргументы gbuffer-пасса (opaque), первая половина.
    Opaque,
    /// Аргументы forward-пасса прозрачных, за opaque-регионом.
    Transparent,
}

/// Начальная ёмкость cull-буфера и слотов теней в мешах (растёт с библиотекой).
pub const INITIAL_MESH_CAPACITY: u64 = 8;
/// Начальное число слоёв текстурного массива материалов (растёт с библиотекой).
pub const INITIAL_TEXTURE_LAYERS: u32 = 16;
/// Слов в аргументах одной половины (opaque или прозрачные):
/// n мешей × LOD_MAX слотов × 8 слов.
pub fn cull_args_words(mesh_count: u64) -> u64 {
    mesh_count * CULL_LOD_MAX * CULL_ARGS_STRIDE
}
/// Слов в списках одной половины: n × LOD_MAX × MAX_INSTANCES.
pub fn cull_list_words(mesh_count: u64) -> u64 {
    mesh_count * CULL_LOD_MAX * MAX_INSTANCES as u64
}
/// Слово-смещение аргументов (меш m, уровень l) внутри одной половины.
pub fn cull_args_slot(m: u64, l: u64) -> u64 {
    (m * CULL_LOD_MAX + l) * CULL_ARGS_STRIDE
}
/// Слово-смещение списка (меш m, уровень l) внутри одной половины.
pub fn cull_list_slot(m: u64, l: u64) -> u64 {
    (m * CULL_LOD_MAX + l) * MAX_INSTANCES as u64
}
/// Аргументы forward-пасса прозрачных (n × LOD_MAX × 8 слов) сразу за opaque.
pub fn cull_trans_args_base(mesh_count: u64) -> u64 {
    CULL_ARGS_BASE + cull_args_words(mesh_count)
}
/// База списков: конец trans-аргументов, поднят до кратного
/// UNIFORM_SLOT_BYTES (64 слова) для динамических offset'ов.
pub fn cull_list_base(mesh_count: u64) -> u64 {
    (cull_trans_args_base(mesh_count) + cull_args_words(mesh_count))
        .next_multiple_of(UNIFORM_SLOT_BYTES / 4)
}
/// Списки прозрачных — после opaque-списков (n × LOD_MAX × MAX_INSTANCES).
pub fn cull_trans_list_base(mesh_count: u64) -> u64 {
    cull_list_base(mesh_count) + cull_list_words(mesh_count)
}
/// Шейдер-графы (SG2): база региона CPU-списков граф-инстансов (в словах).
/// Слоты по GRAPH_SLOT_ENTRIES записей, выравнивание 1024 Б — годится для
/// динамических offset'ов биндинга cull.
pub fn cull_graph_words_base(mesh_count: u64) -> u64 {
    cull_trans_list_base(mesh_count) + cull_list_words(mesh_count)
}
/// Максимум дро-бакетов (вариант × меш × значения параметров) граф-
/// инстансов за кадр. SG8: бакет ключуется и значениями параметров
/// (params_key), бакетов стало больше — 128.
pub const MAX_GRAPH_DRAWS: usize = 128;
/// Страниц параметров под пост-цепочку (SG8): после слотов surface/glass.
pub const SG_POST_PARAM_PAGES: usize = 16;
/// Максимум compute-графов в стеке сцены (SG15): страниц параметров под них
/// заложено в graph_params_buffer сразу за пост-цепочкой.
pub const MAX_SG_COMPUTE_STACK: usize = 8;
/// Всего страниц буфера параметров графов (16 × vec4 = 256 Б каждая).
pub const SG_PARAMS_PAGES: usize = MAX_GRAPH_DRAWS + SG_POST_PARAM_PAGES + MAX_SG_COMPUTE_STACK;
/// Страница параметров sky-графа: последняя из пост-региона (compute-стек
/// начинается со следующей — коллизий нет).
pub const SG_SKY_PARAM_PAGE: usize = MAX_GRAPH_DRAWS + SG_POST_PARAM_PAGES - 1;
/// Разрешение equirect-бейка sky-графа.
pub const SKY_BAKE_WIDTH: u32 = 2048;
pub const SKY_BAKE_HEIGHT: u32 = 1024;
/// Байт-смещение страницы параметров (выравнивание динамического offset'а
/// uniform — 256 Б).
pub fn sg_params_page_offset(page: usize) -> u32 {
    (page * crate::shader_graph::SG_PARAMS_PAGE_FLOATS * 4) as u32
}
/// Размер окна биндинга страницы параметров (256 Б).
const SG_PARAMS_PAGE_BYTES: u64 = crate::shader_graph::SG_PARAMS_PAGE_FLOATS as u64 * 4;
/// Записей инстансов в одном слоте граф-списка (1 КБ).
pub const GRAPH_SLOT_ENTRIES: u64 = 256;
/// Смещение в байтах слота k региона граф-списков.
pub fn cull_graph_slot_bytes(mesh_count: u64, slot: usize) -> u32 {
    ((cull_graph_words_base(mesh_count) + slot as u64 * GRAPH_SLOT_ENTRIES) * 4) as u32
}
/// Аргументы (opaque+trans) + списки ×2 + регион граф-списков.
pub fn cull_buffer_size(mesh_count: u64) -> u64 {
    (cull_graph_words_base(mesh_count) + MAX_GRAPH_DRAWS as u64 * GRAPH_SLOT_ENTRIES) * 4
}
/// Слов в буфере до конца аргументов: заголовок + аргументы opaque+trans.
pub fn cull_header_args_words(mesh_count: u64) -> u64 {
    cull_trans_args_base(mesh_count) + cull_args_words(mesh_count)
}

/// Теневые объёмы (38c): 4 каскада CSM, с 38d ещё 36 граней точечных.
pub const MAX_SHADOW_VOLUMES: u64 = 40;
/// Слотов (меш×секция) в теневом cull-буфере, суммарно на кадр (зеркалит
/// shaders/shadow_cull.wgsl). Динамический кап: память буфера не зависит
/// от числа секций контента — Sponza (103 секции) и листва (2) живут в
/// одном буфере.
pub const MAX_SHADOW_SLOTS: u64 = 1024;
/// Реальных секций меша в теневом пассе; последний слот меша —
/// whole-диапазон (весь уровень): туда падают whole-mesh кастеры (SG) и
/// секции сверх капа.
pub const MAX_SHADOW_SECTIONS_PER_MESH: usize = 128;
/// Ёмкость списка кастеров на (объём, слот), слов u32 (512 Б; шаг кратен
/// 256 Б — динамические offset'ы биндинга живы).
pub const SHADOW_LIST_CAP: u64 = 128;
/// Теневые слоты меша: реальные секции (кап 128) + whole-слот.
pub fn shadow_mesh_slots(surface_count: usize) -> u64 {
    (surface_count.min(MAX_SHADOW_SECTIONS_PER_MESH) as u64) + 1
}
/// Раскладка shadow_cull-буфера (зеркалит shaders/shadow_cull.wgsl):
/// заголовок [0]=volume_count, [1]=live, [2]=mesh_count, [3]=total_slots,
/// дальше таблица section_base (префикс теневых слотов по мешам,
/// mesh_count+1 слов), 256Б-выровненные indirect-аргументы (по 8 слов на
/// (объём, слот)), за ними 256Б-выровненные списки кастеров. Слот меша —
/// секция со своим диапазоном индексов и материалами; whole-слот — весь
/// уровень (пер-section тени листвы 41c + whole-mesh кастеры).
/// Слово section_base меша m в заголовке.
pub fn shadow_section_base_word(mesh: u64) -> u64 {
    4 + mesh
}
/// Слово-база аргументов: конец заголовка с таблицей баз, выравнивание
/// до UNIFORM_SLOT_BYTES (64 слова).
pub fn shadow_args_base(mesh_count: u64) -> u64 {
    (4 + mesh_count + 1).next_multiple_of(UNIFORM_SLOT_BYTES / 4)
}
/// Слово-слот indirect-аргумента (объём v, слот s): объём-мажорные блоки
/// по total_slots — уникальность (v, slot) при любом числе слотов (кап
/// 1024 больше 40, поэтому шаг = total_slots, не MAX_SHADOW_VOLUMES).
pub fn shadow_args_slot(v: u64, slot: u64, mesh_count: u64, total_slots: u64) -> u64 {
    shadow_args_base(mesh_count) + (v * total_slots + slot) * CULL_ARGS_STRIDE
}
/// Слово-база списков: конец аргументов ВСЕХ 40 объёмов, выравнивание до
/// UNIFORM_SLOT_BYTES (64 слова).
pub fn shadow_list_base(mesh_count: u64, total_slots: u64) -> u64 {
    (shadow_args_base(mesh_count) + MAX_SHADOW_VOLUMES * total_slots * CULL_ARGS_STRIDE)
        .next_multiple_of(UNIFORM_SLOT_BYTES / 4)
}
/// Слово-смещение списка (объём v, слот s).
pub fn shadow_list_slot(v: u64, slot: u64, mesh_count: u64, total_slots: u64) -> u64 {
    shadow_list_base(mesh_count, total_slots) + (v * total_slots + slot) * SHADOW_LIST_CAP
}
/// Байт-смещение indirect-аргумента (для draw_indexed_indirect).
pub fn shadow_args_bytes(v: u64, slot: u64, mesh_count: u64, total_slots: u64) -> u64 {
    shadow_args_slot(v, slot, mesh_count, total_slots) * 4
}
/// Байт-смещение списка (динамический offset биндинга b2 vs_shadow).
pub fn shadow_list_bytes(v: u64, slot: u64, mesh_count: u64, total_slots: u64) -> u32 {
    (shadow_list_slot(v, slot, mesh_count, total_slots) * 4) as u32
}
/// Аргументы всех объёмов на максимум слотов + списки всех объёмов.
pub fn shadow_cull_buffer_size(mesh_count: u64) -> u64 {
    (shadow_list_base(mesh_count, MAX_SHADOW_SLOTS)
        + MAX_SHADOW_VOLUMES * MAX_SHADOW_SLOTS * SHADOW_LIST_CAP)
        * 4
}
/// Вместимость списка SSR-промахов (1080p; фаза 5c) — буфер статический.
pub const SSR_MISS_CAP: u64 = 2_073_600;
/// Workgroup path tracer'а (зеркалит shaders/pathtrace.wgsl).
pub const PT_WORKGROUP: u32 = 8;
/// Размер накопителя path tracer'а: пиксель = vec4f (rgb-сумма, счётчик).
pub fn pt_accum_size(internal: (u32, u32)) -> u64 {
    internal.0.max(1) as u64 * internal.1.max(1) as u64 * 16
}
/// Cascade view-proj: одна mat4.
pub const SHADOW_VP_SIZE: u64 = 64;
/// Декаль (50a): model + inv_model + color_alpha + params + layers.
pub const DECAL_RECORD_SIZE: u64 = 176;
/// Срезов по глубине в froxel-объёме тумана.
pub const FOG_SLICES: u32 = 64;
/// Экранных пикселей на фроксель по XY.
pub const FOG_TILE: u32 = 16;

/// Модули, доступные шейдерам для `#import "имя.wgsl"` (имя → исходник).
/// Общие структуры/функции живут в shaders/common.wgsl; здесь они лишь
/// вкомпиливаются в бинарник — wgpu не имеет своего include-механизма.
/// pub(crate): universal-импортёр (SG20a) раскрывает импорты с картой
/// смещений строк — ошибки lowering указывают строки ИСХОДНИКА.
pub(crate) const SHADER_MODULES: &[(&str, &str)] = &[
    ("common.wgsl", include_str!("../../../shaders/common.wgsl")),
    (
        "objects.wgsl",
        include_str!("../../../shaders/objects.wgsl"),
    ),
    (
        "proxies.wgsl",
        include_str!("../../../shaders/proxies.wgsl"),
    ),
    (
        "probes.wgsl",
        include_str!("../../../shaders/probes.wgsl"),
    ),
];

/// Разрешает директивы `#import "имя.wgsl"`: подставляет текст модуля вместо
/// строки директивы. Include-once — повторный импорт того же файла
/// пропускается (это же разрывает циклы). Раскрытие рекурсивное.
pub(crate) fn resolve_imports(src: &str) -> String {
    try_resolve_imports(src).unwrap_or_else(|e| panic!("shader #import: {e}"))
}

/// Не-паникующий вариант для пользовательских входов (SG16): рукописный
/// шейдер с неизвестным `#import` — ошибка валидации, а не падение кадра.
pub(crate) fn try_resolve_imports(src: &str) -> Result<String, String> {
    let mut out = String::with_capacity(src.len() * 2);
    try_expand_imports(src, &mut out, &mut std::collections::HashSet::new())?;
    Ok(out)
}

fn try_expand_imports(
    src: &str,
    out: &mut String,
    seen: &mut std::collections::HashSet<&'static str>,
) -> Result<(), String> {
    for line in src.lines() {
        let Some(name) = line.trim_start().strip_prefix("#import ") else {
            out.push_str(line);
            out.push('\n');
            continue;
        };
        let name = name.trim().trim_matches('"');
        let Some((module_name, module_src)) = SHADER_MODULES.iter().find(|(n, _)| *n == name)
        else {
            return Err(format!(
                "неизвестный модуль {name:?} (доступны common/objects/proxies)"
            ));
        };
        if seen.insert(module_name) {
            try_expand_imports(module_src, out, seen)?;
        }
    }
    Ok(())
}

fn shader(device: &Device, label: &str, src: &str) -> wgpu::ShaderModule {
    let resolved = resolve_imports(src);
    device.create_shader_module(ShaderModuleDescriptor {
        label: Some(label),
        source: ShaderSource::Wgsl(std::borrow::Cow::Owned(resolved)),
    })
}

/// Синхронный сбор ошибки error scope (SG16, compile_raw_variant). Валидация
/// wgpu происходит на create_* сразу, так что future готов на первом опросе;
/// Pending — добираем device.poll. Не дождались — None: остаётся страховка
/// статических проверок shader_code.
fn captured_validation_error(device: &Device, guard: wgpu::ErrorScopeGuard) -> Option<String> {
    use std::future::Future;
    use std::sync::Arc;
    use std::task::{Context, Poll, Wake, Waker};
    struct NoopWake;
    impl Wake for NoopWake {
        fn wake(self: Arc<Self>) {}
    }
    let waker = Waker::from(Arc::new(NoopWake));
    let mut future = Box::pin(guard.pop());
    let mut cx = Context::from_waker(&waker);
    for _ in 0..2 {
        match future.as_mut().poll(&mut cx) {
            Poll::Ready(error) => return error.map(|e| e.to_string()),
            Poll::Pending => {
                let _ = device.poll(wgpu::PollType::Poll);
            }
        }
    }
    None
}

/// Начальное состояние автоэкспозиции: adapted = 1.0 (нейтраль первого кадра).
fn exposure_buffer_mapped_init(buffer: &Buffer) {
    let mut data = buffer.get_mapped_range_mut(0..16).unwrap();
    data.copy_from_slice(&[1.0f32.to_ne_bytes(), [0; 4], [0; 4], [0; 4]].concat());
    drop(data);
    buffer.unmap();
}

fn uniform_buffer(device: &Device, label: &str, size: u64) -> Buffer {
    device.create_buffer(&BufferDescriptor {
        label: Some(label),
        size,
        usage: BufferUsages::UNIFORM | BufferUsages::COPY_DST,
        mapped_at_creation: false,
    })
}

fn rt_texture(
    device: &Device,
    label: &str,
    format: TextureFormat,
    size: (u32, u32),
    extra_usage: TextureUsages,
) -> (Texture, TextureView) {
    let texture = device.create_texture(&TextureDescriptor {
        label: Some(label),
        size: Extent3d {
            width: size.0.max(1),
            height: size.1.max(1),
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: TextureDimension::D2,
        format,
        usage: TextureUsages::RENDER_ATTACHMENT | TextureUsages::TEXTURE_BINDING | extra_usage,
        view_formats: &[],
    });
    let view = texture.create_view(&TextureViewDescriptor::default());
    (texture, view)
}

/// 3D-текстура froxel-объёма тумана.
fn fog_volume(device: &Device, size: (u32, u32)) -> (Texture, TextureView, (u32, u32, u32)) {
    let grid = (
        size.0.max(1).div_ceil(FOG_TILE),
        size.1.max(1).div_ceil(FOG_TILE),
        FOG_SLICES,
    );
    let texture = device.create_texture(&TextureDescriptor {
        label: Some("fog volume"),
        size: Extent3d {
            width: grid.0,
            height: grid.1,
            depth_or_array_layers: grid.2,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: TextureDimension::D3,
        format: gbuffer_spec::LIGHT_BUFFER_FORMAT,
        usage: TextureUsages::TEXTURE_BINDING | TextureUsages::STORAGE_BINDING,
        view_formats: &[],
    });
    let view = texture.create_view(&TextureViewDescriptor {
        dimension: Some(TextureViewDimension::D3),
        ..Default::default()
    });
    (texture, view, grid)
}

/// Цветные/depth таргеты кадра (пересоздаются при ресайзе).
pub struct RenderTargets {
    pub size: (u32, u32),
    /// Полный размер вывода (свопчейн); отличается от size при апскейле.
    pub full_size: (u32, u32),
    pub light_buffer: TextureView,
    pub gbuffer0: TextureView,
    /// Текстура gbuffer0 (источник копии для декалей).
    pub gbuffer0_tex: Texture,
    pub gbuffer1: TextureView,
    /// Текстура gbuffer1 (диагностика: CPU-реплей SSAO; источник копии декалей).
    pub gbuffer1_tex: Texture,
    pub gbuffer2: TextureView,
    /// Текстура gbuffer2 (источник копии для декалей).
    pub gbuffer2_tex: Texture,
    /// Копии GBuffer0/1/2 (50a): декаль читает прежние значения каналов и
    /// лерпит сама — у пайплайна декалей blend выключен, флаги каналов
    /// дают честное «не трогать». (текстура, view); пересоздаются при ресайзе.
    pub decal_copies: [(Texture, TextureView); 3],
    pub depth: TextureView,
    /// Текстура главной глубины (диагностика: CPU-реплей SSAO).
    pub depth_tex: Texture,
    /// SSAO/GTAO-выход (денойзенный AO, 1 = открыто); пишется compute-пассом
    /// gtao (storage), читается deferred_light/композитом/gi_apply.
    pub ssao: TextureView,
    /// Сырой интеграл GTAO (вход денойза) и его ping-pong.
    pub ao_raw: TextureView,
    pub ao_hist: TextureView,
    /// Цепочка стека compute-графов (SG15): ping-pong storage-таргеты,
    /// последний граф стека пишет в ssao мимо них.
    pub sg_chain: [TextureView; 2],
    /// Velocity (RG16F): NDC-дельта кадра, вход TAA.
    pub velocity: TextureView,
    /// Material Mask (R32U): бит 0 — биты юзерских пост-эффектов (Unigine),
    /// биты 1..31 — хэш id объекта (mesh.wgsl).
    pub mask: TextureView,
    /// Текстура маски (источник копии истории id — passes/pathtrace.rs).
    pub mask_tex: Texture,
    /// Сцена с SSR (вход тумана).
    pub reflect: TextureView,
    /// Копия LightBuffer до стекла (сэмпл forward-пасса прозрачных —
    /// сам attachment сэмплить нельзя; обновляется блитом перед forward).
    pub scene_color: TextureView,
    /// Косинус-иррадианс SSRTGI (¼ разрешения).
    pub gi: TextureView,
    /// Текстура gi (источник копии истории — passes/gi.rs).
    pub gi_tex: Texture,
    /// Временнóй накопитель SSRTGI: копия gi прошлого кадра (rgb = среднее,
    /// w = счётчик кадров), читается gi_trace (блендинг — accumulate_gi).
    pub gi_hist: TextureView,
    /// Текстура накопителя (приёмник копии).
    pub gi_hist_tex: Texture,
    /// Сцена с SSR + GI (вход тумана).
    pub gi_applied: TextureView,
    /// Результат композита после CAS/RCAS (вход FSR EASU при апскейле).
    pub sharpened: TextureView,
    /// Апскейл полного размера (фаза 5: выход FSR EASU, вход RCAS).
    pub upscaled: TextureView,
    /// Маска SSR-промахов для BVH-фолбэка (фаза 5c).
    pub ssr_miss: TextureView,
    /// Мягкие тени Tiny Glade (фаза 5b): сырой марч и ping-pong истории.
    pub shadow_vis: TextureView,
    pub shadow_hist_a: TextureView,
    pub shadow_hist_b: TextureView,
    /// Промежуточный буфер сепарабельного blur поля видимости (vis→tmp→vis).
    pub shadow_blur_tmp: TextureView,
    /// Path tracer (фаза 5d): HDR-среднее кадра — storage-запись кернела,
    /// чтение композита (mode 18).
    pub pt_display: TextureView,
    /// Пост-полировка накопителя (фаза 5h B): pol_b читают composite/
    /// indirect_apply по флагу frame.shadows.w, pol_a — царапина цепочки.
    pub pt_display_pol_a: TextureView,
    pub pt_display_pol_b: TextureView,
    /// История глубины накопителя PT: глубина ПРОШЛОГО кадра (снимок g_depth
    /// делается в конце кадра — passes/pathtrace.rs). Валидация «information
    /// lost» по прошлому кадру ловит дисокклюзию за движущимся объектом.
    pub pt_depth_hist: TextureView,
    /// Текстура истории глубины (ручка для копии g_depth).
    pub pt_depth_hist_tex: Texture,
    /// История маски (id-хэши объектов): снимок rt.mask в конце кадра —
    /// passes/pathtrace.rs. Несовпадение id в репроецированном пикселе —
    /// чужая история (silhouette-ghost: глубина+нормаль у контуров проходят).
    pub pt_id_hist: TextureView,
    /// Текстура истории маски (ручка для копии rt.mask).
    pub pt_id_hist_tex: Texture,
    /// Прошлокадровые снимки глубины и маски для дисокклюзионной валидации
    /// TAA (свои, не pt_*_hist: те к моменту TAA-стадии уже перезаписаны
    /// текущим кадром). Копии в конце TAA-стадии — passes/taa.rs.
    pub taa_depth_hist: TextureView,
    pub taa_depth_hist_tex: Texture,
    pub taa_id_hist: TextureView,
    pub taa_id_hist_tex: Texture,
    /// Сырой сэмпл текущего кадра — не текстура, а storage-буфер в
    /// FrameResources (`pt_sample`): текстуру нельзя записать и прочитать
    /// в одном кадре (wgpu STORAGE_WRITE_ONLY эксклюзивен).
    /// Сцена с туманом — вход TAA.
    pub fogged: TextureView,
    /// Маска выделения редактора (контур Unity-стиля, passes/outline.rs):
    /// заливка выделенных инстансов, затем поиск края.
    pub selection_mask: TextureView,
    /// TAA ping-pong (RGBA16F ×2).
    pub taa_a: TextureView,
    pub taa_b: TextureView,
    /// Промежуточный sRGB-таргет композита (читается blit-стадией).
    pub intermediate: TextureView,
    /// Шейдер-графы (SG4): ping-pong цепочки пост-эффектов; последний граф
    /// пишет light_buffer, эти двое — промежуточные шаги.
    pub post_a: TextureView,
    pub post_b: TextureView,
    /// Bloom (пост-стек Beautify): пирамида даунсемплов ½…1/32 (down[0] —
    /// самый широкий) и прогрессивный апсемпл 1/16…½ (up[0] — самый узкий,
    /// up[последний] — ½-res, его читает композит).
    pub bloom_down: [TextureView; BLOOM_DOWN_LEVELS],
    pub bloom_up: [TextureView; BLOOM_UP_LEVELS],
    /// Lens flares (Beautify): ¼-res аддитивный пасс (anamorphic + sun).
    pub flares: TextureView,
    /// Пирамида глубины (этап 34b, debug DepthPyramid): R32Float mip-цепочка
    /// (r16float — не storage-формат), сид из главной глубины + max 2×2.
    pub depth_pyramid: TextureView,
    /// Пер-уровневые view пирамиды: reads[i] — чтение уровня i (даунсемпл и
    /// композит), writes[i] — storage-запись уровня i.
    pub depth_pyramid_reads: Vec<TextureView>,
    pub depth_pyramid_writes: Vec<TextureView>,
    /// Число уровней пирамиды, включая сид (минимум 4 — композит читает мип 3).
    pub depth_pyramid_levels: u32,
    #[allow(dead_code)]
    keep_alive: Vec<Texture>,
    /// Ручки таргетов для readback-миниатюр панели «Конвейер» (RG-d):
    /// (метка, текстура, формат, размер). Метки совпадают с label таргетов.
    pub readback: Vec<(String, Texture, TextureFormat, (u32, u32))>,
}

impl RenderTargets {
    /// Ручка таргета для readback-миниатюры (RG-d): метки — label таргетов
    /// ("light buffer", "gbuffer0", "depth", "taa a"…).
    pub fn readback_source(&self, label: &str) -> Option<(Texture, TextureFormat, (u32, u32))> {
        self.readback
            .iter()
            .find(|(l, ..)| l == label)
            .map(|(_, t, f, s)| (t.clone(), *f, *s))
    }

    fn new(
        device: &Device,
        target_format: TextureFormat,
        internal: (u32, u32),
        full: (u32, u32),
    ) -> Self {
        let mut keep_alive = Vec::with_capacity(12);
        // Readback-миниатюры (RG-d): COPY_SRC у всех цветовых таргетов;
        // RefCell — make_at держит borrow до последнего вызова, прямые
        // регистрации (depth/gbuffer1/ssao/PT/GI/отражения) мешают ему.
        let readback_cell =
            std::cell::RefCell::new(Vec::<(String, Texture, TextureFormat, (u32, u32))>::new());
        let mut make_at = |label: &str, format: TextureFormat, size: (u32, u32)| {
            let (texture, view) = rt_texture(device, label, format, size, TextureUsages::COPY_SRC);
            readback_cell
                .borrow_mut()
                .push((label.to_string(), texture.clone(), format, size));
            keep_alive.push(texture);
            view
        };
        // Bloom-пирамида: down[i] = ½^(i+1) внутреннего размера (½…1/32),
        // up[j] вдвое шире up[j-1] (1/16…½); минимум 1×1 — мелкие окна не
        // должны ломать создание. Имена таргетов исторические (d0…d4, u3…u0).
        let half = (internal.0.max(2) / 2, internal.1.max(2) / 2);
        let bloom_down: [TextureView; BLOOM_DOWN_LEVELS] = std::array::from_fn(|i| {
            let div = 1u32 << i;
            make_at(
                &format!("bloom d{i}"),
                gbuffer_spec::LIGHT_BUFFER_FORMAT,
                (half.0 / div, half.1 / div),
            )
        });
        let bloom_up: [TextureView; BLOOM_UP_LEVELS] = std::array::from_fn(|j| {
            let div = 1u32 << (BLOOM_UP_LEVELS - 1 - j);
            make_at(
                &format!("bloom u{}", BLOOM_UP_LEVELS - 1 - j),
                gbuffer_spec::LIGHT_BUFFER_FORMAT,
                (half.0 / div, half.1 / div),
            )
        });
        let flares = make_at(
            "lens flares",
            gbuffer_spec::LIGHT_BUFFER_FORMAT,
            (half.0 / 2, half.1 / 2),
        );
        let mut make = |label: &str, format: TextureFormat| make_at(label, format, internal);
        let light_buffer = make("light buffer", gbuffer_spec::LIGHT_BUFFER_FORMAT);
        // GBuffer0 напрямую: нужна ручка текстуры как источник копии декалей.
        let (gbuffer0_tex, gbuffer0) = rt_texture(
            device,
            "gbuffer0",
            gbuffer_spec::GBUFFER_FORMATS[0],
            internal,
            TextureUsages::COPY_SRC,
        );
        readback_cell.borrow_mut().push((
            "gbuffer0".into(),
            gbuffer0_tex.clone(),
            gbuffer_spec::GBUFFER_FORMATS[0],
            internal,
        ));
        // GBuffer1 напрямую: нужна ручка текстуры для дампа нормалей.
        let (gbuffer1_tex, gbuffer1) = rt_texture(
            device,
            "gbuffer1",
            gbuffer_spec::GBUFFER_FORMATS[1],
            internal,
            TextureUsages::COPY_SRC,
        );
        readback_cell.borrow_mut().push((
            "gbuffer1".into(),
            gbuffer1_tex.clone(),
            gbuffer_spec::GBUFFER_FORMATS[1],
            internal,
        ));
        let (gbuffer2_tex, gbuffer2) = rt_texture(
            device,
            "gbuffer2",
            gbuffer_spec::GBUFFER_FORMATS[2],
            internal,
            TextureUsages::COPY_SRC,
        );
        readback_cell.borrow_mut().push((
            "gbuffer2".into(),
            gbuffer2_tex.clone(),
            gbuffer_spec::GBUFFER_FORMATS[2],
            internal,
        ));
        // Копии GBuffer для декалей (50a): не рендер-таргеты — приёмник
        // копии + сэмплирование фрагментным шейдером декалей.
        let decal_copies = [0, 1, 2].map(|i| {
            let texture = device.create_texture(&TextureDescriptor {
                label: Some(&format!("decal copy gbuffer{i}")),
                size: Extent3d {
                    width: internal.0.max(1),
                    height: internal.1.max(1),
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: TextureDimension::D2,
                format: gbuffer_spec::GBUFFER_FORMATS[i],
                usage: TextureUsages::COPY_DST | TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
            });
            let view = texture.create_view(&TextureViewDescriptor::default());
            (texture, view)
        });
        // Глубина создаётся напрямую (не через make): нужна ручка текстуры
        // для дампа/CPU-реплея, а make отдаёт только view. Живёт в поле
        // depth_tex, keep_alive не нужен.
        let (depth_tex, depth) = rt_texture(
            device,
            "depth",
            gbuffer_spec::DEPTH_FORMAT,
            internal,
            TextureUsages::COPY_SRC,
        );
        readback_cell.borrow_mut().push((
            "depth".into(),
            depth_tex.clone(),
            gbuffer_spec::DEPTH_FORMAT,
            internal,
        ));
        // SSAO/GTAO: storage-запись compute-пассом gtao (R8 не бывает
        // storage-форматом), чтение потребителями — всегда канал .r.
        // Текстуры копятся в defer_keep: замыкание make_at держит mutable
        // borrow keep_alive до последнего вызова.
        let mut defer_keep = Vec::with_capacity(3);
        let (ssao_tex, ssao) = rt_texture(
            device,
            "ssao",
            TextureFormat::Rgba8Unorm,
            internal,
            TextureUsages::STORAGE_BINDING | TextureUsages::COPY_SRC,
        );
        readback_cell.borrow_mut().push((
            "ssao".into(),
            ssao_tex.clone(),
            TextureFormat::Rgba8Unorm,
            internal,
        ));
        defer_keep.push(ssao_tex);
        let (ao_raw_tex, ao_raw) = rt_texture(
            device,
            "ao raw",
            TextureFormat::Rgba8Unorm,
            internal,
            TextureUsages::STORAGE_BINDING,
        );
        defer_keep.push(ao_raw_tex);
        let (ao_hist_tex, ao_hist) = rt_texture(
            device,
            "ao hist",
            TextureFormat::Rgba8Unorm,
            internal,
            TextureUsages::STORAGE_BINDING,
        );
        defer_keep.push(ao_hist_tex);
        // Цепочка стека compute-графов (SG15): storage-запись + чтение
        // следующим графом (chain_in — textureLoad).
        let sg_chain_tex: [Texture; 2] = std::array::from_fn(|i| {
            let (tex, _view) = rt_texture(
                device,
                &format!("sg chain {i}"),
                TextureFormat::Rgba8Unorm,
                internal,
                TextureUsages::STORAGE_BINDING | TextureUsages::TEXTURE_BINDING,
            );
            tex
        });
        defer_keep.extend(sg_chain_tex.iter().cloned());
        let sg_chain = std::array::from_fn(|i| sg_chain_tex[i].create_view(&Default::default()));
        let velocity = make("velocity", gbuffer_spec::VELOCITY_FORMAT);
        // Material-маска напрямую: ручка текстуры — источник копии истории id
        // (pt_id_hist, passes/pathtrace.rs).
        let (mask_tex, mask) = rt_texture(
            device,
            "material mask",
            TextureFormat::R32Uint,
            internal,
            TextureUsages::COPY_SRC,
        );
        let fogged = make("fogged", gbuffer_spec::LIGHT_BUFFER_FORMAT);
        // Маска выделения редактора (контур Unity-стиля): заливка
        // выделенных инстансов, поверх — поиск края (passes/outline.rs).
        let selection_mask = make("selection mask", TextureFormat::R8Unorm);
        let taa_a = make("taa a", gbuffer_spec::LIGHT_BUFFER_FORMAT);
        let taa_b = make("taa b", gbuffer_spec::LIGHT_BUFFER_FORMAT);
        let intermediate = make("intermediate", target_format);
        let post_a = make("post graph a", gbuffer_spec::LIGHT_BUFFER_FORMAT);
        let post_b = make("post graph b", gbuffer_spec::LIGHT_BUFFER_FORMAT);
        let sharpened = make("sharpened", target_format);
        let ssr_miss = make("ssr miss", TextureFormat::R8Unorm);
        let shadow_vis = make("shadow vis", TextureFormat::R8Unorm);
        let shadow_hist_a = make("shadow hist a", TextureFormat::R8Unorm);
        let shadow_hist_b = make("shadow hist b", TextureFormat::R8Unorm);
        let shadow_blur_tmp = make("shadow blur tmp", TextureFormat::R8Unorm);
        // Path tracer: storage-запись + сэмплирование композитом.
        let (pt_display_tex, pt_display) = rt_texture(
            device,
            "pt display",
            TextureFormat::Rgba16Float,
            internal,
            TextureUsages::STORAGE_BINDING | TextureUsages::COPY_SRC,
        );
        // Пост-полировка накопителя (фаза 5h, этап B): pt_display → pol_a →
        // pol_b шагами 4/8; composite/indirect_apply читают pol_b по флагу
        // frame.shadows.w.
        let (pt_display_pol_a_tex, pt_display_pol_a) = rt_texture(
            device,
            "pt display polish a",
            TextureFormat::Rgba16Float,
            internal,
            TextureUsages::STORAGE_BINDING,
        );
        let (pt_display_pol_b_tex, pt_display_pol_b) = rt_texture(
            device,
            "pt display polish b",
            TextureFormat::Rgba16Float,
            internal,
            TextureUsages::STORAGE_BINDING | TextureUsages::COPY_SRC,
        );
        // Апскейл-таргет — полного размера окна (фаза 5, FSR EASU).
        let upscaled = make_at("upscaled", target_format, full);
        readback_cell.borrow_mut().push((
            "pt display".into(),
            pt_display_tex.clone(),
            TextureFormat::Rgba16Float,
            internal,
        ));
        readback_cell.borrow_mut().push((
            "pt display polish b".into(),
            pt_display_pol_b_tex.clone(),
            TextureFormat::Rgba16Float,
            internal,
        ));
        keep_alive.push(pt_display_tex);
        keep_alive.push(pt_display_pol_a_tex);
        keep_alive.push(pt_display_pol_b_tex);
        keep_alive.extend(defer_keep);
        // История глубины накопителя PT. Нулевой init: z=0 → класс неба — на
        // первом кадре (и после ресайза) валидация геометрии честно провалится
        // и пиксель начнёт с чистого сэмпла. Ручка текстуры живёт в поле
        // (копия g_depth в конце кадра — passes/pathtrace.rs), keep_alive не
        // нужен.
        let (pt_depth_hist_tex, pt_depth_hist) = rt_texture(
            device,
            "pt depth history",
            gbuffer_spec::DEPTH_FORMAT,
            internal,
            TextureUsages::COPY_DST | TextureUsages::TEXTURE_BINDING,
        );
        // История маски (id-хэши объектов): нулевой init — id=0 ни с чем не
        // совпадёт, на первом кадре (и после ресайза) пиксель начнёт с чистого
        // сэмпла. Копия rt.mask в конце кадра — passes/pathtrace.rs.
        let (pt_id_hist_tex, pt_id_hist) = rt_texture(
            device,
            "pt id history",
            TextureFormat::R32Uint,
            internal,
            TextureUsages::COPY_DST | TextureUsages::TEXTURE_BINDING,
        );
        // Прошлокадровые снимки для валидации TAA (копии в конце TAA-стадии —
        // passes/taa.rs). Нулевой init: id=0/небо-глубина — первый кадр и
        // ресайз дают честный сброс истории.
        let (taa_depth_hist_tex, taa_depth_hist) = rt_texture(
            device,
            "taa depth history",
            gbuffer_spec::DEPTH_FORMAT,
            internal,
            TextureUsages::COPY_DST | TextureUsages::TEXTURE_BINDING,
        );
        let (taa_id_hist_tex, taa_id_hist) = rt_texture(
            device,
            "taa id history",
            TextureFormat::R32Uint,
            internal,
            TextureUsages::COPY_DST | TextureUsages::TEXTURE_BINDING,
        );
        // (сырой сэмпл кадра живёт буфером pt_sample в FrameResources)
        // reflect: рендер-таргет SSR и storage-запись BVH-фолбэка (фаза 5c).
        let (reflect_tex, reflect) = rt_texture(
            device,
            "reflect",
            gbuffer_spec::LIGHT_BUFFER_FORMAT,
            internal,
            TextureUsages::STORAGE_BINDING | TextureUsages::COPY_SRC,
        );
        readback_cell.borrow_mut().push((
            "reflect".into(),
            reflect_tex.clone(),
            gbuffer_spec::LIGHT_BUFFER_FORMAT,
            internal,
        ));
        keep_alive.push(reflect_tex);
        // Копия сцены для сэмплирования forward-пассом стекла.
        let (scene_color_tex, scene_color) = rt_texture(
            device,
            "scene color",
            gbuffer_spec::LIGHT_BUFFER_FORMAT,
            internal,
            TextureUsages::RENDER_ATTACHMENT | TextureUsages::COPY_SRC,
        );
        readback_cell.borrow_mut().push((
            "scene color".into(),
            scene_color_tex.clone(),
            gbuffer_spec::LIGHT_BUFFER_FORMAT,
            internal,
        ));
        keep_alive.push(scene_color_tex);
        // GI: ¼-разрешение (замыкание make уже неактивно).
        let (gi, gi_tex, gi_hist, gi_hist_tex, gi_applied) = {
            let gi_size = (internal.0.max(4) / 4, internal.1.max(4) / 4);
            let (gi_tex, gi_view) = rt_texture(
                device,
                "gi irradiance",
                gbuffer_spec::LIGHT_BUFFER_FORMAT,
                gi_size,
                TextureUsages::COPY_SRC,
            );
            // Временнóй накопитель: копия gi прошлого кадра (¼-размера).
            let (hist_tex, hist_view) = rt_texture(
                device,
                "gi history",
                gbuffer_spec::LIGHT_BUFFER_FORMAT,
                gi_size,
                TextureUsages::COPY_DST,
            );
            let (ap_tex, ap_view) = rt_texture(
                device,
                "gi applied",
                gbuffer_spec::LIGHT_BUFFER_FORMAT,
                internal,
                TextureUsages::COPY_SRC,
            );
            readback_cell.borrow_mut().push((
                "gi irradiance".into(),
                gi_tex.clone(),
                gbuffer_spec::LIGHT_BUFFER_FORMAT,
                gi_size,
            ));
            readback_cell.borrow_mut().push((
                "gi applied".into(),
                ap_tex.clone(),
                gbuffer_spec::LIGHT_BUFFER_FORMAT,
                internal,
            ));
            keep_alive.push(gi_tex.clone());
            keep_alive.push(hist_tex.clone());
            keep_alive.push(ap_tex);
            (gi_view, gi_tex, hist_view, hist_tex, ap_view)
        };
        // Пирамида глубины (этап 34b): уровней floor(log2(min)) + 1, но не
        // меньше 4 — композит читает мип 3 без проверки размера окна.
        let depth_pyramid_levels =
            (u32::BITS - (internal.0.min(internal.1).max(1) - 1).leading_zeros()).max(4);
        let (depth_pyramid, depth_pyramid_reads, depth_pyramid_writes) = {
            let tex = device.create_texture(&TextureDescriptor {
                label: Some("depth pyramid"),
                size: Extent3d {
                    width: internal.0.max(1),
                    height: internal.1.max(1),
                    depth_or_array_layers: 1,
                },
                mip_level_count: depth_pyramid_levels,
                sample_count: 1,
                dimension: TextureDimension::D2,
                format: TextureFormat::R32Float,
                usage: TextureUsages::STORAGE_BINDING | TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
            });
            let mip_view = |level: u32, usage: TextureUsages| {
                tex.create_view(&TextureViewDescriptor {
                    label: Some("depth pyramid mip"),
                    format: Some(TextureFormat::R32Float),
                    dimension: Some(TextureViewDimension::D2),
                    usage: Some(usage),
                    base_mip_level: level,
                    mip_level_count: Some(1),
                    base_array_layer: 0,
                    array_layer_count: Some(1),
                    ..Default::default()
                })
            };
            let views = (
                tex.create_view(&TextureViewDescriptor::default()),
                (0..depth_pyramid_levels)
                    .map(|l| mip_view(l, TextureUsages::TEXTURE_BINDING))
                    .collect(),
                (0..depth_pyramid_levels)
                    .map(|l| mip_view(l, TextureUsages::STORAGE_BINDING))
                    .collect(),
            );
            keep_alive.push(tex);
            views
        };
        Self {
            size: internal,
            full_size: full,
            light_buffer,
            gbuffer0,
            gbuffer0_tex,
            gbuffer1,
            gbuffer1_tex,
            gbuffer2,
            gbuffer2_tex,
            decal_copies,
            depth,
            depth_tex,
            ssao,
            ao_raw,
            ao_hist,
            sg_chain,
            velocity,
            mask,
            mask_tex,
            reflect,
            scene_color,
            gi,
            gi_tex,
            gi_hist,
            gi_hist_tex,
            gi_applied,
            fogged,
            selection_mask,
            taa_a,
            taa_b,
            intermediate,
            post_a,
            post_b,
            bloom_down,
            bloom_up,
            flares,
            depth_pyramid,
            depth_pyramid_reads,
            depth_pyramid_writes,
            depth_pyramid_levels,
            sharpened,
            upscaled,
            ssr_miss,
            shadow_vis,
            shadow_hist_a,
            shadow_hist_b,
            shadow_blur_tmp,
            pt_display,
            pt_display_pol_a,
            pt_display_pol_b,
            pt_depth_hist,
            pt_depth_hist_tex,
            pt_id_hist,
            pt_id_hist_tex,
            taa_depth_hist,
            taa_depth_hist_tex,
            taa_id_hist,
            taa_id_hist_tex,
            keep_alive,
            readback: readback_cell.into_inner(),
        }
    }
}

/// Бинд-группы, зависящие от таргетов (пересоздаются вместе с ними).
struct RtGroups {
    light_a: BindGroup,
    light_b: BindGroup,
    sky: BindGroup,
    /// GTAO: main (raw → ao_raw) и денойз ×2 (ao_raw→ao_hist→ssao).
    gtao_main: BindGroup,
    gtao_denoise_a: BindGroup,
    gtao_denoise_b: BindGroup,
    /// Стек compute-графов (SG15): [чёт, нечет] пинг-понг + [чёт, нечет]
    /// с записью в ssao (последний граф стека).
    sg_compute: [BindGroup; 4],
    ssr: BindGroup,
    gi_trace: BindGroup,
    gi_apply: BindGroup,
    cas: BindGroup,
    /// Рассеяние тумана (compute → объём).
    fog_scatter: BindGroup,
    /// Интеграция тумана (LightBuffer → fogged).
    fog_apply: BindGroup,
    /// TAA с историей в A (выход в B); текущий кадр читает fogged.
    taa_a: BindGroup,
    /// TAA с историей в B (выход в A).
    taa_b: BindGroup,
    /// Композит читает выход TAA = B (пари 0).
    composite_a: BindGroup,
    /// Композит читает выход TAA = A (пари 1).
    composite_b: BindGroup,
    blit: BindGroup,
    /// FSR EASU: читает sharpened (фаза 5).
    easu: BindGroup,
    /// FSR RCAS: читает upscaled (фаза 5).
    rcas: BindGroup,
    /// Теневой марч Tiny Glade (фаза 5b): чтение атласа.
    shadow_march: BindGroup,
    /// Теневой TAA: история в A → выход B.
    shadow_taa_a: BindGroup,
    /// Теневой TAA: история в B → выход A.
    shadow_taa_b: BindGroup,
    /// Blur поля видимости: H читает vis (пишет tmp), V читает tmp (пишет vis).
    shadow_blur_h: BindGroup,
    shadow_blur_v: BindGroup,
    /// SSR-фолбэк (фаза 5c): маска/список/сцена/прокси/reflect-storage.
    ssr_fallback: BindGroup,
    /// Path tracer (фаза 5d/5g): два паритета — 0: история A → пишем B,
    /// 1: история B → пишем A (как taa_a/taa_b).
    pt_a: BindGroup,
    pt_b: BindGroup,
    /// Денойз à-trous по паритету (SVGF-σ из истории): [iter0..iter3,
    /// identity] × {паритет 0, паритет 1}.
    pt_filter: [[BindGroup; 5]; 2],
    /// Пост-полировка: [pt_display→pol_a (шаг 4), pol_a→pol_b (шаг 8)].
    pt_post: [BindGroup; 2],
    /// Непрямое освещение (фаза 5e): накопленное + глубина + сэмплер.
    indirect_apply: BindGroup,
    /// Forward-пасс стекла: инстансы + trans-список + копия сцены + глубина.
    glass: BindGroup,
    /// Копия fogged → scene_color (исходник сэмплирования стекла, bgl_blit).
    scene_color_copy: BindGroup,
    /// Частицы (этап 17): буфер записей + uniform системы + глубина.
    particles: BindGroup,
    /// Bloom (Beautify): down — [0,1] выход TAA по паритету, [2..] мипы
    /// d0..d(BLOOM_DOWN_LEVELS−2); up — (узкий слой, слой своего размера).
    bloom_down: [BindGroup; BLOOM_DOWN_GROUPS],
    bloom_up: [BindGroup; BLOOM_UP_LEVELS],
    /// Автоэкспозиция: [0] пари 0 (src taa_b), [1] пари 1 (src taa_a).
    exposure: [BindGroup; 2],
    /// DoF: [0] пари 0, [1] пари 1.
    dof: [BindGroup; 2],
    /// Lens flares: [0] пари 0, [1] пари 1.
    flares: [BindGroup; 2],
    /// Пирамида глубины (этап 34b): сид g_depth → уровень 0.
    depth_pyramid_seed: BindGroup,
    /// Даунсемпл: [i] читает уровень i-1, пишет уровень i.
    depth_pyramid_down: Vec<BindGroup>,
    /// Декали (50a): storage-массив + копии GBuffer0/1/2.
    decal: BindGroup,
}

/// Лейауты для пересборки rt-групп.
struct RtLayouts<'a> {
    light: &'a BindGroupLayout,
    sky: &'a BindGroupLayout,
    composite: &'a BindGroupLayout,
    blit: &'a BindGroupLayout,
    gtao_main: &'a BindGroupLayout,
    gtao_denoise: &'a BindGroupLayout,
    sg_compute: &'a BindGroupLayout,
    taa: &'a BindGroupLayout,
    fog_scatter: &'a BindGroupLayout,
    fog_apply: &'a BindGroupLayout,
    ssr: &'a BindGroupLayout,
    gi_trace: &'a BindGroupLayout,
    gi_apply: &'a BindGroupLayout,
    cas: &'a BindGroupLayout,
    easu: &'a BindGroupLayout,
    rcas: &'a BindGroupLayout,
    march: &'a BindGroupLayout,
    shadow_taa: &'a BindGroupLayout,
    shadow_blur: &'a BindGroupLayout,
    ssr_fallback: &'a BindGroupLayout,
    pt: &'a BindGroupLayout,
    pt_filter: &'a BindGroupLayout,
    pt_post: &'a BindGroupLayout,
    indirect_apply: &'a BindGroupLayout,
    glass: &'a BindGroupLayout,
    particles: &'a BindGroupLayout,
    bloom: &'a BindGroupLayout,
    exposure: &'a BindGroupLayout,
    dof: &'a BindGroupLayout,
    flares: &'a BindGroupLayout,
    depth_pyramid_seed: &'a BindGroupLayout,
    depth_pyramid_down: &'a BindGroupLayout,
    decal: &'a BindGroupLayout,
}

/// Скомпилированный surface-вариант шейдер-графа (SG2). Ошибка валидации
/// не роняет кадр: вариант рисуется дефолтным gbuffer-пайплайном, текст —
/// в панель редактора.
pub(crate) struct SurfaceVariant {
    pub uid: u64,
    /// Хэш набора статических значений (SG11b): 0 — дефолты.
    pub static_key: u64,
    pub error: Option<String>,
    pub gbuffer: Option<RenderPipeline>,
    pub gbuffer_skinned: Option<RenderPipeline>,
    /// Forward-пайплайн стекла (SG3; только у Glass-графов).
    pub glass: Option<RenderPipeline>,
    /// Fullscreen-пайплайн пост-эффекта (SG4; Post-графы).
    pub post: Option<RenderPipeline>,
    /// Fullscreen-пайплайн бейка неба (класс Sky): радианс → equirect.
    pub sky_bake: Option<RenderPipeline>,
    /// Compute-пайплайн стека сцены (SG15; Compute-графы).
    pub compute: Option<ComputePipeline>,
}

/// Один дро граф-инстансов (SG2) или секций меша (41c): CPU-список в слоте
/// хвоста cull-буфера.
#[derive(Clone, Copy, Debug)]
pub(crate) struct GraphDraw {
    /// Индекс в surface_variants; [`DEFAULT_PIPELINE_VARIANT`] — секция с
    /// дефолтным PBR-пайплайном (41c).
    pub variant: usize,
    pub mesh: u32,
    /// Байт-смещение слота списка — динамический offset биндинга cull.
    pub byte_offset: u32,
    /// Байт-смещение страницы параметров (SG8) — динамический offset
    /// биндинга sg_params.
    pub params_offset: u32,
    pub count: u32,
    /// Диапазон индексов дро (41c): секция из SURF либо весь буфер.
    pub first_index: u32,
    pub index_count: u32,
}

/// Секционный дро с дефолтным PBR-пайплайном (41c): не индекс
/// surface_variants.
pub(crate) const DEFAULT_PIPELINE_VARIANT: usize = usize::MAX;
/// Весь индексный буфер меша — обычный SG-бакет без секций.
pub(crate) const WHOLE_MESH_SECTION: u32 = u32::MAX;

/// Отсечение граней из настроек графа (SG27f); None — без отсечения.
fn sg_cull_mode(c: crate::shader_graph::SgCull) -> Option<Face> {
    match c {
        crate::shader_graph::SgCull::Back => Some(Face::Back),
        crate::shader_graph::SgCull::Front => Some(Face::Front),
        crate::shader_graph::SgCull::Off => None,
    }
}

/// Блендинг цветовой цели из настроек графа (SG27f); Replace — None
/// (wgpu-дефолт без блендинга).
fn sg_blend_state(b: crate::shader_graph::SgBlend) -> Option<BlendState> {
    match b {
        crate::shader_graph::SgBlend::Replace => None,
        crate::shader_graph::SgBlend::Alpha => Some(BlendState::ALPHA_BLENDING),
        crate::shader_graph::SgBlend::Additive => Some(BlendState {
            color: BlendComponent {
                src_factor: BlendFactor::One,
                dst_factor: BlendFactor::One,
                operation: BlendOperation::Add,
            },
            alpha: BlendComponent::OVER,
        }),
    }
}

/// MRT-цели gbuffer-пайплайна (общие дефолтному пути и surface-вариантам).
fn gbuffer_target_states() -> [Option<ColorTargetState>; 6] {
    [
        Some(ColorTargetState {
            format: gbuffer_spec::LIGHT_BUFFER_FORMAT,
            blend: None,
            write_mask: ColorWrites::ALL,
        }),
        Some(ColorTargetState {
            format: gbuffer_spec::GBUFFER_FORMATS[0],
            blend: None,
            write_mask: ColorWrites::ALL,
        }),
        Some(ColorTargetState {
            format: gbuffer_spec::GBUFFER_FORMATS[1],
            blend: None,
            write_mask: ColorWrites::ALL,
        }),
        Some(ColorTargetState {
            format: gbuffer_spec::GBUFFER_FORMATS[2],
            blend: None,
            write_mask: ColorWrites::ALL,
        }),
        Some(ColorTargetState {
            format: gbuffer_spec::VELOCITY_FORMAT,
            blend: None,
            write_mask: ColorWrites::ALL,
        }),
        Some(ColorTargetState {
            format: TextureFormat::R32Uint,
            blend: None,
            write_mask: ColorWrites::ALL,
        }),
    ]
}

/// FNV-1a по байтам (каноничная реализация — [`crate::hash::fnv1a`]).
fn fnv1a(data: &str) -> u64 {
    crate::hash::fnv1a(data.as_bytes())
}

/// Рантайм свободного light-графа (SG21c): пайплайн + бинд-группы 1 по
/// паритету (shadow_vis читает историю shadow TAA своего паритета).
pub struct SgFreeLightPass {
    /// Хэш кодогена: правки графа перекомпилируют пасс.
    hash: u64,
    /// Хэш значений собственных буферов (SG21d): смена = upload без
    /// перекомпиляции пайплайна.
    values_hash: u64,
    pub pipeline: RenderPipeline,
    groups: [BindGroup; 2],
    /// Граф-собственные буферы (SG21d) — держатель живости биндингов.
    #[allow(dead_code)]
    owned: Vec<Buffer>,
}

impl SgFreeLightPass {
    /// Группа 1 по паритету кадра.
    pub fn group(&self, parity: u32) -> &BindGroup {
        if parity.is_multiple_of(2) {
            &self.groups[0]
        } else {
            &self.groups[1]
        }
    }
}

/// Рантайм свободного compute-графа (SG21d): пайплайн + группа 1 шага
/// (chain_out → view цепочки/ssao) + собственные буферы.
pub struct SgFreeComputePass {
    hash: u64,
    values_hash: u64,
    pub pipeline: ComputePipeline,
    pub workgroup: [u32; 3],
    pub group1: BindGroup,
    /// Граф-собственные буферы (имя → буфер) — живость биндингов + upload.
    owned: Vec<(String, Buffer)>,
    /// Пользовательские storage-цели записи (1b) — живость view'ов.
    #[allow(dead_code)]
    owned_tex: Vec<(String, Texture, TextureView)>,
}

pub struct FrameResources {
    // Лейауты (публичные используются тестами/расширениями).
    pub bgl_frame: BindGroupLayout,
    #[allow(dead_code)]
    bgl_geometry: BindGroupLayout,
    #[allow(dead_code)]
    bgl_geometry_sg: BindGroupLayout,
    #[allow(dead_code)]
    bgl_cull_compute: BindGroupLayout,
    bgl_shadow_vp: BindGroupLayout,
    bgl_shadow_cull: BindGroupLayout,
    #[allow(dead_code)]
    bgl_light: BindGroupLayout,
    bgl_sky: BindGroupLayout,
    bgl_composite: BindGroupLayout,
    bgl_bloom: BindGroupLayout,
    bgl_exposure: BindGroupLayout,
    bgl_depth_pyramid_seed: BindGroupLayout,
    bgl_depth_pyramid_down: BindGroupLayout,
    bgl_dof: BindGroupLayout,
    bgl_flares: BindGroupLayout,
    bgl_blit: BindGroupLayout,
    #[allow(dead_code)]
    bgl_sg_post: BindGroupLayout,
    bgl_gtao_main: BindGroupLayout,
    bgl_gtao_denoise: BindGroupLayout,
    bgl_frame_compute: BindGroupLayout,
    bgl_sg_compute: BindGroupLayout,
    bgl_taa: BindGroupLayout,
    bgl_decal: BindGroupLayout, // используется decal_pipeline + группы декалей
    #[allow(dead_code)]
    bgl_fog_scatter: BindGroupLayout,
    bgl_fog_apply: BindGroupLayout,
    bgl_ssr: BindGroupLayout,
    bgl_gi_trace: BindGroupLayout,
    bgl_gi_apply: BindGroupLayout,
    bgl_cas: BindGroupLayout,
    bgl_easu: BindGroupLayout,
    bgl_rcas: BindGroupLayout,
    bgl_shadow_march: BindGroupLayout,
    bgl_shadow_taa: BindGroupLayout,
    bgl_shadow_blur: BindGroupLayout,
    bgl_ssr_fallback: BindGroupLayout,
    bgl_pt: BindGroupLayout,
    bgl_pt_filter: BindGroupLayout,
    bgl_pt_post: BindGroupLayout,
    #[allow(dead_code)]
    bgl_indirect_apply: BindGroupLayout,
    #[allow(dead_code)]
    bgl_glass: BindGroupLayout,
    #[allow(dead_code)]
    bgl_glass_sg: BindGroupLayout,
    #[allow(dead_code)]
    bgl_particles: BindGroupLayout,

    pub shadow_pipeline: RenderPipeline,
    pub gbuffer_pipeline: RenderPipeline,
    /// Скин-варианты (этап 13c): вторая vertex-запись + палитра joint-матриц.
    pub shadow_skinned_pipeline: RenderPipeline,
    pub gbuffer_skinned_pipeline: RenderPipeline,
    /// Material override (этап 34c): та же геометрия, атрибут в LightBuffer.
    pub debug_override_pipeline: RenderPipeline,
    pub debug_override_skinned_pipeline: RenderPipeline,
    /// Wireframe (этап 34d): LineList по edge-индексам, read-only глубина.
    pub debug_wireframe_pipeline: RenderPipeline,
    pub debug_wireframe_skinned_pipeline: RenderPipeline,
    /// Overdraw-хитмапы (этап 34e): аддитивный счёт слоёв в LightBuffer.
    pub debug_overdraw_pipeline: RenderPipeline,
    pub debug_overdraw_skinned_pipeline: RenderPipeline,
    /// Контур выделения (этап 3, Unity-стиль): заливка выделенных в маску.
    pub selection_mask_pipeline: RenderPipeline,
    /// Контур выделения: поиск края маски → оранжевая линия в fogged.
    pub outline_edge_pipeline: RenderPipeline,
    /// Лейаут группы маски (группа пересобирается на ресайзе).
    pub bgl_outline_edge: BindGroupLayout,
    /// Маска выделения кадра (rt.selection_mask + сэмплер-группа).
    pub outline_mask_group: BindGroup,
    /// Сетка земли редактора (этап 24a): CPU-линии, read-only глубина.
    pub grid_pipeline: RenderPipeline,
    /// Вершины сетки (pos+color), перезаписываются каждый кадр из render().
    pub grid_vertex_buffer: Buffer,
    /// Число вершин текущего кадра (0 — пасс не рисует).
    pub grid_vertex_count: u32,
    /// Ёмкость `grid_vertex_buffer` в f32; растёт при необходимости.
    grid_vertex_capacity: u64,
    /// Вспышка полигонов поверхности (клик в «Поверхностях» инспектора):
    /// аддитивный TriangleList в fogged, read-only глубина.
    pub surface_flash_pipeline: RenderPipeline,
    /// Треугольники поверхности (pos), заливаются один раз на вспышку.
    pub surface_flash_vertex_buffer: Buffer,
    /// Число вершин вспышки (0 — пасс не рисует).
    pub surface_flash_vertex_count: u32,
    /// Ёмкость `surface_flash_vertex_buffer` в f32; растёт при необходимости.
    surface_flash_vertex_capacity: u64,
    /// Uniform вспышки (mat4 модели + vec4 цвета), пишется каждый кадр.
    pub surface_flash_uniform_buffer: Buffer,
    pub surface_flash_group: BindGroup,
    /// Адрес последнего залитого Arc<Vec<f32>> — та же вспышка не
    /// перезаливается (матрица/цвет едут в uniform).
    pub(crate) surface_flash_verts_uploaded: usize,
    pub light_pipeline: RenderPipeline,
    /// Универсальный пасс (SG21c): свободный граф-замена deferred light.
    /// None — встроенный (нет графа, реестр не сошёлся, компиляция упала).
    pub sg_free_light: Option<SgFreeLightPass>,
    /// Внутренний размер, под который собраны бинд-группы sg_free_light:
    /// ресайз пересоздаёт rt-текстуры — кэш с видами старых подлежит
    /// перестройке (штамп сравнивается в fast-path).
    sg_free_light_size: (u32, u32),
    /// Свободные compute-графы (SG21d): стек SG15-стиля, по шагу на граф.
    pub sg_free_compute: Vec<SgFreeComputePass>,
    /// Размер бинд-групп стека free compute (те же rt-виды + пользовательские
    /// storage-цели 1b) — см. sg_free_light_size.
    sg_free_compute_size: (u32, u32),
    pub sky_pipeline: RenderPipeline,
    pub composite_pipeline: RenderPipeline,
    pub blit_pipeline: RenderPipeline,
    /// GTAO (XeGTAO-подобный): интеграл + денойз ×2 (compute, full-res).
    pub gtao_main_pipeline: ComputePipeline,
    pub gtao_denoise_pipeline: ComputePipeline,
    pub gtao_denoise_final_pipeline: ComputePipeline,
    pub taa_pipeline: RenderPipeline,
    pub bloom_down0_pipeline: RenderPipeline,
    pub bloom_down_pipeline: RenderPipeline,
    pub bloom_up_pipeline: RenderPipeline,
    pub exposure_pipeline: ComputePipeline,
    /// Пирамида глубины (этап 34b): сид и max-даунсемпл.
    pub depth_pyramid_seed_pipeline: ComputePipeline,
    pub depth_pyramid_down_pipeline: ComputePipeline,
    pub dof_pipeline: RenderPipeline,
    pub flares_pipeline: RenderPipeline,
    pub decal_pipeline: RenderPipeline,
    pub fog_scatter_pipeline: wgpu::ComputePipeline,
    pub fog_apply_pipeline: RenderPipeline,
    pub ssr_pipeline: RenderPipeline,
    pub gi_trace_pipeline: RenderPipeline,
    pub gi_apply_pipeline: RenderPipeline,
    pub cas_pipeline: RenderPipeline,
    /// Куллинг фазы 5: обнуление счётчиков и фрустум-компакция.
    pub cull_pipeline: wgpu::ComputePipeline,
    /// Отсев кастеров теней (38c): компакция в per-(объём, меш) списки.
    pub shadow_cull_pipeline: wgpu::ComputePipeline,
    /// FSR 1.0 (фаза 5): апскейл EASU и шарпенинг RCAS.
    pub easu_pipeline: RenderPipeline,
    pub rcas_pipeline: RenderPipeline,
    /// Мягкие тени Tiny Glade (фаза 5b): марч и накопление.
    pub shadow_march_pipeline: RenderPipeline,
    pub shadow_taa_pipeline: RenderPipeline,
    pub shadow_blur_pipeline_h: RenderPipeline,
    pub shadow_blur_pipeline_v: RenderPipeline,
    /// SSR-фолбэк (фаза 5c): компакция промахов + BVH-трасса.
    pub ssr_compact_pipeline: wgpu::ComputePipeline,
    pub ssr_zero_pipeline: wgpu::ComputePipeline,
    pub ssr_fallback_pipeline: wgpu::ComputePipeline,
    /// Path tracer (фаза 5d): прогрессивное накопление сэмплов.
    pub pt_trace_pipeline: wgpu::ComputePipeline,
    pub pt_resolve_pipeline: wgpu::ComputePipeline,
    pub pt_filter_pipeline: wgpu::ComputePipeline,
    pub pt_post_pipeline: wgpu::ComputePipeline,
    /// Непрямое освещение (фаза 5e): аддитивное применение к LightBuffer.
    pub indirect_apply_pipeline: RenderPipeline,
    pub glass_pipeline: RenderPipeline,
    pub scene_color_copy_pipeline: RenderPipeline,
    /// Частицы (этап 17): два режима блендинга — additive (искры/огонь)
    /// и alpha (дым; записи сортируются на CPU).
    pub particle_pipeline_additive: RenderPipeline,
    pub particle_pipeline_alpha: RenderPipeline,

    pub frame_buffer: Buffer,
    pub lights_buffer: Buffer,
    pub post_params_buffer: Buffer,
    pub fog_volumes_buffer: Buffer,
    /// Ленты тумана + параметры шума (FogParams, fog_scatter).
    pub fog_params_buffer: Buffer,
    /// Текстура шума тумана (R8Unorm, тайлинг Repeat): view меняется при
    /// смене ассета (ensure_fog_textures пересобирает fog scatter group).
    fog_noise_tex: Texture,
    fog_noise_view: TextureView,
    /// View 1×1 белого плейсхолдера — состояние «шума нет».
    fog_noise_placeholder_view: TextureView,
    fog_noise_key: u64,
    /// Карта высот для ленты «рельеф» (R8Unorm, Clamp): та же механика.
    fog_heightmap_tex: Texture,
    fog_heightmap_view: TextureView,
    fog_heightmap_placeholder_view: TextureView,
    fog_heightmap_key: u64,
    pub exposure_buffer: Buffer,
    pub cluster_buffer: Buffer,
    pub gi_proxy_buffer: Buffer,
    /// Вместимость gi_proxy_buffer (байт); растёт по требованию.
    gi_proxy_capacity: u64,
    /// Meta/SH запечённого объёма проб (APV этап 1) — заливка в stage.rs.
    pub probe_meta_buffer: Buffer,
    pub probe_sh_buffer: Buffer,
    /// Вместимость probe_sh_buffer (байт); растёт по требованию.
    probe_sh_capacity: u64,
    /// Палитра joint-матриц скиннинга (этап 13c): компактный блок на
    /// анимированный инстанс, base блока — в Object.info.y.
    pub skin_palette_buffer: Buffer,
    /// Вместимость палитры (матриц); растёт по требованию.
    skin_palette_capacity: u64,
    /// Кастомные параметры поверхностей (42a): блок на инстанс-снапшот,
    /// размер блока зависит от layout'а проекта. Растёт/меняется через
    /// [`FrameResources::ensure_surface_params_capacity`] (пересоздание
    /// обновляет geometry_sg_group).
    pub sg_surface_params_buffer: Buffer,
    sg_surface_params_blocks: u64,
    sg_surface_params_block_bytes: u64,
    /// Материальный набор (42b): b10, зеркально поверхностному.
    pub sg_material_params_buffer: Buffer,
    sg_material_params_blocks: u64,
    sg_material_params_block_bytes: u64,
    pub instances_buffer: Buffer,
    pub cull_buffer: Buffer,
    /// Окклюзионный куллинг (Hi-Z, кадр N−1): счётчики гистерезиса
    /// (2 × u32 на инстанс, персистентны — не очищаются между кадрами),
    /// слово статистики `occluded_count` (CPU обнуляет перед диспетчем),
    /// флаги видимости по слоту инстанса (readback в extract; 0 = видим)
    /// и tiny-uniform настроек узла «Мир».
    pub occl_counters: Buffer,
    pub occl_stats_buffer: Buffer,
    pub occl_flags: Buffer,
    pub occl_params_buffer: Buffer,
    /// Вместимость cull-буфера и слотов теней в мешах; растёт с библиотекой
    /// (`ensure_cull_capacity`).
    cull_capacity: u64,
    /// Отсев кастеров теней (38c): заголовок + indirect-аргументы +
    /// per-(объём, меш) списки; пишет cs_shadow_cull, читают shadow-пассы.
    pub shadow_cull_buffer: Buffer,
    /// Вместимость shadow_cull_buffer в мешах; растёт с библиотекой.
    shadow_cull_capacity: u64,
    /// Uniform VP теневых объёмов (каскады CSM, с 38d грани) для cs_shadow_cull.
    pub shadow_volume_vps: Buffer,
    /// Грани точечных теней (38d): матрицы граней одним буфером
    /// (36 слотов по 256 Б — выравнивание под-диапазонов биндинга;
    /// одна запись за кадр вместо 36 — каждый write_buffer ≈ 1 мс).
    pub point_face_vp_buffer: Buffer,
    /// Слоты огней граней: (грань, меш) → [позиция xyz, 1/радиус] (256-Б окна).
    pub point_face_ids: Buffer,
    pub point_face_vp_groups: Vec<BindGroup>,
    /// Пайплайны граней точечных (глубина — линейная дистанция/радиус).
    pub shadow_point_pipeline: RenderPipeline,
    pub shadow_point_skinned_pipeline: RenderPipeline,
    /// Частицы (этап 17): записи билбордов (48 Б) + uniforms систем
    /// (слоты по 256 Б) + статичный квад.
    pub particle_buffer: Buffer,
    particle_capacity: u64,
    pub particle_params_buffer: Buffer,
    /// Страницы параметров графов (SG8): MAX_GRAPH_DRAWS под surface/glass
    /// слоты + SG_POST_PARAM_PAGES под пост-цепочку. Статичен по размеру.
    pub graph_params_buffer: Buffer,
    pub particle_vertex_buffer: Buffer,
    /// Число мешей ТЕКУЩЕГО кадра — базы раскладки cull-буфера считаются от
    /// него (шейдер берёт то же значение из заголовка буфера).
    frame_mesh_count: u64,
    /// Теневая таблица слотов кадра: префикс section_base по мешам + итог.
    frame_shadow_slots: Vec<u32>,
    frame_shadow_total: u64,
    /// Шейдер-графы (SG2): скомпилированные surface-варианты + хэши графов,
    /// из которых они собраны (правка графа — перекомпиляция).
    pub(crate) surface_variants: Vec<SurfaceVariant>,
    variant_hashes: HashMap<(u64, u64), u64>,
    /// Дро-бакеты граф-инстансов текущего кадра (вариант × меш).
    pub(crate) graph_draws: Vec<GraphDraw>,
    /// То же для прозрачных (стекло, SG3).
    pub(crate) glass_graph_draws: Vec<GraphDraw>,
    pub ssr_miss_buffer: Buffer,
    /// Path tracer: накопитель sum/count (слот = пиксель, 16 байт).
    /// Накопители webray-трассировщика: ping-pong (паритет frame_index % 2).
    /// Чтение истории идёт по РЕПРОЕЦИРОВАННОМУ пикселю, поэтому in-place
    /// невозможен (гонка между соседними вызовами кернела).
    pub pt_accum_a: Buffer,
    pub pt_accum_b: Buffer,
    /// Вторые моменты сэмплов (суммы квадратов с тем же EMA-весом, что и у
    /// суммы) — σ распределения пикселя для статистического теста
    /// несовместимости истории в cs_resolve (SVGF-style,
    /// frame.pt_temporal.w). Ping-pong синхронно с accum.
    pub pt_sq_a: Buffer,
    pub pt_sq_b: Buffer,
    /// Рабочие буферы денойза à-trous (царапина кадра; resolve читает b).
    pub pt_filter_a: Buffer,
    pub pt_filter_b: Buffer,
    /// Шаги итераций фильтра (константы, пишутся один раз при создании).
    pub pt_filter_params: Buffer,
    /// Сэмпл текущего кадра (cs_trace → cs_resolve), слот = пиксель.
    pub pt_sample: Buffer,
    frame_group: BindGroup,
    /// Альбедо-текстуры материалов (этап 7b): массив слоёв + сэмплер.
    material_tex: Texture,
    material_sampler: Sampler,
    /// Сэмплер ClampToEdge (SG26e) для текстурных нод с флагом clamp.
    material_sampler_clamp: Sampler,
    /// HDRI-небо (sky-пасс): equirect rgba16float полного разрешения;
    /// 1×1 чёрная при процедурном небе (заменяется ensure_sky_env).
    sky_env_tex: Texture,
    sky_env_view: TextureView,
    /// Хэш залитого env (снапшотный ключ); 0 — процедурное небо.
    sky_env_key: u64,
    /// Equirect-окружения нод «Окружение (equirect)» (SG26f): фиксированный
    /// массив [`crate::textures::SG_ENV_LAYERS`] слоёв 1024×512 rgba16float
    /// (слой 0 — чёрный); `sg_env_keys` — ключи залитых слоёв (0 = пусто).
    sg_env_tex: Texture,
    sg_env_view: TextureView,
    sg_env_keys: [u64; crate::textures::SG_ENV_LAYERS],
    /// Ленивое зануление массива при первом ensure_sg_envs (new() без queue,
    /// а неинициализированная память GPU — мусор в незапечённых слоях).
    sg_env_zeroed: bool,
    /// Equirect-бейк sky-графа (класс Sky): 2048×1024 rgba16float, создаётся
    /// лениво первым кадром с графом; None — sky-графов не было.
    /// shortcut: разрешение фиксировано, <мыло на границах дискa солнца> → настраиваемый размер/мип-цепочка.
    sky_bake_tex: Option<Texture>,
    sky_bake_view: Option<TextureView>,
    /// Текущий источник sky-группы: true — бейк графа, false — env-текстура.
    sky_group_bake: bool,
    /// View массива для групп, которые frame_group не разделяет (SG4: пост).
    material_tex_view: TextureView,
    /// Группы пост-графов (SG4): 0 = taa_b (чётный кадр), 1 = taa_a
    /// (нечётный), 2 = post_a, 3 = post_b. Ресайз/рост массива — пересборка.
    post_groups: [BindGroup; 4],
    /// Readback одиночного пост-графа: post_a → light_buffer (формат HDR,
    /// потому не общий blit_pipeline — тот собран под свопчейн).
    pub post_blit_pipeline: RenderPipeline,
    post_blit_group: BindGroup,
    /// Число слоёв material_tex; растёт с библиотекой (`ensure_textures`).
    material_tex_layers: u32,
    textures_uploaded: usize,
    /// Поколения слоёв, залитые в массив (этап 15c): несовпадение с
    /// библиотекой — слой перезаливается (реимпорт текстуры на месте).
    texture_gens: Vec<u64>,
    /// Карты данных материала (44b): normal/MR — ЛИНЕЙНЫЙ массив
    /// (rgba8unorm, без sRGB-декода); сэмплер общий с material_tex.
    material_data_tex: Texture,
    material_data_tex_view: TextureView,
    material_data_tex_layers: u32,
    data_textures_uploaded: usize,
    data_texture_gens: Vec<u64>,
    frame_group_compute: BindGroup,
    /// Геометрия кадра: storage-инстансы + регион списка видимых (динамиче-
    /// ский offset выбирает меш — группы всех мешей идентичны, поэтому
    /// группа одна).
    geometry_group: BindGroup,
    /// То же + страница параметров графов (SG8): только для draw'ов
    /// surface-вариантов (второй динамический offset).
    geometry_sg_group: BindGroup,
    /// Стекло SG-вариантов (SG8): страница параметров вторым offset'ом.
    glass_sg_group: BindGroup,
    cull_group: BindGroup,
    shadow_cull_group: BindGroup,
    decal_storage: Buffer,
    shadow_vp_buffers: Vec<Buffer>,
    pub(crate) shadow_time_buffer: Buffer,
    shadow_mesh_ids: Buffer,
    shadow_vp_groups: Vec<BindGroup>,

    pub shadow_atlas: Texture,
    pub shadow_atlas_view: TextureView,
    /// Атлас теней точечных источников (38d): 4096², тайлы 512².
    pub point_shadow_atlas_view: TextureView,

    pub fog_volume: Texture,
    pub fog_volume_view: TextureView,
    /// Сетка фрокселей (x, y, slices).
    pub fog_grid: (u32, u32, u32),

    pub meshes: HashMap<MeshId, GpuMesh>,
    /// Поколения мешей, залитые в GPU (этап 15c): несовпадение с
    /// библиотекой — буферы пересоздаются (реимпорт меша на месте).
    mesh_gens: HashMap<MeshId, u64>,
    pub linear_sampler: Sampler,
    pub comparison_sampler: Sampler,
    /// Белая 1×1 заглушка пользовательских текстур (SG24e): биндится,
    /// пока ресурс свободного графа не получил назначение. Ленивая —
    /// нужен queue (FrameResources::new его не получает).
    sg_user_white: Option<TextureView>,
    /// Белая 1×1 заглушка-МАССИВ (П.3a) для пользовательских слотов,
    /// объявленных texture_2d_array: 2D-заглушка в D2Array-биндинг не
    /// встанет. Ленивая — как sg_user_white.
    sg_user_white_array: Option<TextureView>,
    /// Пользовательские текстуры свободных графов (хвост SG24e): ключ —
    /// назначение (поле `texture`; для массивов — список «имя;имя;…») →
    /// (поколение, текстура, view). Отдельные текстуры — слой атласа
    /// в чужой texture_2d/texture_2d_array не подставить; поколение
    /// (сумма поколений слоёв) следит за реимпортом на месте.
    sg_user_textures: HashMap<String, (u64, Texture, TextureView)>,

    pub rt: RenderTargets,
    groups: RtGroups,
    target_format: TextureFormat,
}

/// Лейауты бинд-групп кадра (см. `FrameResources::create_layouts`).
#[derive(Clone)]
struct FrameLayouts {
    bgl_frame: BindGroupLayout,
    bgl_frame_compute: BindGroupLayout,
    bgl_geometry: BindGroupLayout,
    bgl_geometry_sg: BindGroupLayout,
    bgl_cull_compute: BindGroupLayout,
    bgl_shadow_vp: BindGroupLayout,
    bgl_shadow_cull: BindGroupLayout,
    bgl_light: BindGroupLayout,
    bgl_sky: BindGroupLayout,
    bgl_composite: BindGroupLayout,
    bgl_blit: BindGroupLayout,
    bgl_sg_post: BindGroupLayout,
    bgl_gtao_main: BindGroupLayout,
    bgl_gtao_denoise: BindGroupLayout,
    bgl_sg_compute: BindGroupLayout,
    bgl_taa: BindGroupLayout,
    bgl_bloom: BindGroupLayout,
    bgl_exposure: BindGroupLayout,
    bgl_depth_pyramid_seed: BindGroupLayout,
    bgl_depth_pyramid_down: BindGroupLayout,
    bgl_dof: BindGroupLayout,
    bgl_flares: BindGroupLayout,
    bgl_decal: BindGroupLayout,
    bgl_fog_scatter: BindGroupLayout,
    bgl_fog_apply: BindGroupLayout,
    bgl_ssr: BindGroupLayout,
    bgl_cas: BindGroupLayout,
    bgl_easu: BindGroupLayout,
    bgl_rcas: BindGroupLayout,
    bgl_shadow_march: BindGroupLayout,
    bgl_shadow_taa: BindGroupLayout,
    bgl_shadow_blur: BindGroupLayout,
    bgl_gi_trace: BindGroupLayout,
    bgl_ssr_fallback: BindGroupLayout,
    bgl_gi_apply: BindGroupLayout,
    bgl_pt: BindGroupLayout,
    bgl_pt_filter: BindGroupLayout,
    bgl_pt_post: BindGroupLayout,
    bgl_indirect_apply: BindGroupLayout,
    bgl_glass: BindGroupLayout,
    bgl_glass_sg: BindGroupLayout,
    bgl_particles: BindGroupLayout,
    bgl_surface_flash: BindGroupLayout,
    bgl_outline_edge: BindGroupLayout,
}

/// Модули шейдеров кадра (см. `FrameResources::create_shaders`).
#[derive(Clone)]
struct FrameShaders {
    blit_shader: wgpu::ShaderModule,
    bloom_shader: wgpu::ShaderModule,
    cas_shader: wgpu::ShaderModule,
    composite_shader: wgpu::ShaderModule,
    cull_shader: wgpu::ShaderModule,
    shadow_cull_shader: wgpu::ShaderModule,
    decal_shader: wgpu::ShaderModule,
    dof_shader: wgpu::ShaderModule,
    exposure_shader: wgpu::ShaderModule,
    flares_shader: wgpu::ShaderModule,
    fog_apply_shader: wgpu::ShaderModule,
    fog_scatter_shader: wgpu::ShaderModule,
    gi_apply_shader: wgpu::ShaderModule,
    gi_trace_shader: wgpu::ShaderModule,
    glass_shader: wgpu::ShaderModule,
    grid_shader: wgpu::ShaderModule,
    indirect_apply_shader: wgpu::ShaderModule,
    light_shader: wgpu::ShaderModule,
    mesh_shader: wgpu::ShaderModule,
    outline_shader: wgpu::ShaderModule,
    particle_shader: wgpu::ShaderModule,
    pt_shader: wgpu::ShaderModule,
    shadow_blur_shader: wgpu::ShaderModule,
    shadow_march_shader: wgpu::ShaderModule,
    shadow_shader: wgpu::ShaderModule,
    shadow_taa_shader: wgpu::ShaderModule,
    sky_shader: wgpu::ShaderModule,
    gtao_shader: wgpu::ShaderModule,
    ssr_fallback_shader: wgpu::ShaderModule,
    ssr_shader: wgpu::ShaderModule,
    taa_shader: wgpu::ShaderModule,
    surface_flash_shader: wgpu::ShaderModule,
}

/// Пайплайны кадра (см. `FrameResources::create_pipelines`).
struct FramePipelines {
    shadow_pipeline: RenderPipeline,
    shadow_skinned_pipeline: RenderPipeline,
    shadow_point_pipeline: RenderPipeline,
    shadow_point_skinned_pipeline: RenderPipeline,
    gbuffer_pipeline: RenderPipeline,
    gbuffer_skinned_pipeline: RenderPipeline,
    debug_override_pipeline: RenderPipeline,
    debug_override_skinned_pipeline: RenderPipeline,
    debug_wireframe_pipeline: RenderPipeline,
    debug_wireframe_skinned_pipeline: RenderPipeline,
    debug_overdraw_pipeline: RenderPipeline,
    debug_overdraw_skinned_pipeline: RenderPipeline,
    selection_mask_pipeline: RenderPipeline,
    outline_edge_pipeline: RenderPipeline,
    grid_pipeline: RenderPipeline,
    light_pipeline: RenderPipeline,
    sky_pipeline: RenderPipeline,
    composite_pipeline: RenderPipeline,
    post_blit_pipeline: RenderPipeline,
    blit_pipeline: RenderPipeline,
    gtao_main_pipeline: ComputePipeline,
    gtao_denoise_pipeline: ComputePipeline,
    gtao_denoise_final_pipeline: ComputePipeline,
    taa_pipeline: RenderPipeline,
    bloom_down0_pipeline: RenderPipeline,
    bloom_down_pipeline: RenderPipeline,
    bloom_up_pipeline: RenderPipeline,
    dof_pipeline: RenderPipeline,
    flares_pipeline: RenderPipeline,
    decal_pipeline: RenderPipeline,
    fog_apply_pipeline: RenderPipeline,
    ssr_pipeline: RenderPipeline,
    cas_pipeline: RenderPipeline,
    shadow_blur_pipeline_h: RenderPipeline,
    shadow_blur_pipeline_v: RenderPipeline,
    shadow_march_pipeline: RenderPipeline,
    shadow_taa_pipeline: RenderPipeline,
    indirect_apply_pipeline: RenderPipeline,
    scene_color_copy_pipeline: RenderPipeline,
    glass_pipeline: RenderPipeline,
    particle_pipeline_additive: RenderPipeline,
    particle_pipeline_alpha: RenderPipeline,
    easu_pipeline: RenderPipeline,
    rcas_pipeline: RenderPipeline,
    gi_trace_pipeline: RenderPipeline,
    gi_apply_pipeline: RenderPipeline,
    cull_pipeline: ComputePipeline,
    shadow_cull_pipeline: ComputePipeline,
    exposure_pipeline: ComputePipeline,
    depth_pyramid_seed_pipeline: ComputePipeline,
    depth_pyramid_down_pipeline: ComputePipeline,
    fog_scatter_pipeline: ComputePipeline,
    ssr_compact_pipeline: ComputePipeline,
    ssr_zero_pipeline: ComputePipeline,
    ssr_fallback_pipeline: ComputePipeline,
    pt_trace_pipeline: ComputePipeline,
    pt_resolve_pipeline: ComputePipeline,
    pt_filter_pipeline: ComputePipeline,
    pt_post_pipeline: ComputePipeline,
    grid_vertex_buffer: Buffer,
    grid_vertex_capacity: u64,
    surface_flash_pipeline: RenderPipeline,
    surface_flash_vertex_buffer: Buffer,
    surface_flash_vertex_capacity: u64,
}

/// Буферы кадра и их базовые бинд-группы (см. `FrameResources::create_buffers`).
#[derive(Clone)]
struct FrameBuffers {
    frame_buffer: Buffer,
    lights_buffer: Buffer,
    post_params_buffer: Buffer,
    fog_volumes_buffer: Buffer,
    /// Ленты тумана + параметры шума (FogParams, fog_scatter).
    fog_params_buffer: Buffer,
    exposure_buffer: Buffer,
    cluster_buffer: Buffer,
    gi_proxy_buffer: Buffer,
    skin_palette_buffer: Buffer,
    sg_surface_params_buffer: Buffer,
    sg_material_params_buffer: Buffer,
    instances_buffer: Buffer,
    graph_params_buffer: Buffer,
    cull_buffer: Buffer,
    shadow_cull_buffer: Buffer,
    shadow_volume_vps: Buffer,
    point_face_vp_buffer: Buffer,
    point_face_ids: Buffer,
    point_face_vp_groups: Vec<BindGroup>,
    ssr_miss_buffer: Buffer,
    /// Meta запечённого объёма проб (APV этап 1): uniform 48 Б
    /// (dims/has + origin + spacing). Содержимое пишет stage.rs.
    probe_meta_buffer: Buffer,
    /// SH L2 проб: storage f32 (probe_count × 27), растёт через
    /// ensure_probe_capacity.
    probe_sh_buffer: Buffer,
    particle_buffer: Buffer,
    particle_params_buffer: Buffer,
    particle_vertex_buffer: Buffer,
    pt_accum_a: Buffer,
    pt_accum_b: Buffer,
    pt_sq_a: Buffer,
    pt_sq_b: Buffer,
    pt_sample: Buffer,
    pt_filter_a: Buffer,
    pt_filter_b: Buffer,
    pt_filter_params: Buffer,
    material_tex: Texture,
    material_tex_view: TextureView,
    material_sampler: Sampler,
    material_sampler_clamp: Sampler,
    /// Карты данных (44b): normal/MR — линейный массив, слой 0 белый.
    material_data_tex: Texture,
    material_data_tex_view: TextureView,
    frame_group: BindGroup,
    frame_group_compute: BindGroup,
    geometry_group: BindGroup,
    /// Окклюзионный куллинг: счётчики гистерезиса (2 слова на инстанс),
    /// слово статистики, флаги видимости и tiny-uniform настроек
    /// (см. cull.wgsl).
    occl_counters: Buffer,
    occl_stats_buffer: Buffer,
    occl_flags: Buffer,
    occl_params_buffer: Buffer,
    shadow_cull_group: BindGroup,
    shadow_vp_buffers: Vec<Buffer>,
    pub(crate) shadow_time_buffer: Buffer,
    shadow_mesh_ids: Buffer,
    shadow_vp_groups: Vec<BindGroup>,
    decal_storage: Buffer,
}

/// Группы, зависящие от RT и теневого атласа (см. `FrameResources::build_groups`).
struct FrameGroups {
    shadow_atlas: Texture,
    shadow_atlas_view: TextureView,
    point_shadow_atlas_view: TextureView,
    fog_volume: Texture,
    fog_volume_view: TextureView,
    fog_grid: (u32, u32, u32),
    linear_sampler: Sampler,
    comparison_sampler: Sampler,
    geometry_sg_group: BindGroup,
    /// Кулл-группа зависит от пирамиды глубины (окклюзионный тест cs_cull) —
    /// строится здесь, после RenderTargets, а не в create_buffers.
    cull_group: BindGroup,
    rt: RenderTargets,
    groups: RtGroups,
    post_groups: [BindGroup; 4],
    post_blit_group: BindGroup,
    glass_sg_group: BindGroup,
}

/// Общий pipeline-лейаут всех пайплайнов кадра (без immediate-блока).
fn pipeline_layout(device: &Device, layouts: &[Option<&BindGroupLayout>]) -> wgpu::PipelineLayout {
    device.create_pipeline_layout(&PipelineLayoutDescriptor {
        label: Some("pipeline layout"),
        bind_group_layouts: layouts,
        immediate_size: 0,
    })
}

/// Общая vertex-стадия фуллскрин-пассов (квад из vs_fullscreen, без буферов).
fn fullscreen_vertex_state(module: &wgpu::ShaderModule) -> VertexState<'_> {
    VertexState {
        module,
        entry_point: Some("vs_fullscreen"),
        buffers: &[],
        compilation_options: Default::default(),
    }
}

/// Заливка luma8-снимка туманной текстуры в R8Unorm: строки доводятся
/// до кратности 256 Б — требование write_texture к bytes_per_row.
fn upload_fog_tex(
    device: &Device,
    queue: &Queue,
    label: &str,
    n: &crate::snapshot::FogNoiseSnapshot,
) -> Texture {
    let size = Extent3d {
        width: n.width,
        height: n.height,
        depth_or_array_layers: 1,
    };
    let tex = device.create_texture(&TextureDescriptor {
        label: Some(label),
        size,
        mip_level_count: 1,
        sample_count: 1,
        dimension: TextureDimension::D2,
        format: TextureFormat::R8Unorm,
        usage: TextureUsages::TEXTURE_BINDING | TextureUsages::COPY_DST,
        view_formats: &[],
    });
    let row = n.width as usize;
    // Ряды пададятся до кратности COPY_BYTES_PER_ROW_ALIGNMENT — требование
    // write_texture к bytes_per_row.
    let stride = row.div_ceil(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT as usize)
        * wgpu::COPY_BYTES_PER_ROW_ALIGNMENT as usize;
    let mut padded = vec![0u8; stride * n.height as usize];
    for (y, src) in n.gray8.chunks(row).enumerate() {
        padded[y * stride..y * stride + row].copy_from_slice(src);
    }
    queue.write_texture(
        wgpu::TexelCopyTextureInfo {
            texture: &tex,
            mip_level: 0,
            origin: wgpu::Origin3d::ZERO,
            aspect: wgpu::TextureAspect::All,
        },
        &padded,
        wgpu::TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(stride as u32),
            rows_per_image: Some(n.height),
        },
        size,
    );
    tex
}

impl FrameResources {
    pub fn new(
        device: &Device,
        target_format: TextureFormat,
        size: (u32, u32),
        full: (u32, u32),
    ) -> Self {
        let layouts = Self::create_layouts(device);
        // HDRI-небо: пустая 1×1 (процедурное небо) — ensure_sky_env заменит
        // при непустом снапшоте и пересоберёт sky-группу.
        let sky_env_tex = device.create_texture(&TextureDescriptor {
            label: Some("sky env"),
            size: Extent3d {
                width: 1,
                height: 1,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: TextureDimension::D2,
            format: TextureFormat::Rgba16Float,
            usage: TextureUsages::TEXTURE_BINDING | TextureUsages::COPY_DST,
            view_formats: &[],
        });
        let sky_env_view = sky_env_tex.create_view(&TextureViewDescriptor::default());
        // Шум тумана: 1×1 белый плейсхолдер (состояние «нет ассета»,
        // множитель плотности 1); ensure_fog_noise пересоздаёт текстуру,
        // view и fog scatter group при смене ключа.
        let fog_noise_tex = device.create_texture(&TextureDescriptor {
            label: Some("fog noise (placeholder)"),
            size: Extent3d {
                width: 1,
                height: 1,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: TextureDimension::D2,
            format: TextureFormat::R8Unorm,
            usage: TextureUsages::TEXTURE_BINDING | TextureUsages::COPY_DST,
            view_formats: &[],
        });
        let fog_noise_placeholder_view =
            fog_noise_tex.create_view(&TextureViewDescriptor::default());
        let fog_noise_view = fog_noise_placeholder_view.clone();
        // Карта высот (лента «рельеф»): тот же формат, сэмплится с Clamp.
        let fog_heightmap_tex = device.create_texture(&TextureDescriptor {
            label: Some("fog heightmap (placeholder)"),
            size: Extent3d {
                width: 1,
                height: 1,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: TextureDimension::D2,
            format: TextureFormat::R8Unorm,
            usage: TextureUsages::TEXTURE_BINDING | TextureUsages::COPY_DST,
            view_formats: &[],
        });
        let fog_heightmap_placeholder_view =
            fog_heightmap_tex.create_view(&TextureViewDescriptor::default());
        let fog_heightmap_view = fog_heightmap_placeholder_view.clone();
        // Equirect-окружения для нод «Окружение (equirect)» (SG26f): слой 0
        // чёрный (нет env / пропуск ключа), слои заливаются ensure_sg_envs.
        let sg_env_tex = device.create_texture(&TextureDescriptor {
            label: Some("sg env"),
            size: Extent3d {
                width: crate::textures::SG_ENV_WIDTH,
                height: crate::textures::SG_ENV_HEIGHT,
                depth_or_array_layers: crate::textures::SG_ENV_LAYERS as u32,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: TextureDimension::D2,
            format: TextureFormat::Rgba16Float,
            usage: TextureUsages::TEXTURE_BINDING | TextureUsages::COPY_DST,
            view_formats: &[],
        });
        let sg_env_view = sg_env_tex.create_view(&TextureViewDescriptor::default());
        let shaders = Self::create_shaders(device);
        let pipelines = Self::create_pipelines(device, &layouts, &shaders, target_format);
        let buffers = Self::create_buffers(device, &layouts, size);
        let groups = Self::build_groups(
            device,
            &layouts,
            &buffers,
            target_format,
            size,
            full,
            &sky_env_view,
            &sg_env_view,
            &fog_noise_view,
            &fog_heightmap_view,
        );

        // GPU-буферы мешей создаются ЛЕНИВО из библиотеки снапшота
        // (ensure_meshes) — к первому кадру процедурные и файловые залиты
        // одинаково.
        let meshes: HashMap<MeshId, GpuMesh> = HashMap::new();
        let mesh_gens: HashMap<MeshId, u64> = HashMap::new();

        // Распаковка пучков: литерал ниже остаётся единой картой полей
        // FrameResources.
        let FrameLayouts {
            bgl_frame,
            bgl_geometry,
            bgl_geometry_sg,
            bgl_cull_compute,
            bgl_shadow_vp,
            bgl_shadow_cull,
            bgl_light,
            bgl_sky,
            bgl_composite,
            bgl_blit,
            bgl_sg_post,
            bgl_gtao_main,
            bgl_gtao_denoise,
            bgl_frame_compute,
            bgl_sg_compute,
            bgl_taa,
            bgl_bloom,
            bgl_exposure,
            bgl_depth_pyramid_seed,
            bgl_depth_pyramid_down,
            bgl_dof,
            bgl_flares,
            bgl_decal,
            bgl_fog_scatter,
            bgl_fog_apply,
            bgl_ssr,
            bgl_cas,
            bgl_easu,
            bgl_rcas,
            bgl_shadow_march,
            bgl_shadow_taa,
            bgl_shadow_blur,
            bgl_gi_trace,
            bgl_ssr_fallback,
            bgl_gi_apply,
            bgl_pt,
            bgl_pt_filter,
            bgl_pt_post,
            bgl_indirect_apply,
            bgl_glass,
            bgl_glass_sg,
            bgl_particles,
            bgl_surface_flash,
            bgl_outline_edge,
            ..
        } = layouts;
        let FramePipelines {
            shadow_pipeline,
            shadow_skinned_pipeline,
            shadow_point_pipeline,
            shadow_point_skinned_pipeline,
            gbuffer_pipeline,
            gbuffer_skinned_pipeline,
            debug_override_pipeline,
            debug_override_skinned_pipeline,
            debug_wireframe_pipeline,
            debug_wireframe_skinned_pipeline,
            debug_overdraw_pipeline,
            debug_overdraw_skinned_pipeline,
            selection_mask_pipeline,
            outline_edge_pipeline,
            grid_pipeline,
            light_pipeline,
            sky_pipeline,
            composite_pipeline,
            post_blit_pipeline,
            blit_pipeline,
            gtao_main_pipeline,
            gtao_denoise_pipeline,
            gtao_denoise_final_pipeline,
            taa_pipeline,
            bloom_down0_pipeline,
            bloom_down_pipeline,
            bloom_up_pipeline,
            dof_pipeline,
            flares_pipeline,
            decal_pipeline,
            fog_apply_pipeline,
            ssr_pipeline,
            cas_pipeline,
            shadow_blur_pipeline_h,
            shadow_blur_pipeline_v,
            shadow_march_pipeline,
            shadow_taa_pipeline,
            indirect_apply_pipeline,
            scene_color_copy_pipeline,
            glass_pipeline,
            particle_pipeline_additive,
            particle_pipeline_alpha,
            easu_pipeline,
            rcas_pipeline,
            gi_trace_pipeline,
            gi_apply_pipeline,
            cull_pipeline,
            shadow_cull_pipeline,
            exposure_pipeline,
            depth_pyramid_seed_pipeline,
            depth_pyramid_down_pipeline,
            fog_scatter_pipeline,
            ssr_compact_pipeline,
            ssr_zero_pipeline,
            ssr_fallback_pipeline,
            pt_trace_pipeline,
            pt_resolve_pipeline,
            pt_filter_pipeline,
            pt_post_pipeline,
            grid_vertex_buffer,
            grid_vertex_capacity,
            surface_flash_pipeline,
            surface_flash_vertex_buffer,
            surface_flash_vertex_capacity,
        } = pipelines;
        let FrameBuffers {
            frame_buffer,
            lights_buffer,
            post_params_buffer,
            fog_volumes_buffer,
            fog_params_buffer,
            exposure_buffer,
            cluster_buffer,
            gi_proxy_buffer,
            skin_palette_buffer,
            sg_surface_params_buffer,
            sg_material_params_buffer,
            instances_buffer,
            graph_params_buffer,
            cull_buffer,
            ssr_miss_buffer,
            particle_buffer,
            particle_params_buffer,
            particle_vertex_buffer,
            pt_accum_a,
            pt_accum_b,
            pt_sq_a,
            pt_sq_b,
            pt_sample,
            pt_filter_a,
            pt_filter_b,
            pt_filter_params,
            material_tex,
            material_tex_view,
            material_sampler,
            material_sampler_clamp,
            material_data_tex,
            material_data_tex_view,
            frame_group,
            frame_group_compute,
            geometry_group,
            occl_counters,
            occl_stats_buffer,
            occl_flags,
            occl_params_buffer,
            shadow_vp_buffers,
            shadow_time_buffer,
            shadow_mesh_ids,
            shadow_vp_groups,
            shadow_cull_buffer,
            shadow_volume_vps,
            shadow_cull_group,
            point_face_vp_buffer,
            point_face_ids,
            point_face_vp_groups,
            decal_storage,
            probe_meta_buffer,
            probe_sh_buffer,
        } = buffers;
        // Вспышка поверхности: uniform (модель+цвет) с постоянной группой;
        // вершины льются в surface_flash_vertex_buffer из render().
        let surface_flash_uniform_buffer =
            uniform_buffer(device, "surface flash uniform", 80);
        let surface_flash_group = device.create_bind_group(&BindGroupDescriptor {
            label: Some("surface flash"),
            layout: &bgl_surface_flash,
            entries: &[BindGroupEntry {
                binding: 0,
                resource: surface_flash_uniform_buffer.as_entire_binding(),
            }],
        });
        let FrameGroups {
            shadow_atlas,
            shadow_atlas_view,
            point_shadow_atlas_view,
            fog_volume,
            fog_volume_view,
            fog_grid,
            linear_sampler,
            comparison_sampler,
            geometry_sg_group,
            cull_group,
            rt,
            groups,
            post_groups,
            post_blit_group,
            glass_sg_group,
        } = groups;

        // Контур выделения: маска кадра под сэмплер края (пересобирается
        // в ensure_size вместе с rt).
        let outline_mask_group = device.create_bind_group(&BindGroupDescriptor {
            label: Some("outline mask"),
            layout: &bgl_outline_edge,
            entries: &[BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::TextureView(&rt.selection_mask),
            }],
        });

        Self {
            bgl_frame,
            bgl_geometry,
            bgl_geometry_sg,
            bgl_cull_compute,
            bgl_light,
            bgl_sky,
            bgl_composite,
            bgl_bloom,
            bgl_exposure,
            bgl_depth_pyramid_seed,
            bgl_depth_pyramid_down,
            bgl_dof,
            bgl_flares,
            bgl_blit,
            bgl_sg_post,
            bgl_frame_compute,
            bgl_gtao_main,
            bgl_gtao_denoise,
            bgl_sg_compute,
            bgl_taa,
            bgl_decal,
            bgl_fog_scatter,
            bgl_fog_apply,
            bgl_ssr,
            bgl_gi_trace,
            bgl_gi_apply,
            bgl_cas,
            bgl_easu,
            bgl_rcas,
            bgl_shadow_march,
            bgl_shadow_taa,
            bgl_shadow_blur,
            bgl_ssr_fallback,
            bgl_pt,
            bgl_pt_filter,
            bgl_pt_post,
            bgl_indirect_apply,
            bgl_glass,
            bgl_glass_sg,
            bgl_particles,
            shadow_pipeline,
            shadow_skinned_pipeline,
            gbuffer_pipeline,
            gbuffer_skinned_pipeline,
            debug_override_pipeline,
            debug_override_skinned_pipeline,
            debug_wireframe_pipeline,
            debug_wireframe_skinned_pipeline,
            debug_overdraw_pipeline,
            debug_overdraw_skinned_pipeline,
            selection_mask_pipeline,
            outline_edge_pipeline,
            bgl_outline_edge,
            outline_mask_group,
            grid_pipeline,
            grid_vertex_buffer,
            grid_vertex_count: 0,
            grid_vertex_capacity,
            surface_flash_pipeline,
            surface_flash_vertex_buffer,
            surface_flash_vertex_count: 0,
            surface_flash_vertex_capacity,
            surface_flash_uniform_buffer,
            surface_flash_group,
            surface_flash_verts_uploaded: 0,
            light_pipeline,
            sg_free_light: None,
            sg_free_light_size: (0, 0),
            sg_free_compute: Vec::new(),
            sg_free_compute_size: (0, 0),
            sky_pipeline,
            composite_pipeline,
            bloom_down0_pipeline,
            bloom_down_pipeline,
            bloom_up_pipeline,
            exposure_pipeline,
            depth_pyramid_seed_pipeline,
            depth_pyramid_down_pipeline,
            dof_pipeline,
            flares_pipeline,
            blit_pipeline,
            gtao_main_pipeline,
            gtao_denoise_pipeline,
            gtao_denoise_final_pipeline,
            taa_pipeline,
            decal_pipeline,
            fog_scatter_pipeline,
            fog_apply_pipeline,
            ssr_pipeline,
            gi_trace_pipeline,
            gi_apply_pipeline,
            cas_pipeline,
            cull_pipeline,
            shadow_cull_pipeline,
            easu_pipeline,
            rcas_pipeline,
            shadow_blur_pipeline_h,
            shadow_blur_pipeline_v,
            shadow_march_pipeline,
            shadow_taa_pipeline,
            ssr_compact_pipeline,
            ssr_zero_pipeline,
            ssr_fallback_pipeline,
            pt_trace_pipeline,
            pt_resolve_pipeline,
            pt_filter_pipeline,
            pt_post_pipeline,
            indirect_apply_pipeline,
            glass_pipeline,
            scene_color_copy_pipeline,
            particle_pipeline_additive,
            particle_pipeline_alpha,
            frame_buffer,
            lights_buffer,
            post_params_buffer,
            fog_volumes_buffer,
            fog_params_buffer,
            exposure_buffer,
            cluster_buffer,
            gi_proxy_buffer,
            gi_proxy_capacity: GI_PROXY_BUFFER_SIZE,
            probe_meta_buffer,
            probe_sh_buffer,
            probe_sh_capacity: PROBE_SH_INITIAL,
            skin_palette_buffer,
            skin_palette_capacity: SKIN_PALETTE_INITIAL,
            sg_surface_params_buffer,
            sg_surface_params_blocks: 1,
            sg_surface_params_block_bytes: 16,
            sg_material_params_buffer,
            sg_material_params_blocks: 1,
            sg_material_params_block_bytes: 16,
            instances_buffer,
            cull_buffer,
            occl_counters,
            occl_stats_buffer,
            occl_flags,
            occl_params_buffer,
            particle_buffer,
            particle_capacity: PARTICLE_INITIAL_CAPACITY,
            particle_params_buffer,
            particle_vertex_buffer,
            ssr_miss_buffer,
            pt_accum_a,
            pt_accum_b,
            pt_sq_a,
            pt_sq_b,
            pt_filter_a,
            pt_filter_b,
            pt_filter_params,
            pt_sample,
            frame_group,
            material_tex,
            material_tex_view,
            post_groups,
            post_blit_pipeline,
            post_blit_group,
            material_sampler,
            material_sampler_clamp,
            material_tex_layers: INITIAL_TEXTURE_LAYERS,
            sky_env_tex,
            sky_env_view,
            sky_env_key: 0,
            fog_noise_tex,
            fog_noise_view,
            fog_noise_placeholder_view,
            fog_noise_key: 0,
            fog_heightmap_tex,
            fog_heightmap_view,
            fog_heightmap_placeholder_view,
            fog_heightmap_key: 0,
            sg_env_tex,
            sg_env_view,
            sg_env_keys: [0; crate::textures::SG_ENV_LAYERS],
            sg_env_zeroed: false,
            sky_bake_tex: None,
            sky_bake_view: None,
            sky_group_bake: false,
            textures_uploaded: 0,
            texture_gens: Vec::new(),
            material_data_tex,
            material_data_tex_view,
            material_data_tex_layers: INITIAL_TEXTURE_LAYERS,
            data_textures_uploaded: 0,
            data_texture_gens: Vec::new(),
            frame_group_compute,
            geometry_group,
            geometry_sg_group,
            glass_sg_group,
            graph_params_buffer,
            cull_group,
            shadow_cull_group,
            shadow_cull_buffer,
            cull_capacity: INITIAL_MESH_CAPACITY,
            shadow_cull_capacity: INITIAL_MESH_CAPACITY,
            shadow_volume_vps,
            point_face_vp_buffer,
            point_face_ids,
            point_face_vp_groups,
            shadow_point_pipeline,
            shadow_point_skinned_pipeline,
            frame_mesh_count: 0,
            frame_shadow_slots: Vec::new(),
            frame_shadow_total: 0,
            surface_variants: Vec::new(),
            variant_hashes: HashMap::new(),
            graph_draws: Vec::new(),
            glass_graph_draws: Vec::new(),
            bgl_shadow_vp,
            bgl_shadow_cull,
            decal_storage,
            shadow_vp_buffers,
            shadow_time_buffer,
            shadow_mesh_ids,
            shadow_vp_groups,
            shadow_atlas,
            shadow_atlas_view,
            fog_volume,
            fog_volume_view,
            fog_grid,
            point_shadow_atlas_view,
            meshes,
            mesh_gens,
            linear_sampler,
            comparison_sampler,
            sg_user_white: None,
            sg_user_white_array: None,
            sg_user_textures: HashMap::new(),
            rt,
            groups,
            target_format,
        }
    }

    /// Лейауты бинд-групп кадра: статичные дескрипторы, общие для всех
    /// пайплайнов и групп (device нужен только на create_bind_group_layout).
    fn create_layouts(device: &Device) -> FrameLayouts {
        // --- Лейауты -----------------------------------------------------
        let bgl_frame = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("bgl frame"),
            entries: &bgl_frame_entries(),
        });

        // Тот же Frame-uniform для compute-стадий (fog scatter).
        let bgl_frame_compute = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("bgl frame compute"),
            entries: &bgl_frame_compute_entries(),
        });

        // Геометрия (фаза 5): storage-инстансы + cull-буфер для vertex-пуллинга.
        let bgl_geometry = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("bgl geometry"),
            entries: &bgl_geometry_entries(),
        });

        // Тот же набор + страница параметров графов (SG8, b3): layout
        // ТОЛЬКО surface-вариантов — дефолтный путь (и тени, чей layout
        // делит bgl_geometry) не получает лишний биндинг.
        let bgl_geometry_sg = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("bgl geometry sg"),
            entries: &bgl_geometry_sg_entries(),
        });

        // Тот же набор с записью для compute-куллинга.
        let bgl_cull_compute = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("bgl cull compute"),
            entries: &bgl_cull_compute_entries(),
        });

        let bgl_shadow_vp = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("bgl shadow vp"),
            entries: &bgl_shadow_vp_entries(),
        });

        let bgl_shadow_cull = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("bgl shadow cull"),
            entries: &bgl_shadow_cull_entries(),
        });

        let bgl_light = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("bgl light pass"),
            entries: &bgl_light_entries(),
        });

        let bgl_sky = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("bgl sky"),
            entries: &bgl_sky_entries(),
        });

        let bgl_composite = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("bgl composite"),
            entries: &bgl_composite_entries(),
        });

        let bgl_blit = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("bgl blit"),
            entries: &bgl_blit_entries(),
        });

        // Шейдер-графы (SG4): входы пост-пасса — цвет, глубина, сэмплер,
        // альбедо-массив (зеркалит shaders/post_graph.wgsl).
        let bgl_sg_post = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("bgl sg post"),
            entries: &bgl_sg_post_entries(),
        });

        let bgl_gtao_main = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("bgl gtao main"),
            entries: &bgl_gtao_main_entries(),
        });

        let bgl_gtao_denoise = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("bgl gtao denoise"),
            entries: &bgl_gtao_denoise_entries(),
        });

        // Compute-графы (SG15): входы шаблона compute_graph.wgsl.
        let bgl_sg_compute = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("bgl sg compute"),
            entries: &bgl_sg_compute_entries(),
        });

        let bgl_taa = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("bgl taa"),
            entries: &bgl_taa_entries(),
        });

        // Bloom (Beautify): источник + слой ре-адда + сэмплер (общая для
        // down/up-пассов; down-пассы биндят src в оба слота).
        let bgl_bloom = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("bgl bloom"),
            entries: &bgl_bloom_entries(),
        });

        // Автоэкспозиция: TAA-выход + сэмплер + состояние (storage rw).
        let bgl_exposure = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("bgl exposure"),
            entries: &bgl_exposure_entries(),
        });

        // Пирамида глубины (этап 34b): сид (глубина → storage) и даунсемпл
        // (мип → мип). Биндинги 0/1 и 2/3 — два разных типа источника.
        let bgl_depth_pyramid_seed = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("bgl depth pyramid seed"),
            entries: &bgl_depth_pyramid_seed_entries(),
        });
        let bgl_depth_pyramid_down = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("bgl depth pyramid down"),
            entries: &bgl_depth_pyramid_down_entries(),
        });

        // DoF v1: выход TAA + главная глубина + сэмплер.
        let bgl_dof = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("bgl dof"),
            entries: &bgl_dof_entries(),
        });

        // Lens flares: выход TAA + глубина + сэмплер.
        let bgl_flares = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("bgl flares"),
            entries: &bgl_flares_entries(),
        });

        let bgl_decal = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("bgl decal"),
            entries: &bgl_decal_entries(),
        });

        let bgl_fog_scatter = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("bgl fog scatter"),
            entries: &bgl_fog_scatter_entries(),
        });

        let bgl_fog_apply = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("bgl fog apply"),
            entries: &bgl_fog_apply_entries(),
        });

        let bgl_ssr = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("bgl ssr"),
            entries: &bgl_ssr_entries(),
        });

        let bgl_cas = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("bgl cas"),
            entries: &bgl_cas_entries(),
        });

        // FSR 1.0 (фаза 5): EASU читает текстуру сэмплером, RCAS — texelFetch.
        let bgl_easu = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("bgl easu"),
            entries: &bgl_easu_entries(),
        });
        let bgl_rcas = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("bgl rcas"),
            entries: &bgl_rcas_entries(),
        });

        // Мягкие тени Tiny Glade (фаза 5b): марч читает атлас, TAA — массивы.
        let bgl_shadow_march = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("bgl shadow march"),
            entries: &bgl_shadow_march_entries(),
        });
        let bgl_shadow_taa = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("bgl shadow taa"),
            entries: &bgl_shadow_taa_entries(),
        });

        // Blur поля видимости теней: источник R8 + линейный сэмплер.
        let bgl_shadow_blur = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("bgl shadow blur"),
            entries: &bgl_shadow_blur_entries(),
        });

        let bgl_gi_trace = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("bgl gi trace"),
            entries: &bgl_gi_trace_entries(),
        });

        // SSR-фолбэк (фаза 5c): компакция промахов + трасса по прокси-BVH.
        let bgl_ssr_fallback = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("bgl ssr fallback"),
            entries: &bgl_ssr_fallback_entries(),
        });

        let bgl_gi_apply = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("bgl gi apply"),
            entries: &bgl_gi_apply_entries(),
        });

        // Path tracer (фаза 5d): compute — accum read_write, HDR-таргет write,
        // прокси на слоте 9 (конвенция proxies.wgsl).
        let bgl_pt = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("bgl pathtrace"),
            entries: &bgl_pt_entries(),
        });

        // Денойз à-trous (группа фильтра): вход/выход-буферы, GBuffer для
        // edge-stopping весов, params (шаг итерации). Флаг денойза живёт в
        // frame.shadows.w — params пишутся один раз при создании (шаги —
        // константы), а флаг меняется в рантайме без пересборки групп.
        let bgl_pt_filter = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("bgl pathtrace filter"),
            entries: &bgl_pt_filter_entries(),
        });

        // Пост-полировка накопителя (этап B): вход-текстура (pt_display или
        // pol_a), выход-storage pol, GBuffer для весов, params (шаг 4/8).
        let bgl_pt_post = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("bgl pathtrace post"),
            entries: &bgl_pt_post_entries(),
        });

        // Аддитивное применение непрямого света (indirect_apply.wgsl).
        let bgl_indirect_apply = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("bgl indirect apply"),
            entries: &bgl_indirect_apply_entries(),
        });

        // Стекло (forward-пасс прозрачных): инстансы, trans-список (динамич.
        // offset), копия сцены, глубина, сэмплер.
        let bgl_glass = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("bgl glass"),
            entries: &bgl_glass_entries(),
        });

        // Стекло SG-вариантов (SG8): то же + страница параметров (b5).
        // Дефолтный glass-пайплайн остаётся на bgl_glass без лишнего
        // биндинга.
        let bgl_glass_sg = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("bgl glass sg"),
            entries: &bgl_glass_sg_entries(),
        });

        // Частицы (этап 17): записи + uniform системы (динамический offset)
        // + глубина для мягких частиц.
        let bgl_particles = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("bgl particles"),
            entries: &bgl_particles_entries(),
        });

        // Вспышка поверхности (клик в «Поверхностях»): uniform mat4 модели
        // + vec4 цвета на кадр.
        let bgl_surface_flash = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("bgl surface flash"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: BufferSize::new(80),
                },
                count: None,
            }],
        });

        // Контур выделения (Unity-стиль): маска R8, поиск края во фрагменте.
        let bgl_outline_edge = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("bgl outline edge"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Texture {
                    sample_type: wgpu::TextureSampleType::Float { filterable: false },
                    view_dimension: TextureViewDimension::D2,
                    multisampled: false,
                },
                count: None,
            }],
        });
        FrameLayouts {
            bgl_frame,
            bgl_frame_compute,
            bgl_geometry,
            bgl_geometry_sg,
            bgl_cull_compute,
            bgl_shadow_vp,
            bgl_shadow_cull,
            bgl_light,
            bgl_sky,
            bgl_composite,
            bgl_blit,
            bgl_sg_post,
            bgl_gtao_main,
            bgl_gtao_denoise,
            bgl_sg_compute,
            bgl_taa,
            bgl_bloom,
            bgl_exposure,
            bgl_depth_pyramid_seed,
            bgl_depth_pyramid_down,
            bgl_dof,
            bgl_flares,
            bgl_decal,
            bgl_fog_scatter,
            bgl_fog_apply,
            bgl_ssr,
            bgl_cas,
            bgl_easu,
            bgl_rcas,
            bgl_shadow_march,
            bgl_shadow_taa,
            bgl_shadow_blur,
            bgl_gi_trace,
            bgl_ssr_fallback,
            bgl_gi_apply,
            bgl_pt,
            bgl_pt_filter,
            bgl_pt_post,
            bgl_indirect_apply,
            bgl_glass,
            bgl_glass_sg,
            bgl_particles,
            bgl_surface_flash,
            bgl_outline_edge,
        }
    }

    /// Модули шейдеров кадра: WGSL грузится include_str! и компилируется
    /// разом на старте — ошибки валидации видны до первого кадра.
    fn create_shaders(device: &Device) -> FrameShaders {
        let mesh_shader = shader(
            device,
            "mesh.wgsl",
            include_str!("../../../shaders/mesh.wgsl"),
        );
        let shadow_shader = shader(
            device,
            "shadow.wgsl",
            include_str!("../../../shaders/shadow.wgsl"),
        );
        let light_shader = shader(
            device,
            "light.wgsl",
            include_str!("../../../shaders/light.wgsl"),
        );
        let sky_shader = shader(
            device,
            "sky.wgsl",
            include_str!("../../../shaders/sky.wgsl"),
        );
        let composite_shader = shader(
            device,
            "composite.wgsl",
            include_str!("../../../shaders/composite.wgsl"),
        );
        let blit_shader = shader(
            device,
            "blit.wgsl",
            include_str!("../../../shaders/blit.wgsl"),
        );
        let gtao_shader = shader(
            device,
            "gtao.wgsl",
            include_str!("../../../shaders/gtao.wgsl"),
        );
        let taa_shader = shader(
            device,
            "taa.wgsl",
            include_str!("../../../shaders/taa.wgsl"),
        );
        let decal_shader = shader(
            device,
            "decal.wgsl",
            include_str!("../../../shaders/decal.wgsl"),
        );
        let fog_scatter_shader = shader(
            device,
            "fog_scatter.wgsl",
            include_str!("../../../shaders/fog_scatter.wgsl"),
        );
        let fog_apply_shader = shader(
            device,
            "fog_apply.wgsl",
            include_str!("../../../shaders/fog_apply.wgsl"),
        );
        let ssr_shader = shader(
            device,
            "ssr.wgsl",
            include_str!("../../../shaders/ssr.wgsl"),
        );
        let cas_shader = shader(
            device,
            "cas.wgsl",
            include_str!("../../../shaders/cas.wgsl"),
        );
        let gi_trace_shader = shader(
            device,
            "gi_trace.wgsl",
            include_str!("../../../shaders/gi_trace.wgsl"),
        );
        let gi_apply_shader = shader(
            device,
            "gi_apply.wgsl",
            include_str!("../../../shaders/gi_apply.wgsl"),
        );
        let outline_shader = shader(
            device,
            "outline.wgsl",
            include_str!("../../../shaders/outline.wgsl"),
        );
        let grid_shader = shader(
            device,
            "grid.wgsl",
            include_str!("../../../shaders/grid.wgsl"),
        );
        let surface_flash_shader = shader(
            device,
            "surface_flash.wgsl",
            include_str!("../../../shaders/surface_flash.wgsl"),
        );
        let bloom_shader = shader(
            device,
            "bloom.wgsl",
            include_str!("../../../shaders/bloom.wgsl"),
        );
        let exposure_shader = shader(
            device,
            "exposure.wgsl",
            include_str!("../../../shaders/exposure.wgsl"),
        );
        let dof_shader = shader(
            device,
            "dof.wgsl",
            include_str!("../../../shaders/dof.wgsl"),
        );
        let flares_shader = shader(
            device,
            "flares.wgsl",
            include_str!("../../../shaders/flares.wgsl"),
        );
        let shadow_blur_shader = shader(
            device,
            "shadow_blur.wgsl",
            include_str!("../../../shaders/shadow_blur.wgsl"),
        );
        let shadow_march_shader = shader(
            device,
            "shadow_march.wgsl",
            include_str!("../../../shaders/shadow_march.wgsl"),
        );
        let shadow_taa_shader = shader(
            device,
            "shadow_taa.wgsl",
            include_str!("../../../shaders/shadow_taa.wgsl"),
        );
        let ssr_fallback_shader = shader(
            device,
            "ssr_fallback.wgsl",
            include_str!("../../../shaders/ssr_fallback.wgsl"),
        );
        let pt_shader = shader(
            device,
            "pathtrace.wgsl",
            include_str!("../../../shaders/pathtrace.wgsl"),
        );
        let indirect_apply_shader = shader(
            device,
            "indirect_apply.wgsl",
            include_str!("../../../shaders/indirect_apply.wgsl"),
        );
        let glass_shader = shader(
            device,
            "glass.wgsl",
            include_str!("../../../shaders/glass.wgsl"),
        );
        let particle_shader = shader(
            device,
            "particles.wgsl",
            include_str!("../../../shaders/particles.wgsl"),
        );
        let cull_shader = shader(
            device,
            "cull.wgsl",
            include_str!("../../../shaders/cull.wgsl"),
        );
        let shadow_cull_shader = shader(
            device,
            "shadow_cull.wgsl",
            include_str!("../../../shaders/shadow_cull.wgsl"),
        );
        FrameShaders {
            blit_shader,
            bloom_shader,
            cas_shader,
            composite_shader,
            cull_shader,
            shadow_cull_shader,
            decal_shader,
            dof_shader,
            exposure_shader,
            flares_shader,
            fog_apply_shader,
            fog_scatter_shader,
            gi_apply_shader,
            gi_trace_shader,
            glass_shader,
            grid_shader,
            indirect_apply_shader,
            light_shader,
            mesh_shader,
            outline_shader,
            particle_shader,
            pt_shader,
            shadow_blur_shader,
            shadow_march_shader,
            shadow_shader,
            shadow_taa_shader,
            sky_shader,
            gtao_shader,
            ssr_fallback_shader,
            ssr_shader,
            taa_shader,
            surface_flash_shader,
        }
    }

    /// Пайплайны кадра: связывают лейауты с шейдерами; форматы таргетов —
    /// из gbuffer_spec/RenderTargets, расхождение ловит валидатор wgpu.
    fn create_pipelines(
        device: &Device,
        layouts: &FrameLayouts,
        shaders: &FrameShaders,
        target_format: TextureFormat,
    ) -> FramePipelines {
        let FrameLayouts {
            bgl_frame,
            bgl_frame_compute,
            bgl_geometry,
            bgl_cull_compute,
            bgl_shadow_vp,
            bgl_shadow_cull,
            bgl_light,
            bgl_sky,
            bgl_composite,
            bgl_blit,
            bgl_gtao_main,
            bgl_gtao_denoise,
            bgl_taa,
            bgl_bloom,
            bgl_exposure,
            bgl_depth_pyramid_seed,
            bgl_depth_pyramid_down,
            bgl_dof,
            bgl_flares,
            bgl_decal,
            bgl_fog_scatter,
            bgl_fog_apply,
            bgl_ssr,
            bgl_cas,
            bgl_easu,
            bgl_rcas,
            bgl_shadow_march,
            bgl_shadow_taa,
            bgl_shadow_blur,
            bgl_gi_trace,
            bgl_ssr_fallback,
            bgl_gi_apply,
            bgl_pt,
            bgl_pt_filter,
            bgl_pt_post,
            bgl_indirect_apply,
            bgl_glass,
            bgl_particles,
            bgl_surface_flash,
            bgl_outline_edge,
            ..
        } = layouts.clone();
        let FrameShaders {
            blit_shader,
            bloom_shader,
            cas_shader,
            composite_shader,
            cull_shader,
            shadow_cull_shader,
            decal_shader,
            dof_shader,
            exposure_shader,
            flares_shader,
            fog_apply_shader,
            fog_scatter_shader,
            gi_apply_shader,
            gi_trace_shader,
            glass_shader,
            grid_shader,
            indirect_apply_shader,
            light_shader,
            mesh_shader,
            outline_shader,
            particle_shader,
            pt_shader,
            shadow_blur_shader,
            shadow_march_shader,
            shadow_shader,
            shadow_taa_shader,
            sky_shader,
            gtao_shader,
            ssr_fallback_shader,
            ssr_shader,
            taa_shader,
            surface_flash_shader,
        } = shaders.clone();
        // --- Пайплайны -------------------------------------------------
        let shadow_pipeline = device.create_render_pipeline(&RenderPipelineDescriptor {
            label: Some("shadow depth"),
            layout: Some(&pipeline_layout(
                device,
                &[Some(&bgl_shadow_vp), Some(&bgl_geometry)],
            )),
            vertex: VertexState {
                module: &shadow_shader,
                entry_point: Some("vs_shadow"),
                buffers: &[Some(vertex_layout())],
                compilation_options: Default::default(),
            },
            // Фрагментная стадия (срез альфы, листва): depth-only запись
            // остаётся, цветовых целей нет.
            fragment: Some(FragmentState {
                module: &shadow_shader,
                entry_point: Some("fs_shadow"),
                targets: &[],
                compilation_options: Default::default(),
            }),
            primitive: PrimitiveState::default(),
            depth_stencil: Some(DepthStencilState {
                format: gbuffer_spec::DEPTH_FORMAT,
                depth_write_enabled: Some(true),
                depth_compare: Some(CompareFunction::Less),
                stencil: Default::default(),
                bias: Default::default(),
            }),
            multisample: MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });

        // Скин-вариант shadow (этап 13c): + вторая vertex-запись, вход
        // vs_shadow_skinned (JOINTS/WEIGHTS, палитра в bgl_geometry@2).
        let shadow_skinned_pipeline = device.create_render_pipeline(&RenderPipelineDescriptor {
            label: Some("shadow depth skinned"),
            layout: Some(&pipeline_layout(
                device,
                &[Some(&bgl_shadow_vp), Some(&bgl_geometry)],
            )),
            vertex: VertexState {
                module: &shadow_shader,
                entry_point: Some("vs_shadow_skinned"),
                buffers: &[Some(vertex_layout()), Some(skin_layout())],
                compilation_options: Default::default(),
            },
            // Фрагментная стадия (срез альфы, листва): depth-only запись
            // остаётся, цветовых целей нет.
            fragment: Some(FragmentState {
                module: &shadow_shader,
                entry_point: Some("fs_shadow"),
                targets: &[],
                compilation_options: Default::default(),
            }),
            primitive: PrimitiveState::default(),
            depth_stencil: Some(DepthStencilState {
                format: gbuffer_spec::DEPTH_FORMAT,
                depth_write_enabled: Some(true),
                depth_compare: Some(CompareFunction::Less),
                stencil: Default::default(),
                bias: Default::default(),
            }),
            multisample: MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });

        // Грани точечных (38d): те же BGL, глубина — линейная дистанция
        // (перезапись z в vs_point_shadow; сэмплер сравнивает ту же величину).
        let shadow_point_pipeline = device.create_render_pipeline(&RenderPipelineDescriptor {
            label: Some("point shadow depth"),
            layout: Some(&pipeline_layout(
                device,
                &[Some(&bgl_shadow_vp), Some(&bgl_geometry)],
            )),
            vertex: VertexState {
                module: &shadow_shader,
                entry_point: Some("vs_point_shadow"),
                buffers: &[Some(vertex_layout())],
                compilation_options: Default::default(),
            },
            // Фрагментная стадия (срез альфы, листва): depth-only запись
            // остаётся, цветовых целей нет.
            fragment: Some(FragmentState {
                module: &shadow_shader,
                entry_point: Some("fs_shadow"),
                targets: &[],
                compilation_options: Default::default(),
            }),
            primitive: PrimitiveState::default(),
            depth_stencil: Some(DepthStencilState {
                format: gbuffer_spec::DEPTH_FORMAT,
                depth_write_enabled: Some(true),
                depth_compare: Some(CompareFunction::Less),
                stencil: Default::default(),
                bias: Default::default(),
            }),
            multisample: MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });
        // Скин-вариант граней (JOINTS/WEIGHTS второй записью).
        let shadow_point_skinned_pipeline =
            device.create_render_pipeline(&RenderPipelineDescriptor {
                label: Some("point shadow depth skinned"),
                layout: Some(&pipeline_layout(
                    device,
                    &[Some(&bgl_shadow_vp), Some(&bgl_geometry)],
                )),
                vertex: VertexState {
                    module: &shadow_shader,
                    entry_point: Some("vs_point_shadow_skinned"),
                    buffers: &[Some(vertex_layout()), Some(skin_layout())],
                    compilation_options: Default::default(),
                },
                // Фрагментная стадия (срез альфы, листва): depth-only запись
                // остаётся, цветовых целей нет.
                fragment: Some(FragmentState {
                    module: &shadow_shader,
                    entry_point: Some("fs_shadow"),
                    targets: &[],
                    compilation_options: Default::default(),
                }),
                primitive: PrimitiveState::default(),
                depth_stencil: Some(DepthStencilState {
                    format: gbuffer_spec::DEPTH_FORMAT,
                    depth_write_enabled: Some(true),
                    depth_compare: Some(CompareFunction::Less),
                    stencil: Default::default(),
                    bias: Default::default(),
                }),
                multisample: MultisampleState::default(),
                multiview_mask: None,
                cache: None,
            });

        let gbuffer_targets = gbuffer_target_states();
        let gbuffer_pipeline = device.create_render_pipeline(&RenderPipelineDescriptor {
            label: Some("gbuffer"),
            layout: Some(&pipeline_layout(
                device,
                &[Some(&bgl_frame), Some(&bgl_geometry)],
            )),
            vertex: VertexState {
                module: &mesh_shader,
                entry_point: Some("vs_mesh"),
                buffers: &[Some(vertex_layout())],
                compilation_options: Default::default(),
            },
            fragment: Some(FragmentState {
                module: &mesh_shader,
                entry_point: Some("fs_gbuffer"),
                targets: &gbuffer_targets,
                compilation_options: Default::default(),
            }),
            primitive: PrimitiveState::default(),
            depth_stencil: Some(DepthStencilState {
                format: gbuffer_spec::DEPTH_FORMAT,
                depth_write_enabled: Some(true),
                depth_compare: Some(CompareFunction::Less),
                stencil: Default::default(),
                bias: Default::default(),
            }),
            multisample: MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });

        // Скин-вариант gbuffer (этап 13c): vs_mesh_skinned с JOINTS/WEIGHTS.
        let gbuffer_skinned_pipeline = device.create_render_pipeline(&RenderPipelineDescriptor {
            label: Some("gbuffer skinned"),
            layout: Some(&pipeline_layout(
                device,
                &[Some(&bgl_frame), Some(&bgl_geometry)],
            )),
            vertex: VertexState {
                module: &mesh_shader,
                entry_point: Some("vs_mesh_skinned"),
                buffers: &[Some(vertex_layout()), Some(skin_layout())],
                compilation_options: Default::default(),
            },
            fragment: Some(FragmentState {
                module: &mesh_shader,
                entry_point: Some("fs_gbuffer"),
                targets: &gbuffer_targets,
                compilation_options: Default::default(),
            }),
            primitive: PrimitiveState::default(),
            depth_stencil: Some(DepthStencilState {
                format: gbuffer_spec::DEPTH_FORMAT,
                depth_write_enabled: Some(true),
                depth_compare: Some(CompareFunction::Less),
                stencil: Default::default(),
                bias: Default::default(),
            }),
            multisample: MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });

        // Material override (этап 34c): та же геометрия, что у gbuffer, но
        // атрибут режима пишется прямо в LightBuffer (свет-стадии скипнуты).
        let debug_override_shader = shader(
            device,
            "debug_override.wgsl",
            include_str!("../../../shaders/debug_override.wgsl"),
        );
        let debug_override_pipeline = device.create_render_pipeline(&RenderPipelineDescriptor {
            label: Some("debug override"),
            layout: Some(&pipeline_layout(
                device,
                &[Some(&bgl_frame), Some(&bgl_geometry)],
            )),
            vertex: VertexState {
                module: &debug_override_shader,
                entry_point: Some("vs_override"),
                buffers: &[Some(vertex_layout())],
                compilation_options: Default::default(),
            },
            fragment: Some(FragmentState {
                module: &debug_override_shader,
                entry_point: Some("fs_override"),
                targets: &gbuffer_targets,
                compilation_options: Default::default(),
            }),
            primitive: PrimitiveState::default(),
            depth_stencil: Some(DepthStencilState {
                format: gbuffer_spec::DEPTH_FORMAT,
                depth_write_enabled: Some(true),
                depth_compare: Some(CompareFunction::Less),
                stencil: Default::default(),
                bias: Default::default(),
            }),
            multisample: MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });
        let debug_override_skinned_pipeline =
            device.create_render_pipeline(&RenderPipelineDescriptor {
                label: Some("debug override skinned"),
                layout: Some(&pipeline_layout(
                    device,
                    &[Some(&bgl_frame), Some(&bgl_geometry)],
                )),
                vertex: VertexState {
                    module: &debug_override_shader,
                    entry_point: Some("vs_override_skinned"),
                    buffers: &[Some(vertex_layout()), Some(skin_layout())],
                    compilation_options: Default::default(),
                },
                fragment: Some(FragmentState {
                    module: &debug_override_shader,
                    entry_point: Some("fs_override"),
                    targets: &gbuffer_targets,
                    compilation_options: Default::default(),
                }),
                primitive: PrimitiveState::default(),
                depth_stencil: Some(DepthStencilState {
                    format: gbuffer_spec::DEPTH_FORMAT,
                    depth_write_enabled: Some(true),
                    depth_compare: Some(CompareFunction::Less),
                    stencil: Default::default(),
                    bias: Default::default(),
                }),
                multisample: MultisampleState::default(),
                multiview_mask: None,
                cache: None,
            });

        // Wireframe (этап 34d): LineList по edge-индексам меша, один таргет
        // (LightBuffer), глубина read-only с pull-байсом — линии лежат на
        // поверхностях и без него мерцают z-файтингом.
        let debug_wireframe_shader = shader(
            device,
            "debug_wireframe.wgsl",
            include_str!("../../../shaders/debug_wireframe.wgsl"),
        );
        // Без depth bias: WebGPU запрещает bias для не-triangle топологий;
        // LessEqual хватает — глубина рёбер совпадает с глубиной поверхности.
        let wireframe_depth = || DepthStencilState {
            format: gbuffer_spec::DEPTH_FORMAT,
            depth_write_enabled: Some(false),
            depth_compare: Some(CompareFunction::LessEqual),
            stencil: Default::default(),
            bias: Default::default(),
        };
        let debug_wireframe_pipeline = device.create_render_pipeline(&RenderPipelineDescriptor {
            label: Some("debug wireframe"),
            layout: Some(&pipeline_layout(
                device,
                &[Some(&bgl_frame), Some(&bgl_geometry)],
            )),
            vertex: VertexState {
                module: &debug_wireframe_shader,
                entry_point: Some("vs_wireframe"),
                buffers: &[Some(vertex_layout())],
                compilation_options: Default::default(),
            },
            fragment: Some(FragmentState {
                module: &debug_wireframe_shader,
                entry_point: Some("fs_wireframe"),
                targets: &[Some(ColorTargetState {
                    format: gbuffer_spec::LIGHT_BUFFER_FORMAT,
                    blend: None,
                    write_mask: ColorWrites::ALL,
                })],
                compilation_options: Default::default(),
            }),
            primitive: PrimitiveState {
                topology: PrimitiveTopology::LineList,
                ..Default::default()
            },
            depth_stencil: Some(wireframe_depth()),
            multisample: MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });
        // Overdraw-хитмапы (этап 34e): те же дро, аддитивный блендинг 1/32
        // на слой, depth test off — счёт слоёв читает композит (jet-шкала).
        let overdraw_blend = Some(BlendState {
            color: BlendComponent {
                src_factor: wgpu::BlendFactor::One,
                dst_factor: wgpu::BlendFactor::One,
                operation: wgpu::BlendOperation::Add,
            },
            alpha: BlendComponent {
                src_factor: wgpu::BlendFactor::One,
                dst_factor: wgpu::BlendFactor::One,
                operation: wgpu::BlendOperation::Add,
            },
        });
        let overdraw_targets = &[Some(ColorTargetState {
            format: gbuffer_spec::LIGHT_BUFFER_FORMAT,
            blend: overdraw_blend,
            write_mask: ColorWrites::ALL,
        })];
        let debug_overdraw_pipeline = device.create_render_pipeline(&RenderPipelineDescriptor {
            label: Some("debug overdraw"),
            layout: Some(&pipeline_layout(
                device,
                &[Some(&bgl_frame), Some(&bgl_geometry)],
            )),
            vertex: VertexState {
                module: &debug_override_shader,
                entry_point: Some("vs_override"),
                buffers: &[Some(vertex_layout())],
                compilation_options: Default::default(),
            },
            fragment: Some(FragmentState {
                module: &debug_override_shader,
                entry_point: Some("fs_overdraw"),
                targets: overdraw_targets,
                compilation_options: Default::default(),
            }),
            primitive: PrimitiveState::default(),
            depth_stencil: None,
            multisample: MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });
        let debug_overdraw_skinned_pipeline =
            device.create_render_pipeline(&RenderPipelineDescriptor {
                label: Some("debug overdraw skinned"),
                layout: Some(&pipeline_layout(
                    device,
                    &[Some(&bgl_frame), Some(&bgl_geometry)],
                )),
                vertex: VertexState {
                    module: &debug_override_shader,
                    entry_point: Some("vs_override_skinned"),
                    buffers: &[Some(vertex_layout()), Some(skin_layout())],
                    compilation_options: Default::default(),
                },
                fragment: Some(FragmentState {
                    module: &debug_override_shader,
                    entry_point: Some("fs_overdraw"),
                    targets: overdraw_targets,
                    compilation_options: Default::default(),
                }),
                primitive: PrimitiveState::default(),
                depth_stencil: None,
                multisample: MultisampleState::default(),
                multiview_mask: None,
                cache: None,
            });

        let debug_wireframe_skinned_pipeline =
            device.create_render_pipeline(&RenderPipelineDescriptor {
                label: Some("debug wireframe skinned"),
                layout: Some(&pipeline_layout(
                    device,
                    &[Some(&bgl_frame), Some(&bgl_geometry)],
                )),
                vertex: VertexState {
                    module: &debug_wireframe_shader,
                    entry_point: Some("vs_wireframe_skinned"),
                    buffers: &[Some(vertex_layout()), Some(skin_layout())],
                    compilation_options: Default::default(),
                },
                fragment: Some(FragmentState {
                    module: &debug_wireframe_shader,
                    entry_point: Some("fs_wireframe"),
                    targets: &[Some(ColorTargetState {
                        format: gbuffer_spec::LIGHT_BUFFER_FORMAT,
                        blend: None,
                        write_mask: ColorWrites::ALL,
                    })],
                    compilation_options: Default::default(),
                }),
                primitive: PrimitiveState {
                    topology: PrimitiveTopology::LineList,
                    ..Default::default()
                },
                depth_stencil: Some(wireframe_depth()),
                multisample: MultisampleState::default(),
                multiview_mask: None,
                cache: None,
            });

        // Оверлей редактора (этап 3): инвертированный хулл выделенного
        // инстанса. Depth read-only (тест по готовой глубине, запись —
        // только в fogged), cull Front — рисуются задние грани расширенного
        // хулла = силуэт. Материалы инстансов не трогает (PT-сброс не нужен).
        // Контур выделения (Unity-стиль), шаг 1: заливка выделенных
        // инстансов в маску R8 по глубине сцены (read-only LessEqual,
        // cull нет — плоскости тоже дают силуэт).
        let selection_mask_pipeline = device.create_render_pipeline(&RenderPipelineDescriptor {
            label: Some("editor selection mask"),
            layout: Some(&pipeline_layout(
                device,
                &[Some(&bgl_frame), Some(&bgl_geometry)],
            )),
            vertex: VertexState {
                module: &outline_shader,
                entry_point: Some("vs_selection_mask"),
                buffers: &[Some(vertex_layout())],
                compilation_options: Default::default(),
            },
            fragment: Some(FragmentState {
                module: &outline_shader,
                entry_point: Some("fs_selection_mask"),
                targets: &[Some(ColorTargetState {
                    format: TextureFormat::R8Unorm,
                    blend: None,
                    write_mask: ColorWrites::ALL,
                })],
                compilation_options: Default::default(),
            }),
            primitive: PrimitiveState::default(),
            depth_stencil: Some(DepthStencilState {
                format: gbuffer_spec::DEPTH_FORMAT,
                depth_write_enabled: Some(false),
                depth_compare: Some(CompareFunction::LessEqual),
                stencil: Default::default(),
                bias: Default::default(),
            }),
            multisample: MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });
        // Шаг 2: fullscreen поиск края маски (крест Робертса) — оранжевый
        // контур ~2 px с мягкой альфой поверх кадра (fogged, до TAA).
        let outline_edge_pipeline = device.create_render_pipeline(&RenderPipelineDescriptor {
            label: Some("editor outline edge"),
            layout: Some(&pipeline_layout(device, &[Some(&bgl_outline_edge)])),
            vertex: fullscreen_vertex_state(&outline_shader),
            fragment: Some(FragmentState {
                module: &outline_shader,
                entry_point: Some("fs_outline_edge"),
                targets: &[Some(ColorTargetState {
                    format: gbuffer_spec::LIGHT_BUFFER_FORMAT,
                    blend: Some(BlendState::ALPHA_BLENDING),
                    write_mask: ColorWrites::ALL,
                })],
                compilation_options: Default::default(),
            }),
            primitive: PrimitiveState::default(),
            depth_stencil: None,
            multisample: MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });

        // Сетка земли редактора (этап 24a): CPU-линии одним LineList-дро.
        // Blend поверх кадра (fogged), глубина read-only LessEqual — сетка
        // за геометрией скрыта. Материалы не трогает (PT-сброс не нужен).
        let grid_pipeline = device.create_render_pipeline(&RenderPipelineDescriptor {
            label: Some("editor grid"),
            layout: Some(&pipeline_layout(device, &[Some(&bgl_frame)])),
            vertex: VertexState {
                module: &grid_shader,
                entry_point: Some("vs_grid"),
                buffers: &[Some(VertexBufferLayout {
                    array_stride: 24,
                    step_mode: VertexStepMode::Vertex,
                    attributes: &[
                        VertexAttribute {
                            offset: 0,
                            shader_location: 0,
                            format: VertexFormat::Float32x3,
                        },
                        VertexAttribute {
                            offset: 12,
                            shader_location: 1,
                            format: VertexFormat::Float32x3,
                        },
                    ],
                })],
                compilation_options: Default::default(),
            },
            fragment: Some(FragmentState {
                module: &grid_shader,
                entry_point: Some("fs_grid"),
                targets: &[Some(ColorTargetState {
                    format: gbuffer_spec::LIGHT_BUFFER_FORMAT,
                    blend: Some(BlendState::ALPHA_BLENDING),
                    write_mask: ColorWrites::ALL,
                })],
                compilation_options: Default::default(),
            }),
            primitive: PrimitiveState {
                topology: wgpu::PrimitiveTopology::LineList,
                ..Default::default()
            },
            depth_stencil: Some(DepthStencilState {
                format: gbuffer_spec::DEPTH_FORMAT,
                depth_write_enabled: Some(false),
                depth_compare: Some(CompareFunction::LessEqual),
                stencil: Default::default(),
                bias: Default::default(),
            }),
            multisample: MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });
        let grid_vertex_capacity: u64 = 256 * 1024; // f32 (1 МиБ)
        let grid_vertex_buffer = device.create_buffer(&BufferDescriptor {
            label: Some("editor grid lines"),
            size: grid_vertex_capacity * 4,
            usage: BufferUsages::VERTEX | BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });

        // Вспышка поверхности (клик в «Поверхностях» инспектора): CPU-
        // треугольники локальных координат одним TriangleList-дро. Аддитив
        // в fogged (как свет в LightBuffer) — видна на любом альбедо;
        // глубина read-only LessEqual + bias: совпадает с полигонами меша
        // без z-fight. Начальная ёмкость — 1 МиБ f32, растёт по ассету.
        let surface_flash_pipeline = device.create_render_pipeline(&RenderPipelineDescriptor {
            label: Some("surface flash"),
            layout: Some(&pipeline_layout(
                device,
                &[Some(&bgl_frame), Some(&bgl_surface_flash)],
            )),
            vertex: VertexState {
                module: &surface_flash_shader,
                entry_point: Some("vs_surface_flash"),
                buffers: &[Some(VertexBufferLayout {
                    array_stride: 12,
                    step_mode: VertexStepMode::Vertex,
                    attributes: &[VertexAttribute {
                        offset: 0,
                        shader_location: 0,
                        format: VertexFormat::Float32x3,
                    }],
                })],
                compilation_options: Default::default(),
            },
            fragment: Some(FragmentState {
                module: &surface_flash_shader,
                entry_point: Some("fs_surface_flash"),
                targets: &[Some(ColorTargetState {
                    format: gbuffer_spec::LIGHT_BUFFER_FORMAT,
                    // Аддитив по rgb (альфа кадра не трогаем) — как у света.
                    blend: Some(Self::light_blend()),
                    write_mask: ColorWrites::RED | ColorWrites::GREEN | ColorWrites::BLUE,
                })],
                compilation_options: Default::default(),
            }),
            primitive: PrimitiveState {
                topology: wgpu::PrimitiveTopology::TriangleList,
                ..Default::default()
            },
            depth_stencil: Some(DepthStencilState {
                format: gbuffer_spec::DEPTH_FORMAT,
                depth_write_enabled: Some(false),
                depth_compare: Some(CompareFunction::LessEqual),
                stencil: Default::default(),
                // Сдвиг к камере — в вершинном шейдере (−w·ε в клипе): bias
                // для float-глубины работает в сырых единицах глубины и
                // константой лишь уводит вспышку за поверхность.
                bias: Default::default(),
            }),
            multisample: MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });
        let surface_flash_vertex_capacity: u64 = 256 * 1024; // f32 (1 МиБ)
        let surface_flash_vertex_buffer = device.create_buffer(&BufferDescriptor {
            label: Some("surface flash verts"),
            size: surface_flash_vertex_capacity * 4,
            usage: BufferUsages::VERTEX | BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });

        // Свет копится аддитивно в LightBuffer, где уже лежит emissive (Flax).
        let additive = Self::light_blend();
        let light_pipeline = device.create_render_pipeline(&RenderPipelineDescriptor {
            label: Some("deferred light"),
            layout: Some(&pipeline_layout(
                device,
                &[Some(&bgl_frame), Some(&bgl_light)],
            )),
            vertex: fullscreen_vertex_state(&light_shader),
            fragment: Some(FragmentState {
                module: &light_shader,
                entry_point: Some("fs_deferred_light"),
                targets: &[Some(ColorTargetState {
                    format: gbuffer_spec::LIGHT_BUFFER_FORMAT,
                    blend: Some(additive),
                    write_mask: ColorWrites::RED | ColorWrites::GREEN | ColorWrites::BLUE,
                })],
                compilation_options: Default::default(),
            }),
            primitive: PrimitiveState::default(),
            depth_stencil: None,
            multisample: MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });

        let sky_pipeline = device.create_render_pipeline(&RenderPipelineDescriptor {
            label: Some("sky"),
            layout: Some(&pipeline_layout(
                device,
                &[Some(&bgl_frame), Some(&bgl_sky)],
            )),
            vertex: fullscreen_vertex_state(&sky_shader),
            fragment: Some(FragmentState {
                module: &sky_shader,
                entry_point: Some("fs_sky"),
                targets: &[Some(ColorTargetState {
                    format: gbuffer_spec::LIGHT_BUFFER_FORMAT,
                    blend: None,
                    write_mask: ColorWrites::ALL,
                })],
                compilation_options: Default::default(),
            }),
            primitive: PrimitiveState::default(),
            depth_stencil: None,
            multisample: MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });

        let composite_pipeline = device.create_render_pipeline(&RenderPipelineDescriptor {
            label: Some("post composite"),
            layout: Some(&pipeline_layout(
                device,
                &[Some(&bgl_frame), Some(&bgl_composite)],
            )),
            vertex: fullscreen_vertex_state(&composite_shader),
            fragment: Some(FragmentState {
                module: &composite_shader,
                entry_point: Some("fs_composite"),
                targets: &[Some(ColorTargetState {
                    format: target_format,
                    blend: None,
                    write_mask: ColorWrites::ALL,
                })],
                compilation_options: Default::default(),
            }),
            primitive: PrimitiveState::default(),
            depth_stencil: None,
            multisample: MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });

        let post_blit_targets = [Some(ColorTargetState {
            format: gbuffer_spec::LIGHT_BUFFER_FORMAT,
            blend: None,
            write_mask: ColorWrites::ALL,
        })];
        let post_blit_pipeline = device.create_render_pipeline(&RenderPipelineDescriptor {
            label: Some("sg post readback blit"),
            layout: Some(&pipeline_layout(
                device,
                &[Some(&bgl_frame), Some(&bgl_blit)],
            )),
            vertex: fullscreen_vertex_state(&blit_shader),
            fragment: Some(FragmentState {
                module: &blit_shader,
                entry_point: Some("fs_blit"),
                targets: &post_blit_targets,
                compilation_options: Default::default(),
            }),
            primitive: PrimitiveState::default(),
            depth_stencil: None,
            multisample: MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });
        let blit_pipeline = device.create_render_pipeline(&RenderPipelineDescriptor {
            label: Some("blit copy"),
            layout: Some(&pipeline_layout(
                device,
                &[Some(&bgl_frame), Some(&bgl_blit)],
            )),
            vertex: fullscreen_vertex_state(&blit_shader),
            fragment: Some(FragmentState {
                module: &blit_shader,
                entry_point: Some("fs_blit"),
                targets: &[Some(ColorTargetState {
                    format: target_format,
                    blend: None,
                    write_mask: ColorWrites::ALL,
                })],
                compilation_options: Default::default(),
            }),
            primitive: PrimitiveState::default(),
            depth_stencil: None,
            multisample: MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });

        // GTAO (XeGTAO-подобный, compute): интеграл + две итерации денойза.
        let gtao_main_pipeline = device.create_compute_pipeline(&ComputePipelineDescriptor {
            label: Some("gtao main"),
            layout: Some(&pipeline_layout(
                device,
                &[Some(&bgl_frame_compute), Some(&bgl_gtao_main)],
            )),
            module: &gtao_shader,
            entry_point: Some("cs_main"),
            compilation_options: Default::default(),
            cache: None,
        });
        let gtao_denoise_pipeline = device.create_compute_pipeline(&ComputePipelineDescriptor {
            label: Some("gtao denoise"),
            layout: Some(&pipeline_layout(
                device,
                &[Some(&bgl_frame_compute), Some(&bgl_gtao_denoise)],
            )),
            module: &gtao_shader,
            entry_point: Some("cs_denoise"),
            compilation_options: Default::default(),
            cache: None,
        });
        let gtao_denoise_final_pipeline =
            device.create_compute_pipeline(&ComputePipelineDescriptor {
                label: Some("gtao denoise final"),
                layout: Some(&pipeline_layout(
                    device,
                    &[Some(&bgl_frame_compute), Some(&bgl_gtao_denoise)],
                )),
                module: &gtao_shader,
                entry_point: Some("cs_denoise_final"),
                compilation_options: Default::default(),
                cache: None,
            });

        let taa_pipeline = device.create_render_pipeline(&RenderPipelineDescriptor {
            label: Some("taa resolve"),
            layout: Some(&pipeline_layout(
                device,
                &[Some(&bgl_frame), Some(&bgl_taa)],
            )),
            vertex: fullscreen_vertex_state(&taa_shader),
            fragment: Some(FragmentState {
                module: &taa_shader,
                entry_point: Some("fs_taa"),
                targets: &[Some(ColorTargetState {
                    format: gbuffer_spec::LIGHT_BUFFER_FORMAT,
                    blend: None,
                    write_mask: ColorWrites::ALL,
                })],
                compilation_options: Default::default(),
            }),
            primitive: PrimitiveState::default(),
            depth_stencil: None,
            multisample: MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });

        // Bloom (Beautify): bright-pass + даунсемпл и прогрессивный апсемпл.
        let bloom_fragment = |entry: &'static str| FragmentState {
            module: &bloom_shader,
            entry_point: Some(entry),
            targets: &[Some(ColorTargetState {
                format: gbuffer_spec::LIGHT_BUFFER_FORMAT,
                blend: None,
                write_mask: ColorWrites::ALL,
            })],
            compilation_options: Default::default(),
        };
        let bloom_down0_pipeline = device.create_render_pipeline(&RenderPipelineDescriptor {
            label: Some("bloom down0"),
            layout: Some(&pipeline_layout(
                device,
                &[Some(&bgl_frame), Some(&bgl_bloom)],
            )),
            vertex: fullscreen_vertex_state(&bloom_shader),
            fragment: Some(bloom_fragment("fs_bloom_down0")),
            primitive: PrimitiveState::default(),
            depth_stencil: None,
            multisample: MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });
        let bloom_down_pipeline = device.create_render_pipeline(&RenderPipelineDescriptor {
            label: Some("bloom down"),
            layout: Some(&pipeline_layout(
                device,
                &[Some(&bgl_frame), Some(&bgl_bloom)],
            )),
            vertex: fullscreen_vertex_state(&bloom_shader),
            fragment: Some(bloom_fragment("fs_bloom_down")),
            primitive: PrimitiveState::default(),
            depth_stencil: None,
            multisample: MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });
        let bloom_up_pipeline = device.create_render_pipeline(&RenderPipelineDescriptor {
            label: Some("bloom up"),
            layout: Some(&pipeline_layout(
                device,
                &[Some(&bgl_frame), Some(&bgl_bloom)],
            )),
            vertex: fullscreen_vertex_state(&bloom_shader),
            fragment: Some(bloom_fragment("fs_bloom_up")),
            primitive: PrimitiveState::default(),
            depth_stencil: None,
            multisample: MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });

        // Автоэкспозиция (Beautify): compute-редукция средней яркости.
        let exposure_pipeline = device.create_compute_pipeline(&ComputePipelineDescriptor {
            label: Some("eye adaptation"),
            layout: Some(&pipeline_layout(
                device,
                &[Some(&bgl_frame_compute), Some(&bgl_exposure)],
            )),
            module: &exposure_shader,
            entry_point: Some("cs_exposure"),
            compilation_options: Default::default(),
            cache: None,
        });

        // Пирамида глубины (этап 34b): сид и max-даунсемпл 2×2; модуль общий,
        // лейауты разные (texture_depth_2d vs texture_2d<f32>).
        let depth_pyramid_shader = shader(
            device,
            "depth_pyramid.wgsl",
            include_str!("../../../shaders/depth_pyramid.wgsl"),
        );
        let depth_pyramid_seed_pipeline =
            device.create_compute_pipeline(&ComputePipelineDescriptor {
                label: Some("depth pyramid seed"),
                layout: Some(&pipeline_layout(device, &[Some(&bgl_depth_pyramid_seed)])),
                module: &depth_pyramid_shader,
                entry_point: Some("cs_seed"),
                compilation_options: Default::default(),
                cache: None,
            });
        let depth_pyramid_down_pipeline =
            device.create_compute_pipeline(&ComputePipelineDescriptor {
                label: Some("depth pyramid downsample"),
                layout: Some(&pipeline_layout(device, &[Some(&bgl_depth_pyramid_down)])),
                module: &depth_pyramid_shader,
                entry_point: Some("cs_downsample"),
                compilation_options: Default::default(),
                cache: None,
            });

        // DoF v1 (Beautify «Blur»): CoC-размытие выхода TAA.
        let dof_pipeline = device.create_render_pipeline(&RenderPipelineDescriptor {
            label: Some("dof"),
            layout: Some(&pipeline_layout(
                device,
                &[Some(&bgl_frame), Some(&bgl_dof)],
            )),
            vertex: fullscreen_vertex_state(&dof_shader),
            fragment: Some(FragmentState {
                module: &dof_shader,
                entry_point: Some("fs_dof"),
                targets: &[Some(ColorTargetState {
                    format: gbuffer_spec::LIGHT_BUFFER_FORMAT,
                    blend: None,
                    write_mask: ColorWrites::ALL,
                })],
                compilation_options: Default::default(),
            }),
            primitive: PrimitiveState::default(),
            depth_stencil: None,
            multisample: MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });

        // Lens flares (Beautify): anamorphic + sun ghosts/galo, ¼-res.
        let flares_pipeline = device.create_render_pipeline(&RenderPipelineDescriptor {
            label: Some("lens flares"),
            layout: Some(&pipeline_layout(
                device,
                &[Some(&bgl_frame), Some(&bgl_flares)],
            )),
            vertex: fullscreen_vertex_state(&flares_shader),
            fragment: Some(FragmentState {
                module: &flares_shader,
                entry_point: Some("fs_flares"),
                targets: &[Some(ColorTargetState {
                    format: gbuffer_spec::LIGHT_BUFFER_FORMAT,
                    blend: None,
                    write_mask: ColorWrites::ALL,
                })],
                compilation_options: Default::default(),
            }),
            primitive: PrimitiveState::default(),
            depth_stencil: None,
            multisample: MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });

        // Декали (50a): blend выключен — шейдер читает копии GBuffer и лерпит
        // каналы сам, флаги DecalSnapshot.blend дают честное «канал не трогать».
        let decal_pipeline = device.create_render_pipeline(&RenderPipelineDescriptor {
            label: Some("decals"),
            layout: Some(&pipeline_layout(
                device,
                &[Some(&bgl_frame), Some(&bgl_decal)],
            )),
            vertex: VertexState {
                module: &decal_shader,
                entry_point: Some("vs_decal"),
                buffers: &[Some(vertex_layout())],
                compilation_options: Default::default(),
            },
            fragment: Some(FragmentState {
                module: &decal_shader,
                entry_point: Some("fs_decal"),
                targets: &[
                    // MRT0 light_buffer — декали его не пишут, но пасс связан
                    // с 6-таргетным фреймбуфером.
                    Some(ColorTargetState {
                        format: gbuffer_spec::LIGHT_BUFFER_FORMAT,
                        blend: None,
                        write_mask: ColorWrites::empty(),
                    }),
                    Some(ColorTargetState {
                        format: gbuffer_spec::GBUFFER_FORMATS[0],
                        blend: None,
                        write_mask: ColorWrites::ALL,
                    }),
                    // gbuffer1: нормали (RG) + roughness (B), альфа не трогаем.
                    Some(ColorTargetState {
                        format: gbuffer_spec::GBUFFER_FORMATS[1],
                        blend: None,
                        write_mask: ColorWrites::ALL,
                    }),
                    // gbuffer2: металличность (R) — флагом; остальное из копии.
                    Some(ColorTargetState {
                        format: gbuffer_spec::GBUFFER_FORMATS[2],
                        blend: None,
                        write_mask: ColorWrites::ALL,
                    }),
                    Some(ColorTargetState {
                        format: gbuffer_spec::VELOCITY_FORMAT,
                        blend: None,
                        write_mask: ColorWrites::empty(),
                    }),
                    // Material Mask: uint-таргет без блендинга — пишем бит поверх.
                    Some(ColorTargetState {
                        format: TextureFormat::R32Uint,
                        blend: None,
                        write_mask: ColorWrites::ALL,
                    }),
                ],
                compilation_options: Default::default(),
            }),
            primitive: PrimitiveState::default(),
            depth_stencil: Some(DepthStencilState {
                format: gbuffer_spec::DEPTH_FORMAT,
                depth_write_enabled: Some(false),
                depth_compare: Some(CompareFunction::LessEqual),
                stencil: Default::default(),
                bias: Default::default(),
            }),
            multisample: MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });

        let fog_scatter_pipeline =
            device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some("fog scatter"),
                layout: Some(&pipeline_layout(
                    device,
                    &[Some(&bgl_frame_compute), Some(&bgl_fog_scatter)],
                )),
                module: &fog_scatter_shader,
                entry_point: Some("cs_froxel"),
                compilation_options: Default::default(),
                cache: None,
            });

        let fog_apply_pipeline = device.create_render_pipeline(&RenderPipelineDescriptor {
            label: Some("fog apply"),
            layout: Some(&pipeline_layout(
                device,
                &[Some(&bgl_frame), Some(&bgl_fog_apply)],
            )),
            vertex: fullscreen_vertex_state(&fog_apply_shader),
            fragment: Some(FragmentState {
                module: &fog_apply_shader,
                entry_point: Some("fs_fog_apply"),
                targets: &[Some(ColorTargetState {
                    format: gbuffer_spec::LIGHT_BUFFER_FORMAT,
                    blend: None,
                    write_mask: ColorWrites::ALL,
                })],
                compilation_options: Default::default(),
            }),
            primitive: PrimitiveState::default(),
            depth_stencil: None,
            multisample: MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });

        let ssr_pipeline = device.create_render_pipeline(&RenderPipelineDescriptor {
            label: Some("ssr"),
            layout: Some(&pipeline_layout(
                device,
                &[Some(&bgl_frame), Some(&bgl_ssr)],
            )),
            vertex: fullscreen_vertex_state(&ssr_shader),
            fragment: Some(FragmentState {
                module: &ssr_shader,
                entry_point: Some("fs_ssr"),
                targets: &[
                    Some(ColorTargetState {
                        format: gbuffer_spec::LIGHT_BUFFER_FORMAT,
                        blend: None,
                        write_mask: ColorWrites::ALL,
                    }),
                    // Маска промахов для BVH-фолбэка (фаза 5c).
                    Some(ColorTargetState {
                        format: TextureFormat::R8Unorm,
                        blend: None,
                        write_mask: ColorWrites::RED,
                    }),
                ],
                compilation_options: Default::default(),
            }),
            primitive: PrimitiveState::default(),
            depth_stencil: None,
            multisample: MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });

        let cas_pipeline = device.create_render_pipeline(&RenderPipelineDescriptor {
            label: Some("cas"),
            layout: Some(&pipeline_layout(
                device,
                &[Some(&bgl_frame), Some(&bgl_cas)],
            )),
            vertex: fullscreen_vertex_state(&cas_shader),
            fragment: Some(FragmentState {
                module: &cas_shader,
                entry_point: Some("fs_cas"),
                targets: &[Some(ColorTargetState {
                    format: target_format,
                    blend: None,
                    write_mask: ColorWrites::ALL,
                })],
                compilation_options: Default::default(),
            }),
            primitive: PrimitiveState::default(),
            depth_stencil: None,
            multisample: MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });

        // Мягкие тени Tiny Glade (фаза 5b): марч по атласу и накопление.
        let shadow_r8 = || {
            Some(ColorTargetState {
                format: TextureFormat::R8Unorm,
                blend: None,
                write_mask: ColorWrites::ALL,
            })
        };
        let shadow_march_pipeline = device.create_render_pipeline(&RenderPipelineDescriptor {
            label: Some("shadow march"),
            layout: Some(&pipeline_layout(
                device,
                &[Some(&bgl_frame), Some(&bgl_shadow_march)],
            )),
            vertex: fullscreen_vertex_state(&shadow_march_shader),
            fragment: Some(FragmentState {
                module: &shadow_march_shader,
                entry_point: Some("fs_march"),
                targets: &[shadow_r8()],
                compilation_options: Default::default(),
            }),
            primitive: PrimitiveState::default(),
            depth_stencil: None,
            multisample: MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });
        let shadow_taa_pipeline = device.create_render_pipeline(&RenderPipelineDescriptor {
            label: Some("shadow taa"),
            layout: Some(&pipeline_layout(
                device,
                &[Some(&bgl_frame), Some(&bgl_shadow_taa)],
            )),
            vertex: fullscreen_vertex_state(&shadow_taa_shader),
            fragment: Some(FragmentState {
                module: &shadow_taa_shader,
                entry_point: Some("fs_resolve"),
                targets: &[shadow_r8()],
                compilation_options: Default::default(),
            }),
            primitive: PrimitiveState::default(),
            depth_stencil: None,
            multisample: MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });

        // Blur поля видимости теней: сепарабельный H/V над R8 (vis/tmp).
        let make_blur_pipeline = |label: &str, entry: &str| {
            device.create_render_pipeline(&RenderPipelineDescriptor {
                label: Some(label),
                layout: Some(&pipeline_layout(
                    device,
                    &[Some(&bgl_frame), Some(&bgl_shadow_blur)],
                )),
                vertex: fullscreen_vertex_state(&shadow_blur_shader),
                fragment: Some(FragmentState {
                    module: &shadow_blur_shader,
                    entry_point: Some(entry),
                    targets: &[shadow_r8()],
                    compilation_options: Default::default(),
                }),
                primitive: PrimitiveState::default(),
                depth_stencil: None,
                multisample: MultisampleState::default(),
                multiview_mask: None,
                cache: None,
            })
        };
        let shadow_blur_pipeline_h = make_blur_pipeline("shadow blur h", "fs_blur_h");
        let shadow_blur_pipeline_v = make_blur_pipeline("shadow blur v", "fs_blur_v");

        // SSR-фолбэк (фаза 5c): компакция промахов и трасса по BVH.
        let ssr_compact_pipeline =
            device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some("ssr compact"),
                layout: Some(&pipeline_layout(
                    device,
                    &[Some(&bgl_frame_compute), Some(&bgl_ssr_fallback)],
                )),
                module: &ssr_fallback_shader,
                entry_point: Some("cs_compact"),
                compilation_options: Default::default(),
                cache: None,
            });
        let ssr_zero_pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("ssr zero"),
            layout: Some(&pipeline_layout(
                device,
                &[Some(&bgl_frame_compute), Some(&bgl_ssr_fallback)],
            )),
            module: &ssr_fallback_shader,
            entry_point: Some("cs_zero"),
            compilation_options: Default::default(),
            cache: None,
        });
        let ssr_fallback_pipeline =
            device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some("ssr fallback"),
                layout: Some(&pipeline_layout(
                    device,
                    &[Some(&bgl_frame_compute), Some(&bgl_ssr_fallback)],
                )),
                module: &ssr_fallback_shader,
                entry_point: Some("cs_fallback"),
                compilation_options: Default::default(),
                cache: None,
            });

        // Path tracer (фаза 5d, webray-style): прогрессивное накопление.
        // Структура Unigine: сэмпл-генератор и temporal-накопитель — два
        // пайплайна одной группы (cs_trace → pt_raw, cs_resolve → pt_display).
        let pt_trace_pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("pathtrace trace"),
            layout: Some(&pipeline_layout(
                device,
                &[Some(&bgl_frame_compute), Some(&bgl_pt)],
            )),
            module: &pt_shader,
            entry_point: Some("cs_trace"),
            compilation_options: Default::default(),
            cache: None,
        });
        let pt_resolve_pipeline =
            device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some("pathtrace resolve"),
                layout: Some(&pipeline_layout(
                    device,
                    &[Some(&bgl_frame_compute), Some(&bgl_pt)],
                )),
                module: &pt_shader,
                entry_point: Some("cs_resolve"),
                compilation_options: Default::default(),
                cache: None,
            });
        // Пространственный денойз свежего сэмпла (à-trous, порядок Unigine
        // «денойз → temporal»): между cs_trace и cs_resolve, 1–4 итерации.
        let pt_filter_pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("pathtrace filter"),
            layout: Some(&pipeline_layout(
                device,
                &[Some(&bgl_frame_compute), Some(&bgl_pt_filter)],
            )),
            module: &pt_shader,
            entry_point: Some("cs_filter"),
            compilation_options: Default::default(),
            cache: None,
        });
        let pt_post_pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("pathtrace post"),
            layout: Some(&pipeline_layout(
                device,
                &[Some(&bgl_frame_compute), Some(&bgl_pt_post)],
            )),
            module: &pt_shader,
            entry_point: Some("cs_filter_display"),
            compilation_options: Default::default(),
            cache: None,
        });

        // Непрямое освещение (фаза 5e): аддитивное применение накопленного
        // терма к LightBuffer — тот же аддитивный блендинг, что у deferred_light.
        let indirect_apply_pipeline = device.create_render_pipeline(&RenderPipelineDescriptor {
            label: Some("indirect apply"),
            layout: Some(&pipeline_layout(
                device,
                &[Some(&bgl_frame), Some(&bgl_indirect_apply)],
            )),
            vertex: fullscreen_vertex_state(&indirect_apply_shader),
            fragment: Some(FragmentState {
                module: &indirect_apply_shader,
                entry_point: Some("fs_indirect_apply"),
                targets: &[Some(ColorTargetState {
                    format: gbuffer_spec::LIGHT_BUFFER_FORMAT,
                    blend: Some(additive),
                    write_mask: ColorWrites::RED | ColorWrites::GREEN | ColorWrites::BLUE,
                })],
                compilation_options: Default::default(),
            }),
            primitive: PrimitiveState::default(),
            depth_stencil: None,
            multisample: MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });

        // Копия fogged → scene_color для стекла: fs_blit, но в HDR-формате
        // LightBuffer (blit_pipeline целится в свопчейн).
        let scene_color_copy_pipeline = device.create_render_pipeline(&RenderPipelineDescriptor {
            label: Some("scene color copy"),
            layout: Some(&pipeline_layout(
                device,
                &[Some(&bgl_frame), Some(&bgl_blit)],
            )),
            vertex: fullscreen_vertex_state(&blit_shader),
            fragment: Some(FragmentState {
                module: &blit_shader,
                entry_point: Some("fs_blit"),
                targets: &[Some(ColorTargetState {
                    format: gbuffer_spec::LIGHT_BUFFER_FORMAT,
                    blend: None,
                    write_mask: ColorWrites::ALL,
                })],
                compilation_options: Default::default(),
            }),
            primitive: PrimitiveState::default(),
            depth_stencil: None,
            multisample: MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });

        // Стекло (webray-диэлектрик в реальном времени): forward-пасс поверх
        // LightBuffer, depth read-only, цвет — replace (фон внутри рефракции).
        let glass_pipeline = device.create_render_pipeline(&RenderPipelineDescriptor {
            label: Some("glass forward"),
            layout: Some(&pipeline_layout(
                device,
                &[Some(&bgl_frame), Some(&bgl_glass)],
            )),
            vertex: VertexState {
                module: &glass_shader,
                entry_point: Some("vs_glass"),
                buffers: &[Some(vertex_layout())],
                compilation_options: Default::default(),
            },
            fragment: Some(FragmentState {
                module: &glass_shader,
                entry_point: Some("fs_glass"),
                targets: &[Some(ColorTargetState {
                    format: gbuffer_spec::LIGHT_BUFFER_FORMAT,
                    blend: None,
                    write_mask: ColorWrites::ALL,
                })],
                compilation_options: Default::default(),
            }),
            primitive: PrimitiveState::default(),
            depth_stencil: Some(DepthStencilState {
                format: gbuffer_spec::DEPTH_FORMAT,
                depth_write_enabled: Some(false),
                depth_compare: Some(CompareFunction::Less),
                stencil: Default::default(),
                bias: Default::default(),
            }),
            multisample: MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });

        // Частицы (этап 17): квад из статичного вершинного буфера, инстансы
        // — записи storage-буфера. Depth read-only (тест по готовой глубине,
        // запись не нужна — прозрачные). Два режима блендинга: additive
        // (RGB One/One) и классический alpha (записи сортирует CPU).
        let particle_vertex_layout = wgpu::VertexBufferLayout {
            array_stride: 8,
            step_mode: wgpu::VertexStepMode::Vertex,
            attributes: &[wgpu::VertexAttribute {
                format: wgpu::VertexFormat::Float32x2,
                offset: 0,
                shader_location: 0,
            }],
        };
        let particle_depth = DepthStencilState {
            format: gbuffer_spec::DEPTH_FORMAT,
            depth_write_enabled: Some(false),
            // Equal-случай разрешаем: частица вплотную к поверхности не
            // мерцает (строгий Less отрезал бы и её).
            depth_compare: Some(CompareFunction::LessEqual),
            stencil: Default::default(),
            bias: Default::default(),
        };
        let mk_particle_pipeline = |label: &'static str, blend: BlendState, writes: ColorWrites| {
            device.create_render_pipeline(&RenderPipelineDescriptor {
                label: Some(label),
                layout: Some(&pipeline_layout(
                    device,
                    &[Some(&bgl_frame), Some(&bgl_particles)],
                )),
                vertex: VertexState {
                    module: &particle_shader,
                    entry_point: Some("vs_particles"),
                    buffers: &[Some(particle_vertex_layout.clone())],
                    compilation_options: Default::default(),
                },
                fragment: Some(FragmentState {
                    module: &particle_shader,
                    entry_point: Some("fs_particles"),
                    targets: &[Some(ColorTargetState {
                        format: gbuffer_spec::LIGHT_BUFFER_FORMAT,
                        blend: Some(blend),
                        write_mask: writes,
                    })],
                    compilation_options: Default::default(),
                }),
                primitive: PrimitiveState::default(),
                depth_stencil: Some(particle_depth.clone()),
                multisample: MultisampleState::default(),
                multiview_mask: None,
                cache: None,
            })
        };
        let particle_pipeline_additive = mk_particle_pipeline(
            "particles additive",
            BlendState {
                color: BlendComponent {
                    src_factor: wgpu::BlendFactor::One,
                    dst_factor: wgpu::BlendFactor::One,
                    operation: wgpu::BlendOperation::Add,
                },
                alpha: BlendComponent::REPLACE,
            },
            // Канал альфы LightBuffer не трогаем (как indirect_apply).
            ColorWrites::RED | ColorWrites::GREEN | ColorWrites::BLUE,
        );
        let particle_pipeline_alpha = mk_particle_pipeline(
            "particles alpha",
            BlendState {
                color: BlendComponent {
                    src_factor: wgpu::BlendFactor::SrcAlpha,
                    dst_factor: wgpu::BlendFactor::OneMinusSrcAlpha,
                    operation: wgpu::BlendOperation::Add,
                },
                alpha: BlendComponent::REPLACE,
            },
            ColorWrites::ALL,
        );

        // FSR 1.0 (фаза 5): EASU (sharpened → upscaled) и RCAS (upscaled →
        // вывод). Оба в формате таргета; шарпénинг только при апскейле.
        let easu_pipeline = device.create_render_pipeline(&RenderPipelineDescriptor {
            label: Some("fsr easu"),
            layout: Some(&pipeline_layout(
                device,
                &[Some(&bgl_frame), Some(&bgl_easu)],
            )),
            vertex: fullscreen_vertex_state(&blit_shader),
            fragment: Some(FragmentState {
                module: &blit_shader,
                entry_point: Some("fs_easu"),
                targets: &[Some(ColorTargetState {
                    format: target_format,
                    blend: None,
                    write_mask: ColorWrites::ALL,
                })],
                compilation_options: Default::default(),
            }),
            primitive: PrimitiveState::default(),
            depth_stencil: None,
            multisample: MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });
        let rcas_pipeline = device.create_render_pipeline(&RenderPipelineDescriptor {
            label: Some("fsr rcas"),
            layout: Some(&pipeline_layout(
                device,
                &[Some(&bgl_frame), Some(&bgl_rcas)],
            )),
            vertex: fullscreen_vertex_state(&blit_shader),
            fragment: Some(FragmentState {
                module: &blit_shader,
                entry_point: Some("fs_rcas"),
                targets: &[Some(ColorTargetState {
                    format: target_format,
                    blend: None,
                    write_mask: ColorWrites::ALL,
                })],
                compilation_options: Default::default(),
            }),
            primitive: PrimitiveState::default(),
            depth_stencil: None,
            multisample: MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });

        let gi_trace_pipeline = device.create_render_pipeline(&RenderPipelineDescriptor {
            label: Some("gi trace"),
            layout: Some(&pipeline_layout(
                device,
                &[Some(&bgl_frame), Some(&bgl_gi_trace)],
            )),
            vertex: fullscreen_vertex_state(&gi_trace_shader),
            fragment: Some(FragmentState {
                module: &gi_trace_shader,
                entry_point: Some("fs_gi_trace"),
                targets: &[Some(ColorTargetState {
                    format: gbuffer_spec::LIGHT_BUFFER_FORMAT,
                    blend: None,
                    write_mask: ColorWrites::ALL,
                })],
                compilation_options: Default::default(),
            }),
            primitive: PrimitiveState::default(),
            depth_stencil: None,
            multisample: MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });

        let gi_apply_pipeline = device.create_render_pipeline(&RenderPipelineDescriptor {
            label: Some("gi apply"),
            layout: Some(&pipeline_layout(
                device,
                &[Some(&bgl_frame), Some(&bgl_gi_apply)],
            )),
            vertex: fullscreen_vertex_state(&gi_apply_shader),
            fragment: Some(FragmentState {
                module: &gi_apply_shader,
                entry_point: Some("fs_gi_apply"),
                targets: &[Some(ColorTargetState {
                    format: gbuffer_spec::LIGHT_BUFFER_FORMAT,
                    blend: None,
                    write_mask: ColorWrites::ALL,
                })],
                compilation_options: Default::default(),
            }),
            primitive: PrimitiveState::default(),
            depth_stencil: None,
            multisample: MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });

        // Куллинг (фаза 5): фрустум-компакция. Счётчики обнуляет CPU
        // (заголовок + аргументы перезаписываются каждый кадр) — cs_zero
        // больше не нужен.
        let cull_pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("cull"),
            layout: Some(&pipeline_layout(
                device,
                &[Some(&bgl_frame_compute), Some(&bgl_cull_compute)],
            )),
            module: &cull_shader,
            entry_point: Some("cs_cull"),
            compilation_options: Default::default(),
            cache: None,
        });
        // Отсев кастеров теней (38c): та же атомарная компакция, что cs_cull,
        // но по объёмам теней (каскады CSM, с 38d грани точечных) и с фильтром
        // cast_shadows (38a, params2.w).
        let shadow_cull_pipeline =
            device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some("shadow cull"),
                layout: Some(&pipeline_layout(device, &[Some(&bgl_shadow_cull)])),
                module: &shadow_cull_shader,
                entry_point: Some("cs_shadow_cull"),
                compilation_options: Default::default(),
                cache: None,
            });
        FramePipelines {
            shadow_pipeline,
            shadow_skinned_pipeline,
            shadow_point_pipeline,
            shadow_point_skinned_pipeline,
            gbuffer_pipeline,
            gbuffer_skinned_pipeline,
            debug_override_pipeline,
            debug_override_skinned_pipeline,
            debug_wireframe_pipeline,
            debug_wireframe_skinned_pipeline,
            debug_overdraw_pipeline,
            debug_overdraw_skinned_pipeline,
            selection_mask_pipeline,
            outline_edge_pipeline,
            grid_pipeline,
            light_pipeline,
            sky_pipeline,
            composite_pipeline,
            post_blit_pipeline,
            blit_pipeline,
            gtao_main_pipeline,
            gtao_denoise_pipeline,
            gtao_denoise_final_pipeline,
            taa_pipeline,
            bloom_down0_pipeline,
            bloom_down_pipeline,
            bloom_up_pipeline,
            dof_pipeline,
            flares_pipeline,
            decal_pipeline,
            fog_apply_pipeline,
            ssr_pipeline,
            cas_pipeline,
            shadow_blur_pipeline_h,
            shadow_blur_pipeline_v,
            shadow_march_pipeline,
            shadow_taa_pipeline,
            indirect_apply_pipeline,
            scene_color_copy_pipeline,
            glass_pipeline,
            particle_pipeline_additive,
            particle_pipeline_alpha,
            easu_pipeline,
            rcas_pipeline,
            gi_trace_pipeline,
            gi_apply_pipeline,
            cull_pipeline,
            shadow_cull_pipeline,
            exposure_pipeline,
            depth_pyramid_seed_pipeline,
            depth_pyramid_down_pipeline,
            fog_scatter_pipeline,
            ssr_compact_pipeline,
            ssr_zero_pipeline,
            ssr_fallback_pipeline,
            pt_trace_pipeline,
            pt_resolve_pipeline,
            pt_filter_pipeline,
            pt_post_pipeline,
            grid_vertex_buffer,
            grid_vertex_capacity,
            surface_flash_pipeline,
            surface_flash_vertex_buffer,
            surface_flash_vertex_capacity,
        }
    }

    /// Uniform/storage-буферы кадра и их базовые бинд-группы: frame,
    /// geometry, cull, каскады теней, декали.
    fn create_buffers(device: &Device, layouts: &FrameLayouts, size: (u32, u32)) -> FrameBuffers {
        let FrameLayouts {
            bgl_frame,
            bgl_frame_compute,
            bgl_geometry,
            // Кулл-группа собирается в build_groups (биндит пирамиду глубины).
            bgl_cull_compute: _,
            bgl_shadow_vp,
            bgl_shadow_cull,
            // Декальная группа собирается в build_rt_groups (с копиями GBuffer).
            bgl_decal: _,
            ..
        } = layouts.clone();
        // --- Uniform-буферы и группы --------------------------------------
        let frame_buffer = uniform_buffer(device, "frame uniform", FRAME_UNIFORM_SIZE);
        let lights_buffer = uniform_buffer(device, "lights uniform", LIGHTS_UNIFORM_SIZE);
        let post_params_buffer = uniform_buffer(device, "post params", POST_PARAMS_SIZE);
        let fog_volumes_buffer = uniform_buffer(device, "fog volumes", FOG_VOLUMES_UNIFORM_SIZE);
        let fog_params_buffer = uniform_buffer(device, "fog params", FOG_PARAMS_UNIFORM_SIZE);
        // Состояние автоэкспозиции (adapted живёт между кадрами; ресайз не
        // пересоздаёт — адаптация не рвётся).
        let exposure_buffer = device.create_buffer(&BufferDescriptor {
            label: Some("exposure state"),
            size: 16,
            usage: BufferUsages::STORAGE | BufferUsages::COPY_DST,
            mapped_at_creation: true,
        });
        exposure_buffer_mapped_init(&exposure_buffer);
        let cluster_buffer = device.create_buffer(&BufferDescriptor {
            label: Some("light clusters"),
            size: CLUSTER_BUFFER_SIZE,
            usage: BufferUsages::STORAGE | BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let gi_proxy_buffer = device.create_buffer(&BufferDescriptor {
            label: Some("gi proxies"),
            size: GI_PROXY_BUFFER_SIZE,
            usage: BufferUsages::STORAGE | BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        // Запечённые объёмы световых проб (APV этап 2, мультивольюмы):
        // meta — uniform-таблица (шапка 4 f32 + MAX_PROBE_TABLE_ENTRIES × 16 f32),
        // нулевая запись = «вольюмов нет», шейдеры фолбэкаются на hemi;
        // SH-атлас — минимальная вместимость на старте, растёт
        // ensure_probe_capacity.
        let probe_meta_buffer = device.create_buffer(&BufferDescriptor {
            label: Some("probe meta"),
            size: crate::probe::PROBE_TABLE_BYTES as u64,
            usage: BufferUsages::UNIFORM | BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let probe_sh_buffer = device.create_buffer(&BufferDescriptor {
            label: Some("probe sh"),
            size: PROBE_SH_INITIAL,
            usage: BufferUsages::STORAGE | BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        // Палитра скиннинга (этап 13c): начально 256 матриц (4 персонажа
        // по 64 джойнта); растёт через ensure_skin_capacity.
        let skin_palette_buffer = device.create_buffer(&BufferDescriptor {
            label: Some("skin palette"),
            size: SKIN_PALETTE_INITIAL * 64,
            usage: BufferUsages::STORAGE | BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        // Кастомные параметры поверхностей (42a): минимальный блок 16 Б —
        // лейаут проекта неизвестен до кадра; растёт через
        // ensure_surface_params_capacity (смена layout тоже).
        let sg_surface_params_buffer = device.create_buffer(&BufferDescriptor {
            label: Some("sg surface params"),
            size: 16,
            usage: BufferUsages::STORAGE | BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        // Материальный набор (42b) — зеркально поверхностному.
        let sg_material_params_buffer = device.create_buffer(&BufferDescriptor {
            label: Some("sg material params"),
            size: 16,
            usage: BufferUsages::STORAGE | BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        // Инстансы (фаза 5): один storage-буфер записей по 256 байт.
        let instances_buffer = device.create_buffer(&BufferDescriptor {
            label: Some("instances storage"),
            size: INSTANCE_RECORD_SIZE * MAX_INSTANCES as u64,
            usage: BufferUsages::STORAGE | BufferUsages::COPY_DST | BufferUsages::COPY_SRC,
            mapped_at_creation: false,
        });
        // Параметры графов (SG8): страницы uniform, размер статичен.
        let graph_params_buffer = device.create_buffer(&BufferDescriptor {
            label: Some("sg graph params"),
            size: (SG_PARAMS_PAGES * crate::shader_graph::SG_PARAMS_PAGE_FLOATS * 4) as u64,
            usage: BufferUsages::UNIFORM | BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        // Cull-буфер: счётчики + indirect-аргументы + списки видимых.
        // INDIRECT — draw_indexed_indirect читает аргументы отсюда же.
        // Раскладка зависит от числа мешей — растёт через ensure_cull_capacity.
        let cull_buffer = device.create_buffer(&BufferDescriptor {
            label: Some("cull buffer"),
            size: cull_buffer_size(INITIAL_MESH_CAPACITY),
            usage: BufferUsages::STORAGE
                | BufferUsages::INDIRECT
                | BufferUsages::COPY_DST
                | BufferUsages::COPY_SRC,
            mapped_at_creation: false,
        });
        // Окклюзионный куллинг (Hi-Z против пирамиды глубины кадра N−1).
        // Счётчики создаются нулевыми: [id объекта, счётчик кадров в
        // окклюзии] на инстанс — шейдер сам перепривязывает слот при смене
        // объекта, протухший счётчик чужой объект не роняет.
        let occl_counters = device.create_buffer(&BufferDescriptor {
            label: Some("occlusion counters"),
            size: MAX_INSTANCES as u64 * 2 * 4,
            usage: BufferUsages::STORAGE | BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let occl_stats_buffer = device.create_buffer(&BufferDescriptor {
            label: Some("occlusion stats"),
            size: 16,
            usage: BufferUsages::STORAGE | BufferUsages::COPY_DST | BufferUsages::COPY_SRC,
            mapped_at_creation: false,
        });
        // Флаги видимости по слоту инстанса (0 = видим — буфер нулевой;
        // 1 = окклюзирован). Персистентны; CPU забирает readback'ом.
        let occl_flags = device.create_buffer(&BufferDescriptor {
            label: Some("occlusion flags"),
            size: MAX_INSTANCES as u64 * 4,
            usage: BufferUsages::STORAGE | BufferUsages::COPY_DST | BufferUsages::COPY_SRC,
            mapped_at_creation: false,
        });
        let occl_params_buffer = device.create_buffer(&BufferDescriptor {
            label: Some("occlusion params"),
            // COPY_SRC — readback отладки значений в шейдере. 32 Б:
            // настройки + позиция камеры кадра N−1 (см. OcclParams в cull.wgsl).
            size: 32,
            usage: BufferUsages::UNIFORM | BufferUsages::COPY_DST | BufferUsages::COPY_SRC,
            mapped_at_creation: false,
        });
        // Список SSR-промахов: слово 0 — счётчик, дальше упакованные пиксели.
        let ssr_miss_buffer = device.create_buffer(&BufferDescriptor {
            label: Some("ssr miss list"),
            size: (1 + SSR_MISS_CAP) * 4,
            usage: BufferUsages::STORAGE,
            mapped_at_creation: false,
        });
        // Частицы (этап 17): буфер записей (растёт через
        // ensure_particle_capacity), uniforms систем (слот 256 Б на систему)
        // и статичный квад (2 треугольника, corner ±0.5).
        let particle_buffer = device.create_buffer(&BufferDescriptor {
            label: Some("particles storage"),
            size: particle_buffer_size(PARTICLE_INITIAL_CAPACITY),
            usage: BufferUsages::STORAGE | BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let particle_params_buffer = device.create_buffer(&BufferDescriptor {
            label: Some("particles system params"),
            size: crate::snapshot::MAX_PARTICLE_SYSTEMS as u64 * UNIFORM_SLOT_BYTES,
            usage: BufferUsages::UNIFORM | BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let particle_vertex_buffer = {
            // Квад 2 треугольниками, corner ±0.5 (то же, что stage::f32_bytes).
            let quad: Vec<f32> = vec![
                -0.5, -0.5, 0.5, -0.5, 0.5, 0.5, -0.5, -0.5, 0.5, 0.5, -0.5, 0.5,
            ];
            let bytes =
                unsafe { std::slice::from_raw_parts(quad.as_ptr().cast::<u8>(), quad.len() * 4) };
            use wgpu::util::DeviceExt;
            device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("particle quad"),
                contents: bytes,
                usage: BufferUsages::VERTEX,
            })
        };
        // Накопители path tracer'а: слот на пиксель (rgb-сумма, счётчик).
        // Два буфера — ping-pong истории (см. pt_accum_a/b).
        let pt_accum_a = device.create_buffer(&BufferDescriptor {
            label: Some("pt accumulation a"),
            size: pt_accum_size(size),
            usage: BufferUsages::STORAGE,
            mapped_at_creation: false,
        });
        let pt_accum_b = device.create_buffer(&BufferDescriptor {
            label: Some("pt accumulation b"),
            size: pt_accum_size(size),
            usage: BufferUsages::STORAGE,
            mapped_at_creation: false,
        });
        // Вторые моменты (суммы квадратов): ping-pong и EMA-вес совпадают с
        // accum, var = E[X²] − E[X]² → σ распределения пикселя (см. комментарий
        // у pt_sq_a/b и PT_TEMPORAL_OUTLIER_K в stage.rs).
        let pt_sq_a = device.create_buffer(&BufferDescriptor {
            label: Some("pt second moment a"),
            size: pt_accum_size(size),
            usage: BufferUsages::STORAGE,
            mapped_at_creation: false,
        });
        let pt_sq_b = device.create_buffer(&BufferDescriptor {
            label: Some("pt second moment b"),
            size: pt_accum_size(size),
            usage: BufferUsages::STORAGE,
            mapped_at_creation: false,
        });
        let pt_sample = device.create_buffer(&BufferDescriptor {
            label: Some("pt sample"),
            size: pt_accum_size(size),
            usage: BufferUsages::STORAGE,
            mapped_at_creation: false,
        });
        // Рабочие буферы денойза à-trous (царапина кадра, НЕ ping-pong по
        // кадрам): цепочка итераций pt_sample→a→b→a→b, cs_resolve всегда
        // читает b (identity-режим тоже пишет в b).
        let pt_filter_a = device.create_buffer(&BufferDescriptor {
            label: Some("pt filter a"),
            size: pt_accum_size(size),
            usage: BufferUsages::STORAGE,
            mapped_at_creation: false,
        });
        let pt_filter_b = device.create_buffer(&BufferDescriptor {
            label: Some("pt filter b"),
            size: pt_accum_size(size),
            usage: BufferUsages::STORAGE,
            mapped_at_creation: false,
        });
        // Шаги итераций à-trous (константы): 7 слотов по UNIFORM_SLOT_BYTES —
        // 4 итерации pre-фильтра (1/2/4/8), identity (1), 2 итерации
        // пост-полировки (4/8). Флаг денойза в frame.shadows.w — буфер
        // пишется один раз.
        let pt_filter_params = device.create_buffer(&BufferDescriptor {
            label: Some("pt filter params"),
            size: 7 * UNIFORM_SLOT_BYTES,
            usage: BufferUsages::UNIFORM,
            mapped_at_creation: true,
        });
        {
            let steps: [f32; 7] = [1.0, 2.0, 4.0, 8.0, 1.0, 4.0, 8.0];
            let mut p = pt_filter_params
                .get_mapped_range_mut(..)
                .expect("params map");
            for (slot, step) in steps.iter().enumerate() {
                let off = slot * UNIFORM_SLOT_BYTES as usize;
                p.slice(off..off + 4)
                    .copy_from_slice(&step.to_ne_bytes());
            }
        }
        pt_filter_params.unmap();
        // Альбедо-текстуры материалов (этап 7b): массив слоёв одной
        // размерности; заливка ленивая из библиотеки снапшота
        // (ensure_textures), слой 0 инициализирован белым. Число слоёв
        // растёт с библиотекой (кап снят, пересоздание при росте).
        let material_tex = device.create_texture(&TextureDescriptor {
            label: Some("material textures"),
            size: Extent3d {
                width: crate::textures::TEXTURE_SIZE,
                height: crate::textures::TEXTURE_SIZE,
                depth_or_array_layers: INITIAL_TEXTURE_LAYERS,
            },
            mip_level_count: crate::textures::TEXTURE_MIP_LEVELS,
            sample_count: 1,
            dimension: TextureDimension::D2,
            format: TextureFormat::Rgba8UnormSrgb,
            usage: TextureUsages::TEXTURE_BINDING | TextureUsages::COPY_DST,
            view_formats: &[],
        });
        let material_tex_view = material_tex.create_view(&TextureViewDescriptor {
            label: Some("material textures view"),
            dimension: Some(TextureViewDimension::D2Array),
            ..Default::default()
        });
        let material_sampler = device.create_sampler(&SamplerDescriptor {
            label: Some("material sampler"),
            address_mode_u: wgpu::AddressMode::Repeat,
            address_mode_v: wgpu::AddressMode::Repeat,
            mag_filter: FilterMode::Linear,
            min_filter: FilterMode::Linear,
            // Мип-цепочки слоёв (импорт текстур по образцу Unigine) —
            // трилинейная фильтрация.
            mipmap_filter: wgpu::MipmapFilterMode::Linear,
            ..Default::default()
        });
        // Сэмплер ClampToEdge (SG26e): текстурные ноды шейдер-графа с флагом
        // clamp (UI-виджет в «Деталях») — выбор сэмплера статический, на
        // кодогене (вариант пересобирается при смене флага).
        let material_sampler_clamp = device.create_sampler(&SamplerDescriptor {
            label: Some("material sampler clamp"),
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            mag_filter: FilterMode::Linear,
            min_filter: FilterMode::Linear,
            mipmap_filter: wgpu::MipmapFilterMode::Linear,
            ..Default::default()
        });
        // Карты данных материала (44b): normal/MR — ЛИНЕЙНЫЙ массив
        // (rgba8unorm — БЕЗ sRGB-декода: данные, не цвет). Слой 0 — белый;
        // использование слоя 0 шейдер гасит селектом.
        let material_data_tex = device.create_texture(&TextureDescriptor {
            label: Some("material data textures"),
            size: Extent3d {
                width: crate::textures::TEXTURE_SIZE,
                height: crate::textures::TEXTURE_SIZE,
                depth_or_array_layers: INITIAL_TEXTURE_LAYERS,
            },
            mip_level_count: crate::textures::TEXTURE_MIP_LEVELS,
            sample_count: 1,
            dimension: TextureDimension::D2,
            format: TextureFormat::Rgba8Unorm,
            usage: TextureUsages::TEXTURE_BINDING | TextureUsages::COPY_DST,
            view_formats: &[],
        });
        let material_data_tex_view = material_data_tex.create_view(&TextureViewDescriptor {
            label: Some("material data textures view"),
            dimension: Some(TextureViewDimension::D2Array),
            ..Default::default()
        });
        let frame_group = Self::build_frame_group(
            device,
            &bgl_frame,
            &frame_buffer,
            &lights_buffer,
            &cluster_buffer,
            &material_tex_view,
            &material_sampler,
            &post_params_buffer,
            &material_data_tex_view,
            &material_sampler_clamp,
        );
        let frame_group_compute = device.create_bind_group(&BindGroupDescriptor {
            label: Some("frame group compute"),
            layout: &bgl_frame_compute,
            entries: &[
                BindGroupEntry {
                    binding: 0,
                    resource: frame_buffer.as_entire_binding(),
                },
                BindGroupEntry {
                    binding: 1,
                    resource: lights_buffer.as_entire_binding(),
                },
                BindGroupEntry {
                    binding: 5,
                    resource: post_params_buffer.as_entire_binding(),
                },
            ],
        });
        // Геометрия кадра: одна группа на все меши — динамический offset
        // ведёт биндинг на регион списка видимых своего меша (256-байтное
        // выравнивание соблюдено), число мешей ограничено лишь ёмкостью
        // cull-буфера (ensure_cull_capacity).
        let geometry_group = Self::build_geometry_group(
            device,
            &bgl_geometry,
            &instances_buffer,
            &cull_buffer,
            &skin_palette_buffer,
        );
        // SG-вариант (SG8): тот же набор + страница параметров (b3) +
        // теневой атлас (SG12, b6/b7). Создаётся ПОСЛЕ атласа — см. ниже,
        // перед RenderTargets (build_geometry_sg_group биндит его).
        // Cull-группа строится в build_groups (после RenderTargets) —
        // окклюзионный тест cs_cull биндит пирамиду глубины.

        // Отсев кастеров теней (38c): заголовок/аргументы пишет CPU каждый
        // кадр, списки — cs_shadow_cull; биндится vs_shadow (динамический
        // offset списка) и draw_indexed_indirect. Лейаут на ВСЕ 40 объёмов:
        // 38d добавит грани точечных без переезда региона.
        let shadow_cull_buffer = device.create_buffer(&BufferDescriptor {
            label: Some("shadow cull buffer"),
            size: shadow_cull_buffer_size(INITIAL_MESH_CAPACITY),
            usage: BufferUsages::STORAGE | BufferUsages::INDIRECT | BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        // VP теневых объёмов: CPU пишет активные каскады (с 38d — грани)
        // каждый кадр, cs_shadow_cull тестирует сферы против их плоскостей.
        let shadow_volume_vps =
            uniform_buffer(device, "shadow volume vps", MAX_SHADOW_VOLUMES * 64);
        let shadow_cull_group = Self::build_shadow_cull_group(
            device,
            &bgl_shadow_cull,
            &instances_buffer,
            &shadow_cull_buffer,
            &shadow_volume_vps,
        );
        let shadow_vp_buffers: Vec<Buffer> = (0..SHADOW_CASCADES)
            .map(|i| uniform_buffer(device, &format!("cascade vp {i}"), SHADOW_VP_SIZE))
            .collect();
        // Слоты по UNIFORM_SLOT_BYTES (слот m содержит id меша m): vs_shadow
        // отбрасывает инстансы чужих мешей (без фильтра атлас заполняли
        // «линзы»: матрица земли на сфер/куб-мешах). Ёмкость растёт с
        // библиотекой.
        let shadow_mesh_ids: Buffer = uniform_buffer(
            device,
            "shadow mesh ids",
            INITIAL_MESH_CAPACITY * UNIFORM_SLOT_BYTES,
        );
        // Время кадра для dither-хэша fs_shadow (срез альфы, листва).
        let shadow_time_buffer = uniform_buffer(device, "shadow time", 16);
        let shadow_vp_groups: Vec<BindGroup> = shadow_vp_buffers
            .iter()
            .enumerate()
            .map(|(i, buffer)| {
                Self::build_shadow_vp_group(
                    device,
                    &bgl_shadow_vp,
                    buffer,
                    0,
                    &shadow_mesh_ids,
                    &shadow_cull_buffer,
                    &material_tex_view,
                    &material_sampler,
                    &shadow_time_buffer,
                    i,
                )
            })
            .collect();
        // Грани точечных (38d): матрица грани — b0, слот огня — b1 (позиция
        // + 1/радиус), список кастеров — общий shadow_cull. VP — один буфер
        // на все грани (слоты по UNIFORM_SLOT_BYTES, группа грани биндит свой
        // под-диапазон): покадровая запись одной операцией, 36 отдельных
        // write_buffer ≈ 45 мс/кадр (узкое место точечных теней на 6 FPS).
        let point_face_vp_buffer: Buffer = uniform_buffer(
            device,
            "point face vps",
            POINT_FACE_TOTAL as u64 * UNIFORM_SLOT_BYTES,
        );
        let point_face_ids: Buffer = uniform_buffer(
            device,
            "point face ids",
            POINT_FACE_TOTAL as u64 * INITIAL_MESH_CAPACITY * UNIFORM_SLOT_BYTES,
        );
        let point_face_vp_groups: Vec<BindGroup> = (0..POINT_FACE_TOTAL)
            .map(|i| {
                Self::build_shadow_vp_group(
                    device,
                    &bgl_shadow_vp,
                    &point_face_vp_buffer,
                    (i as u64) * UNIFORM_SLOT_BYTES,
                    &point_face_ids,
                    &shadow_cull_buffer,
                    &material_tex_view,
                    &material_sampler,
                    &shadow_time_buffer,
                    i,
                )
            })
            .collect();

        // Декали (50a): один storage-массив на все записи (176 Б × MAX_DECALS),
        // bind group собирается в build_rt_groups вместе с копиями GBuffer.
        let decal_storage = device.create_buffer(&BufferDescriptor {
            label: Some("decal storage"),
            size: MAX_DECALS as u64 * DECAL_RECORD_SIZE,
            usage: BufferUsages::STORAGE | BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        FrameBuffers {
            frame_buffer,
            lights_buffer,
            post_params_buffer,
            fog_volumes_buffer,
            fog_params_buffer,
            exposure_buffer,
            cluster_buffer,
            gi_proxy_buffer,
            skin_palette_buffer,
            sg_surface_params_buffer,
            sg_material_params_buffer,
            instances_buffer,
            graph_params_buffer,
            cull_buffer,
            ssr_miss_buffer,
            probe_meta_buffer,
            probe_sh_buffer,
            particle_buffer,
            particle_params_buffer,
            particle_vertex_buffer,
            pt_accum_a,
            pt_accum_b,
            pt_sq_a,
            pt_sq_b,
            pt_sample,
            pt_filter_a,
            pt_filter_b,
            pt_filter_params,
            material_tex,
            material_tex_view,
            material_sampler,
            material_sampler_clamp,
            material_data_tex,
            material_data_tex_view,
            frame_group,
            frame_group_compute,
            geometry_group,
            occl_counters,
            occl_stats_buffer,
            occl_flags,
            occl_params_buffer,
            shadow_vp_buffers,
            shadow_time_buffer,
            shadow_mesh_ids,
            shadow_vp_groups,
            shadow_cull_buffer,
            shadow_volume_vps,
            shadow_cull_group,
            point_face_vp_buffer,
            point_face_ids,
            point_face_vp_groups,
            decal_storage,
        }
    }

    /// Группы, зависящие от рендер-таргетов и теневого атласа: сам атлас,
    /// RenderTargets, rt-группы, пост-группы и SG-варианты geometry/glass.
    /// Вызывается после create_buffers — биндит его буферы.
    fn build_groups(
        device: &Device,
        layouts: &FrameLayouts,
        buffers: &FrameBuffers,
        target_format: TextureFormat,
        size: (u32, u32),
        full: (u32, u32),
        sky_env: &TextureView,
        sg_env: &TextureView,
        fog_noise: &TextureView,
        fog_heightmap: &TextureView,
    ) -> FrameGroups {
        let FrameLayouts {
            bgl_geometry_sg,
            bgl_light,
            bgl_sky,
            bgl_composite,
            bgl_blit,
            bgl_sg_post,
            bgl_gtao_main,
            bgl_gtao_denoise,
            bgl_sg_compute,
            bgl_taa,
            bgl_bloom,
            bgl_exposure,
            bgl_depth_pyramid_seed,
            bgl_depth_pyramid_down,
            bgl_dof,
            bgl_flares,
            bgl_fog_scatter,
            bgl_fog_apply,
            bgl_ssr,
            bgl_cas,
            bgl_easu,
            bgl_rcas,
            bgl_shadow_march,
            bgl_shadow_taa,
            bgl_shadow_blur,
            bgl_gi_trace,
            bgl_ssr_fallback,
            bgl_gi_apply,
            bgl_pt,
            bgl_pt_filter,
            bgl_pt_post,
            bgl_indirect_apply,
            bgl_glass,
            bgl_glass_sg,
            bgl_particles,
            bgl_decal,
            bgl_cull_compute,
            ..
        } = layouts.clone();
        let FrameBuffers {
            fog_volumes_buffer,
            fog_params_buffer,
            exposure_buffer,
            gi_proxy_buffer,
            probe_meta_buffer,
            probe_sh_buffer,
            skin_palette_buffer,
            sg_surface_params_buffer,
            sg_material_params_buffer,
            instances_buffer,
            graph_params_buffer,
            cull_buffer,
            occl_counters,
            occl_stats_buffer,
            occl_flags,
            occl_params_buffer,
            ssr_miss_buffer,
            particle_buffer,
            particle_params_buffer,
            pt_accum_a,
            pt_accum_b,
            pt_sq_a,
            pt_sq_b,
            pt_sample,
            pt_filter_a,
            pt_filter_b,
            pt_filter_params,
            material_tex_view,
            material_data_tex_view,
            material_sampler_clamp,
            ..
        } = buffers.clone();
        // --- Тени, геометрия, сэмплеры ------------------------------------
        let (shadow_atlas, shadow_atlas_view) = rt_texture(
            device,
            "shadow atlas",
            gbuffer_spec::DEPTH_FORMAT,
            (SHADOW_ATLAS_SIZE, SHADOW_ATLAS_SIZE),
            TextureUsages::COPY_SRC, // диагностика: дамп атласа
        );
        // Атлас точечных (38d): depth, сэмплируется light/fog (TEXTURE_BINDING
        // внутри rt_texture), дамп для диагностики.
        let (_point_shadow_atlas, point_shadow_atlas_view) = rt_texture(
            device,
            "point shadow atlas",
            gbuffer_spec::DEPTH_FORMAT,
            (POINT_SHADOW_ATLAS_SIZE, POINT_SHADOW_ATLAS_SIZE),
            TextureUsages::COPY_SRC,
        );
        let (fog_volume, fog_volume_view, fog_grid) = fog_volume(device, size);

        let linear_sampler = device.create_sampler(&SamplerDescriptor {
            label: Some("linear"),
            address_mode_u: wgpu::AddressMode::Repeat,
            address_mode_v: wgpu::AddressMode::Repeat,
            mag_filter: FilterMode::Linear,
            min_filter: FilterMode::Linear,
            mipmap_filter: wgpu::MipmapFilterMode::Nearest,
            ..Default::default()
        });
        let comparison_sampler = device.create_sampler(&SamplerDescriptor {
            label: Some("shadow comparison"),
            mag_filter: FilterMode::Linear,
            min_filter: FilterMode::Linear,
            mipmap_filter: wgpu::MipmapFilterMode::Nearest,
            compare: Some(CompareFunction::Less),
            ..Default::default()
        });

        // SG-вариант geometry-группы (SG8+SG12): создаётся здесь, а не рядом
        // с geometry_group — биндит теневой атлас, созданный выше.
        let geometry_sg_group = Self::build_geometry_sg_group(
            device,
            &bgl_geometry_sg,
            &instances_buffer,
            &cull_buffer,
            &skin_palette_buffer,
            &graph_params_buffer,
            &shadow_atlas_view,
            &linear_sampler,
            &sg_surface_params_buffer,
            &sg_material_params_buffer,
            sg_env,
        );

        let rt = RenderTargets::new(device, target_format, size, full);
        // Кулл-группа биндит пирамиду глубины (окклюзионный тест cs_cull) —
        // собирается только после rt.
        let cull_group = Self::build_cull_group(
            device,
            &bgl_cull_compute,
            &instances_buffer,
            &cull_buffer,
            &occl_params_buffer,
            &rt.depth_pyramid,
            &occl_counters,
            &occl_stats_buffer,
            &occl_flags,
        );
        let groups = Self::build_rt_groups(
            device,
            &rt,
            &graph_params_buffer,
            &shadow_atlas_view,
            &point_shadow_atlas_view,
            &fog_volume_view,
            &gi_proxy_buffer,
            &probe_meta_buffer,
            &probe_sh_buffer,
            &ssr_miss_buffer,
            &pt_accum_a,
            &pt_accum_b,
            &pt_sq_a,
            &pt_sq_b,
            &pt_sample,
            &pt_filter_a,
            &pt_filter_b,
            &pt_filter_params,
            &instances_buffer,
            &cull_buffer,
            &particle_buffer,
            &particle_params_buffer,
            &exposure_buffer,
            &fog_volumes_buffer,
            &fog_params_buffer,
            &buffers.decal_storage,
            sky_env,
            fog_noise,
            fog_heightmap,
            RtLayouts {
                light: &bgl_light,
                sky: &bgl_sky,
                composite: &bgl_composite,
                blit: &bgl_blit,
                gtao_main: &bgl_gtao_main,
                gtao_denoise: &bgl_gtao_denoise,
                sg_compute: &bgl_sg_compute,
                taa: &bgl_taa,
                fog_scatter: &bgl_fog_scatter,
                fog_apply: &bgl_fog_apply,
                ssr: &bgl_ssr,
                gi_trace: &bgl_gi_trace,
                gi_apply: &bgl_gi_apply,
                cas: &bgl_cas,
                easu: &bgl_easu,
                rcas: &bgl_rcas,
                march: &bgl_shadow_march,
                shadow_taa: &bgl_shadow_taa,
                shadow_blur: &bgl_shadow_blur,
                ssr_fallback: &bgl_ssr_fallback,
                pt: &bgl_pt,
                pt_filter: &bgl_pt_filter,
                pt_post: &bgl_pt_post,
                indirect_apply: &bgl_indirect_apply,
                glass: &bgl_glass,
                particles: &bgl_particles,
                bloom: &bgl_bloom,
                exposure: &bgl_exposure,
                dof: &bgl_dof,
                flares: &bgl_flares,
                depth_pyramid_seed: &bgl_depth_pyramid_seed,
                depth_pyramid_down: &bgl_depth_pyramid_down,
                decal: &bgl_decal,
            },
            (&linear_sampler, &comparison_sampler, &material_sampler_clamp),
        );
        let post_groups = Self::build_post_groups(
            device,
            &rt,
            &bgl_sg_post,
            &material_tex_view,
            &material_data_tex_view,
            &linear_sampler,
            &graph_params_buffer,
        );
        let post_blit_group = device.create_bind_group(&BindGroupDescriptor {
            label: Some("sg post blit"),
            layout: &bgl_blit,
            entries: &[
                BindGroupEntry {
                    binding: 0,
                    resource: BindingResource::TextureView(&rt.post_a),
                },
                BindGroupEntry {
                    binding: 1,
                    resource: BindingResource::Sampler(&linear_sampler),
                },
            ],
        });
        // Стекло SG-вариантов (SG8): bgl_glass_sg + страница параметров.
        let glass_sg_group = Self::build_glass_sg_group(
            device,
            &bgl_glass_sg,
            &instances_buffer,
            &cull_buffer,
            &rt,
            &linear_sampler,
            &graph_params_buffer,
        );
        FrameGroups {
            shadow_atlas,
            shadow_atlas_view,
            point_shadow_atlas_view,
            fog_volume,
            fog_volume_view,
            fog_grid,
            linear_sampler,
            comparison_sampler,
            geometry_sg_group,
            cull_group,
            rt,
            groups,
            post_groups,
            post_blit_group,
            glass_sg_group,
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn build_rt_groups(
        device: &Device,
        rt: &RenderTargets,
        graph_params_buffer: &Buffer,
        atlas: &TextureView,
        point_atlas: &TextureView,
        fog_volume_view: &TextureView,
        gi_proxy: &Buffer,
        probe_meta: &Buffer,
        probe_sh: &Buffer,
        ssr_miss_buffer: &Buffer,
        pt_accum_a: &Buffer,
        pt_accum_b: &Buffer,
        pt_sq_a: &Buffer,
        pt_sq_b: &Buffer,
        pt_sample: &Buffer,
        pt_filter_a: &Buffer,
        pt_filter_b: &Buffer,
        pt_filter_params: &Buffer,
        instances_buffer: &Buffer,
        cull_buffer: &Buffer,
        particle_buffer: &Buffer,
        particle_params: &Buffer,
        exposure_buffer: &Buffer,
        fog_volumes_buffer: &Buffer,
        fog_params_buffer: &Buffer,
        decal_storage: &Buffer,
        sky_env: &TextureView,
        fog_noise: &TextureView,
        fog_heightmap: &TextureView,
        layouts: RtLayouts<'_>,
        samplers: (&Sampler, &Sampler, &Sampler),
    ) -> RtGroups {
        let RtLayouts {
            light,
            sky,
            composite,
            blit: blit_layout,
            gtao_main,
            gtao_denoise,
            sg_compute,
            taa,
            fog_scatter,
            fog_apply,
            ssr,
            gi_trace,
            gi_apply,
            cas,
            easu,
            rcas,
            march,
            shadow_taa,
            shadow_blur,
            ssr_fallback,
            pt,
            pt_filter: pt_filter_bgl,
            pt_post: pt_post_bgl,
            indirect_apply,
            glass,
            particles: particles_bgl,
            bloom,
            exposure,
            dof,
            flares,
            depth_pyramid_seed,
            depth_pyramid_down,
            decal: decal_bgl,
        } = layouts;
        let (linear, comparison, heightmap_sampler) = samplers;
        fn tex(view: &TextureView) -> BindingResource<'_> {
            BindingResource::TextureView(view)
        }

        // Декали (50a): storage-массив записей + копии GBuffer0/1/2 — декаль
        // читает прежние каналы и лерпит сама (у пайплайна blend выключен).
        let decal = device.create_bind_group(&BindGroupDescriptor {
            label: Some("decal group"),
            layout: decal_bgl,
            entries: &[
                BindGroupEntry {
                    binding: 0,
                    resource: decal_storage.as_entire_binding(),
                },
                BindGroupEntry {
                    binding: 1,
                    resource: tex(&rt.decal_copies[0].1),
                },
                BindGroupEntry {
                    binding: 2,
                    resource: tex(&rt.decal_copies[1].1),
                },
                BindGroupEntry {
                    binding: 3,
                    resource: tex(&rt.decal_copies[2].1),
                },
            ],
        });

        // Пирамида глубины (этап 34b): сид читает главную глубину и пишет
        // уровень 0; каждый down-уровень читает предыдущий мип, пишет свой.
        let depth_pyramid_seed = device.create_bind_group(&BindGroupDescriptor {
            label: Some("depth pyramid seed"),
            layout: depth_pyramid_seed,
            entries: &[
                BindGroupEntry {
                    binding: 0,
                    resource: tex(&rt.depth),
                },
                BindGroupEntry {
                    binding: 1,
                    resource: tex(&rt.depth_pyramid_writes[0]),
                },
            ],
        });
        let depth_pyramid_down = (1..rt.depth_pyramid_levels)
            .map(|level| {
                device.create_bind_group(&BindGroupDescriptor {
                    label: Some("depth pyramid downsample"),
                    layout: depth_pyramid_down,
                    entries: &[
                        BindGroupEntry {
                            binding: 2,
                            resource: tex(&rt.depth_pyramid_reads[(level - 1) as usize]),
                        },
                        BindGroupEntry {
                            binding: 3,
                            resource: tex(&rt.depth_pyramid_writes[level as usize]),
                        },
                    ],
                })
            })
            .collect();

        // Пари 0 пишет историю A → свет читает A; пари 1 — B.
        let (light_a, light_b) = Self::build_light_pair(
            device,
            light,
            rt,
            atlas,
            linear,
            comparison,
            point_atlas,
            probe_meta,
            probe_sh,
        );
        let shadow_march = device.create_bind_group(&BindGroupDescriptor {
            label: Some("shadow march group"),
            layout: march,
            entries: &[
                BindGroupEntry {
                    binding: 0,
                    resource: tex(&rt.depth),
                },
                BindGroupEntry {
                    binding: 1,
                    resource: tex(atlas),
                },
                BindGroupEntry {
                    binding: 2,
                    resource: tex(&rt.gbuffer1),
                },
                BindGroupEntry {
                    binding: 3,
                    resource: BindingResource::Sampler(linear),
                },
            ],
        });
        // Обратная пара: пари 0 пишет A → TAA читает B (hist b→a) и наоборот.
        let [shadow_taa_a, shadow_taa_b] = std::array::from_fn(|i| {
            let hist = if i == 0 {
                &rt.shadow_hist_b
            } else {
                &rt.shadow_hist_a
            };
            device.create_bind_group(&BindGroupDescriptor {
                label: Some(if i == 0 {
                    "shadow taa group (hist b→a)"
                } else {
                    "shadow taa group (hist a→b)"
                }),
                layout: shadow_taa,
                entries: &[
                    BindGroupEntry {
                        binding: 0,
                        resource: tex(&rt.shadow_vis),
                    },
                    BindGroupEntry {
                        binding: 1,
                        resource: tex(hist),
                    },
                    BindGroupEntry {
                        binding: 2,
                        resource: tex(&rt.depth),
                    },
                    BindGroupEntry {
                        binding: 3,
                        resource: BindingResource::Sampler(linear),
                    },
                ],
            })
        });
        // Blur поля видимости: H читает vis → пишет tmp; V читает tmp → vis.
        let shadow_blur_h = device.create_bind_group(&BindGroupDescriptor {
            label: Some("shadow blur (vis→tmp)"),
            layout: shadow_blur,
            entries: &[
                BindGroupEntry {
                    binding: 0,
                    resource: tex(&rt.shadow_vis),
                },
                BindGroupEntry {
                    binding: 1,
                    resource: BindingResource::Sampler(linear),
                },
            ],
        });
        let shadow_blur_v = device.create_bind_group(&BindGroupDescriptor {
            label: Some("shadow blur (tmp→vis)"),
            layout: shadow_blur,
            entries: &[
                BindGroupEntry {
                    binding: 0,
                    resource: tex(&rt.shadow_blur_tmp),
                },
                BindGroupEntry {
                    binding: 1,
                    resource: BindingResource::Sampler(linear),
                },
            ],
        });
        let sky = Self::build_sky_group(device, sky, &rt.depth, sky_env, linear);
        // GTAO: интеграл → ao_raw; денойз ×2: ao_raw→ao_hist→ssao.
        let gtao_main = device.create_bind_group(&BindGroupDescriptor {
            label: Some("gtao main group"),
            layout: gtao_main,
            entries: &[
                BindGroupEntry {
                    binding: 0,
                    resource: tex(&rt.depth),
                },
                BindGroupEntry {
                    binding: 1,
                    resource: tex(&rt.gbuffer1),
                },
                BindGroupEntry {
                    binding: 2,
                    resource: tex(&rt.ao_raw),
                },
                BindGroupEntry {
                    binding: 3,
                    resource: tex(&rt.depth_pyramid),
                },
            ],
        });
        let gtao_denoise_a = device.create_bind_group(&BindGroupDescriptor {
            label: Some("gtao denoise (raw→hist)"),
            layout: gtao_denoise,
            entries: &[
                BindGroupEntry {
                    binding: 0,
                    resource: tex(&rt.depth),
                },
                BindGroupEntry {
                    binding: 4,
                    resource: tex(&rt.ao_raw),
                },
                BindGroupEntry {
                    binding: 5,
                    resource: tex(&rt.ao_hist),
                },
            ],
        });
        let gtao_denoise_b = device.create_bind_group(&BindGroupDescriptor {
            label: Some("gtao denoise (hist→ssao)"),
            layout: gtao_denoise,
            entries: &[
                BindGroupEntry {
                    binding: 0,
                    resource: tex(&rt.depth),
                },
                BindGroupEntry {
                    binding: 4,
                    resource: tex(&rt.ao_hist),
                },
                BindGroupEntry {
                    binding: 5,
                    resource: tex(&rt.ssao),
                },
            ],
        });
        // Стек compute-графов (SG15): шаг i читает chain[1−p], пишет
        // chain[p] (p = i%2); последние две группы пишут в ssao — ими
        // завершается стек, потребители AO ничего не знают о цепочке.
        let sg_compute_group = |step_parity: usize, to_ssao: bool| {
            device.create_bind_group(&BindGroupDescriptor {
                label: Some("sg compute chain"),
                layout: sg_compute,
                entries: &[
                    BindGroupEntry {
                        binding: 0,
                        resource: tex(&rt.depth),
                    },
                    BindGroupEntry {
                        binding: 1,
                        resource: tex(&rt.gbuffer1),
                    },
                    BindGroupEntry {
                        binding: 2,
                        resource: tex(&rt.depth_pyramid),
                    },
                    BindGroupEntry {
                        binding: 3,
                        resource: tex(&rt.sg_chain[1 - step_parity]),
                    },
                    BindGroupEntry {
                        binding: 4,
                        resource: tex(if to_ssao {
                            &rt.ssao
                        } else {
                            &rt.sg_chain[step_parity]
                        }),
                    },
                    BindGroupEntry {
                        binding: 5,
                        resource: BindingResource::Buffer(BufferBinding {
                            buffer: &graph_params_buffer,
                            offset: 0,
                            size: BufferSize::new(SG_PARAMS_PAGE_BYTES),
                        }),
                    },
                ],
            })
        };
        let sg_compute = [
            sg_compute_group(0, false),
            sg_compute_group(1, false),
            sg_compute_group(0, true),
            sg_compute_group(1, true),
        ];
        let fog_scatter = device.create_bind_group(&BindGroupDescriptor {
            label: Some("fog scatter group"),
            layout: fog_scatter,
            entries: &[
                BindGroupEntry {
                    binding: 0,
                    resource: BindingResource::TextureView(fog_volume_view),
                },
                BindGroupEntry {
                    binding: 1,
                    resource: tex(atlas),
                },
                BindGroupEntry {
                    binding: 2,
                    resource: BindingResource::Sampler(comparison),
                },
                BindGroupEntry {
                    binding: 3,
                    resource: fog_volumes_buffer.as_entire_binding(),
                },
                BindGroupEntry {
                    binding: 4,
                    resource: tex(point_atlas),
                },
                BindGroupEntry {
                    binding: 5,
                    resource: fog_params_buffer.as_entire_binding(),
                },
                // Шум тумана: luma8-тайлинг; сэмплер тот же linear (Repeat).
                BindGroupEntry {
                    binding: 6,
                    resource: tex(fog_noise),
                },
                BindGroupEntry {
                    binding: 7,
                    resource: BindingResource::Sampler(linear),
                },
                // Карта высот (лента «рельеф», маска реки): сэмплер Clamp.
                BindGroupEntry {
                    binding: 8,
                    resource: tex(fog_heightmap),
                },
                BindGroupEntry {
                    binding: 9,
                    resource: BindingResource::Sampler(heightmap_sampler),
                },
            ],
        });
        let fog_apply = device.create_bind_group(&BindGroupDescriptor {
            label: Some("fog apply group"),
            layout: fog_apply,
            entries: &[
                BindGroupEntry {
                    binding: 0,
                    resource: tex(fog_volume_view),
                },
                BindGroupEntry {
                    binding: 1,
                    resource: BindingResource::Sampler(linear),
                },
                BindGroupEntry {
                    binding: 2,
                    resource: tex(&rt.depth),
                },
                BindGroupEntry {
                    binding: 3,
                    resource: tex(&rt.gi_applied),
                },
            ],
        });
        let ssr = device.create_bind_group(&BindGroupDescriptor {
            label: Some("ssr group"),
            layout: ssr,
            entries: &[
                BindGroupEntry {
                    binding: 0,
                    resource: tex(&rt.light_buffer),
                },
                BindGroupEntry {
                    binding: 1,
                    resource: tex(&rt.depth),
                },
                BindGroupEntry {
                    binding: 2,
                    resource: tex(&rt.gbuffer1),
                },
                BindGroupEntry {
                    binding: 3,
                    resource: tex(&rt.gbuffer2),
                },
                BindGroupEntry {
                    binding: 4,
                    resource: BindingResource::Sampler(linear),
                },
            ],
        });
        let gi_trace = Self::build_gi_trace_group(
            device,
            gi_trace,
            rt,
            gi_proxy,
            linear,
            probe_meta,
            probe_sh,
        );
        let gi_apply = device.create_bind_group(&BindGroupDescriptor {
            label: Some("gi apply group"),
            layout: gi_apply,
            entries: &[
                BindGroupEntry {
                    binding: 0,
                    resource: tex(&rt.reflect),
                },
                BindGroupEntry {
                    binding: 1,
                    resource: tex(&rt.gi),
                },
                BindGroupEntry {
                    binding: 2,
                    resource: tex(&rt.gbuffer0),
                },
                BindGroupEntry {
                    binding: 3,
                    resource: tex(&rt.depth),
                },
                BindGroupEntry {
                    binding: 4,
                    resource: BindingResource::Sampler(linear),
                },
                BindGroupEntry {
                    binding: 5,
                    resource: tex(&rt.gbuffer1),
                },
                BindGroupEntry {
                    binding: 6,
                    resource: tex(&rt.ssao),
                },
                BindGroupEntry {
                    binding: 7,
                    resource: tex(&rt.gbuffer2),
                },
            ],
        });
        let cas = device.create_bind_group(&BindGroupDescriptor {
            label: Some("cas group"),
            layout: cas,
            entries: &[
                BindGroupEntry {
                    binding: 0,
                    resource: tex(&rt.intermediate),
                },
                BindGroupEntry {
                    binding: 1,
                    resource: BindingResource::Sampler(linear),
                },
            ],
        });
        let taa_a = device.create_bind_group(&BindGroupDescriptor {
            label: Some("taa group a→b"),
            layout: taa,
            entries: &[
                BindGroupEntry {
                    binding: 0,
                    resource: tex(&rt.fogged),
                },
                BindGroupEntry {
                    binding: 1,
                    resource: tex(&rt.taa_a),
                },
                BindGroupEntry {
                    binding: 2,
                    resource: BindingResource::Sampler(linear),
                },
                BindGroupEntry {
                    binding: 3,
                    resource: tex(&rt.depth),
                },
                BindGroupEntry {
                    binding: 4,
                    resource: tex(&rt.velocity),
                },
                BindGroupEntry {
                    binding: 5,
                    resource: tex(&rt.taa_depth_hist),
                },
                BindGroupEntry {
                    binding: 6,
                    resource: tex(&rt.taa_id_hist),
                },
                BindGroupEntry {
                    binding: 7,
                    resource: tex(&rt.mask),
                },
                BindGroupEntry {
                    binding: 8,
                    resource: tex(&rt.gbuffer1),
                },
            ],
        });
        let taa_b = device.create_bind_group(&BindGroupDescriptor {
            label: Some("taa group b→a"),
            layout: taa,
            entries: &[
                BindGroupEntry {
                    binding: 0,
                    resource: tex(&rt.fogged),
                },
                BindGroupEntry {
                    binding: 1,
                    resource: tex(&rt.taa_b),
                },
                BindGroupEntry {
                    binding: 2,
                    resource: BindingResource::Sampler(linear),
                },
                BindGroupEntry {
                    binding: 3,
                    resource: tex(&rt.depth),
                },
                BindGroupEntry {
                    binding: 4,
                    resource: tex(&rt.velocity),
                },
                BindGroupEntry {
                    binding: 5,
                    resource: tex(&rt.taa_depth_hist),
                },
                BindGroupEntry {
                    binding: 6,
                    resource: tex(&rt.taa_id_hist),
                },
                BindGroupEntry {
                    binding: 7,
                    resource: tex(&rt.mask),
                },
                BindGroupEntry {
                    binding: 8,
                    resource: tex(&rt.gbuffer1),
                },
            ],
        });
        #[allow(clippy::too_many_arguments)]
        fn composite_entry<'a>(
            view: &'a TextureView,
            ssao: &'a TextureView,
            velocity: &'a TextureView,
            gi: &'a TextureView,
            gi_applied: &'a TextureView,
            mask: &'a TextureView,
            depth: &'a TextureView,
            g0: &'a TextureView,
            g1: &'a TextureView,
            g2: &'a TextureView,
            shadow_hist: &'a TextureView,
            pt_display: &'a TextureView,
            pt_display_pol: &'a TextureView,
            bloom: &'a TextureView,
            flares: &'a TextureView,
            depth_pyramid: &'a TextureView,
            light_raw: &'a TextureView,
            linear: &'a Sampler,
            exposure_state: &'a Buffer,
        ) -> Vec<BindGroupEntry<'a>> {
            vec![
                BindGroupEntry {
                    binding: 0,
                    resource: tex(view),
                },
                BindGroupEntry {
                    binding: 1,
                    resource: tex(depth),
                },
                BindGroupEntry {
                    binding: 2,
                    resource: tex(g0),
                },
                BindGroupEntry {
                    binding: 3,
                    resource: tex(g1),
                },
                BindGroupEntry {
                    binding: 4,
                    resource: tex(g2),
                },
                BindGroupEntry {
                    binding: 5,
                    resource: BindingResource::Sampler(linear),
                },
                BindGroupEntry {
                    binding: 6,
                    resource: tex(ssao),
                },
                BindGroupEntry {
                    binding: 7,
                    resource: tex(velocity),
                },
                BindGroupEntry {
                    binding: 9,
                    resource: tex(gi),
                },
                BindGroupEntry {
                    binding: 12,
                    resource: tex(gi_applied),
                },
                BindGroupEntry {
                    binding: 8,
                    resource: tex(mask),
                },
                BindGroupEntry {
                    binding: 10,
                    resource: tex(shadow_hist),
                },
                BindGroupEntry {
                    binding: 11,
                    resource: tex(pt_display),
                },
                BindGroupEntry {
                    binding: 14,
                    resource: tex(pt_display_pol),
                },
                BindGroupEntry {
                    binding: 16,
                    resource: tex(bloom),
                },
                BindGroupEntry {
                    binding: 18,
                    resource: tex(flares),
                },
                BindGroupEntry {
                    binding: 19,
                    resource: tex(depth_pyramid),
                },
                BindGroupEntry {
                    binding: 20,
                    resource: tex(light_raw),
                },
                BindGroupEntry {
                    binding: 17,
                    resource: exposure_state.as_entire_binding(),
                },
            ]
        }
        // Теневая история — та же, что читает light-пасс этого паритета:
        // пари 0 пишет A → свет и композит читают A; пари 1 — B.
        let composite_a = device.create_bind_group(&BindGroupDescriptor {
            label: Some("composite group (taa=out b)"),
            layout: composite,
            entries: &composite_entry(
                &rt.taa_b,
                &rt.ssao,
                &rt.velocity,
                &rt.gi,
                &rt.gi_applied,
                &rt.mask,
                &rt.depth,
                &rt.gbuffer0,
                &rt.gbuffer1,
                &rt.gbuffer2,
                &rt.shadow_hist_a,
                &rt.pt_display,
                &rt.pt_display_pol_b,
                &rt.bloom_up[BLOOM_UP_LEVELS - 1],
                &rt.flares,
                &rt.depth_pyramid,
                &rt.light_buffer,
                linear,
                exposure_buffer,
            ),
        });
        let composite_b = device.create_bind_group(&BindGroupDescriptor {
            label: Some("composite group (taa=out a)"),
            layout: composite,
            entries: &composite_entry(
                &rt.taa_a,
                &rt.ssao,
                &rt.velocity,
                &rt.gi,
                &rt.gi_applied,
                &rt.mask,
                &rt.depth,
                &rt.gbuffer0,
                &rt.gbuffer1,
                &rt.gbuffer2,
                &rt.shadow_hist_b,
                &rt.pt_display,
                &rt.pt_display_pol_b,
                &rt.bloom_up[BLOOM_UP_LEVELS - 1],
                &rt.flares,
                &rt.depth_pyramid,
                &rt.light_buffer,
                linear,
                exposure_buffer,
            ),
        });
        // Bloom (Beautify): down — [0,1] выход TAA по паритету (как читает
        // композит), [2..] предыдущие мипы; up — (более широкий слой, слой
        // своего размера) для up3..up0.
        let bloom_down_groups: [BindGroup; BLOOM_DOWN_GROUPS] = std::array::from_fn(|i| {
            let src = match i {
                0 => &rt.taa_b, // пари 0: композит читает B
                1 => &rt.taa_a,
                i => &rt.bloom_down[i - 2],
            };
            device.create_bind_group(&BindGroupDescriptor {
                label: Some("bloom down"),
                layout: bloom,
                entries: &[
                    BindGroupEntry {
                        binding: 0,
                        resource: tex(src),
                    },
                    BindGroupEntry {
                        binding: 1,
                        resource: tex(src),
                    },
                    BindGroupEntry {
                        binding: 2,
                        resource: BindingResource::Sampler(linear),
                    },
                ],
            })
        });
        let bloom_up_src: [&TextureView; BLOOM_UP_LEVELS] = std::array::from_fn(|j| {
            if j == 0 {
                &rt.bloom_down[BLOOM_DOWN_LEVELS - 1]
            } else {
                &rt.bloom_up[j - 1]
            }
        });
        let bloom_up_add: [&TextureView; BLOOM_UP_LEVELS] =
            std::array::from_fn(|j| &rt.bloom_down[BLOOM_DOWN_LEVELS - 2 - j]);
        let bloom_up_groups: [BindGroup; BLOOM_UP_LEVELS] = std::array::from_fn(|j| {
            device.create_bind_group(&BindGroupDescriptor {
                label: Some("bloom up"),
                layout: bloom,
                entries: &[
                    BindGroupEntry {
                        binding: 0,
                        resource: tex(&bloom_up_src[j]),
                    },
                    BindGroupEntry {
                        binding: 1,
                        resource: tex(&bloom_up_add[j]),
                    },
                    BindGroupEntry {
                        binding: 2,
                        resource: BindingResource::Sampler(linear),
                    },
                ],
            })
        });
        // Автоэкспозиция: [0] пари 0 (источник taa_b — как у композита),
        // [1] пари 1 (taa_a); состояние общее.
        let exposure_src = [&rt.taa_b, &rt.taa_a];
        let exposure_groups: [BindGroup; 2] = std::array::from_fn(|p| {
            device.create_bind_group(&BindGroupDescriptor {
                label: Some("exposure"),
                layout: exposure,
                entries: &[
                    BindGroupEntry {
                        binding: 0,
                        resource: tex(&exposure_src[p]),
                    },
                    BindGroupEntry {
                        binding: 1,
                        resource: BindingResource::Sampler(linear),
                    },
                    BindGroupEntry {
                        binding: 2,
                        resource: exposure_buffer.as_entire_binding(),
                    },
                ],
            })
        });
        // DoF: [0] пари 0 (src taa_b), [1] пари 1 (src taa_a).
        let dof_src = [&rt.taa_b, &rt.taa_a];
        let dof_groups: [BindGroup; 2] = std::array::from_fn(|p| {
            device.create_bind_group(&BindGroupDescriptor {
                label: Some("dof"),
                layout: dof,
                entries: &[
                    BindGroupEntry {
                        binding: 0,
                        resource: tex(&dof_src[p]),
                    },
                    BindGroupEntry {
                        binding: 1,
                        resource: tex(&rt.depth),
                    },
                    BindGroupEntry {
                        binding: 2,
                        resource: BindingResource::Sampler(linear),
                    },
                ],
            })
        });
        // Lens flares: [0] пари 0 (src taa_b), [1] пари 1 (src taa_a).
        let flares_src = [&rt.taa_b, &rt.taa_a];
        let flares_groups: [BindGroup; 2] = std::array::from_fn(|p| {
            device.create_bind_group(&BindGroupDescriptor {
                label: Some("flares"),
                layout: flares,
                entries: &[
                    BindGroupEntry {
                        binding: 0,
                        resource: tex(&flares_src[p]),
                    },
                    BindGroupEntry {
                        binding: 1,
                        resource: tex(&rt.depth),
                    },
                    BindGroupEntry {
                        binding: 2,
                        resource: BindingResource::Sampler(linear),
                    },
                ],
            })
        });
        let blit = device.create_bind_group(&BindGroupDescriptor {
            label: Some("blit group"),
            layout: blit_layout,
            entries: &[
                BindGroupEntry {
                    binding: 0,
                    resource: tex(&rt.sharpened),
                },
                BindGroupEntry {
                    binding: 1,
                    resource: BindingResource::Sampler(linear),
                },
            ],
        });
        let easu = device.create_bind_group(&BindGroupDescriptor {
            label: Some("easu group"),
            layout: easu,
            entries: &[
                BindGroupEntry {
                    binding: 0,
                    resource: tex(&rt.sharpened),
                },
                BindGroupEntry {
                    binding: 1,
                    resource: BindingResource::Sampler(linear),
                },
            ],
        });
        let rcas = device.create_bind_group(&BindGroupDescriptor {
            label: Some("rcas group"),
            layout: rcas,
            entries: &[BindGroupEntry {
                binding: 0,
                resource: tex(&rt.upscaled),
            }],
        });
        let ssr_fallback_group = device.create_bind_group(&BindGroupDescriptor {
            label: Some("ssr fallback group"),
            layout: ssr_fallback,
            entries: &[
                BindGroupEntry {
                    binding: 0,
                    resource: tex(&rt.ssr_miss),
                },
                BindGroupEntry {
                    binding: 1,
                    resource: ssr_miss_buffer.as_entire_binding(),
                },
                BindGroupEntry {
                    binding: 2,
                    resource: tex(&rt.light_buffer),
                },
                BindGroupEntry {
                    binding: 3,
                    resource: tex(&rt.depth),
                },
                BindGroupEntry {
                    binding: 4,
                    resource: tex(&rt.gbuffer1),
                },
                BindGroupEntry {
                    binding: 5,
                    resource: tex(&rt.gbuffer2),
                },
                BindGroupEntry {
                    binding: 9,
                    resource: gi_proxy.as_entire_binding(),
                },
                BindGroupEntry {
                    binding: 7,
                    resource: BindingResource::TextureView(&rt.reflect),
                },
                BindGroupEntry {
                    binding: 8,
                    resource: BindingResource::Sampler(linear),
                },
            ],
        });
        // Паритет 0: читаем A, пишем B; паритет 1: читаем B, пишем A.
        let (pt_a, pt_b) = Self::build_pt_groups(
            device,
            pt,
            pt_accum_a,
            pt_accum_b,
            pt_sq_a,
            pt_sq_b,
            pt_sample,
            pt_filter_b,
            rt,
            gi_proxy,
        );
        let pt_filter = [
            Self::build_pt_filter_groups(
                device,
                pt_filter_bgl,
                pt_sample,
                pt_accum_a,
                pt_sq_a,
                pt_filter_a,
                pt_filter_b,
                pt_filter_params,
                rt,
            ),
            Self::build_pt_filter_groups(
                device,
                pt_filter_bgl,
                pt_sample,
                pt_accum_b,
                pt_sq_b,
                pt_filter_a,
                pt_filter_b,
                pt_filter_params,
                rt,
            ),
        ];
        let pt_post = Self::build_pt_post_groups(device, pt_post_bgl, pt_filter_params, rt);
        let indirect_apply = device.create_bind_group(&BindGroupDescriptor {
            label: Some("indirect apply group"),
            layout: indirect_apply,
            entries: &[
                BindGroupEntry {
                    binding: 0,
                    resource: tex(&rt.pt_display),
                },
                BindGroupEntry {
                    binding: 1,
                    resource: tex(&rt.depth),
                },
                BindGroupEntry {
                    binding: 2,
                    resource: BindingResource::Sampler(linear),
                },
                BindGroupEntry {
                    binding: 3,
                    resource: tex(&rt.pt_display_pol_b),
                },
                BindGroupEntry {
                    binding: 4,
                    resource: tex(&rt.gbuffer2),
                },
            ],
        });
        // Стекло: список прозрачных — транзитный динамический оффсет (base).
        let glass =
            Self::build_glass_group(device, glass, instances_buffer, cull_buffer, &rt, linear);
        let scene_color_copy = device.create_bind_group(&BindGroupDescriptor {
            label: Some("scene color copy group"),
            layout: blit_layout,
            entries: &[
                BindGroupEntry {
                    binding: 0,
                    resource: tex(&rt.fogged),
                },
                BindGroupEntry {
                    binding: 1,
                    resource: BindingResource::Sampler(linear),
                },
            ],
        });
        let particles = Self::build_particles_group(
            device,
            particles_bgl,
            particle_buffer,
            particle_params,
            rt,
        );
        RtGroups {
            light_a,
            light_b,
            sky,
            gtao_main,
            gtao_denoise_a,
            gtao_denoise_b,
            sg_compute,
            ssr,
            gi_trace,
            gi_apply,
            cas,
            fog_scatter,
            fog_apply,
            taa_a,
            taa_b,
            composite_a,
            composite_b,
            blit,
            easu,
            rcas,
            shadow_march,
            shadow_taa_a,
            shadow_taa_b,
            shadow_blur_h,
            shadow_blur_v,
            ssr_fallback: ssr_fallback_group,
            pt_a,
            pt_b,
            pt_filter,
            pt_post,
            indirect_apply,
            glass,
            scene_color_copy,
            particles,
            bloom_down: bloom_down_groups,
            bloom_up: bloom_up_groups,
            exposure: exposure_groups,
            dof: dof_groups,
            flares: flares_groups,
            depth_pyramid_seed,
            depth_pyramid_down,
            decal,
        }
    }

    /// Группа gi_trace (фаза 5: выделена — пересоздаётся при росте
    /// GI-прокси буфера).
    /// Пара light-групп (паритет истории теней A/B) — общая сборка в
    /// build_groups и пересборка в ensure_probe_capacity (рост SH-буфера
    /// проб пересоздаёт буфер — группы биндят его целиком).
    #[allow(clippy::too_many_arguments)]
    fn build_light_pair(
        device: &Device,
        layout: &BindGroupLayout,
        rt: &RenderTargets,
        atlas: &TextureView,
        linear: &Sampler,
        comparison: &Sampler,
        point_atlas: &TextureView,
        probe_meta: &Buffer,
        probe_sh: &Buffer,
    ) -> (BindGroup, BindGroup) {
        #[allow(clippy::too_many_arguments)]
        fn entries<'a>(
            rt: &'a RenderTargets,
            atlas: &'a TextureView,
            linear: &'a Sampler,
            comparison: &'a Sampler,
            point_atlas: &'a TextureView,
            probe_meta: &'a Buffer,
            probe_sh: &'a Buffer,
            hist: &'a TextureView,
        ) -> Vec<BindGroupEntry<'a>> {
            vec![
                BindGroupEntry {
                    binding: 0,
                    resource: BindingResource::TextureView(&rt.gbuffer0),
                },
                BindGroupEntry {
                    binding: 1,
                    resource: BindingResource::TextureView(&rt.gbuffer1),
                },
                BindGroupEntry {
                    binding: 2,
                    resource: BindingResource::TextureView(&rt.gbuffer2),
                },
                BindGroupEntry {
                    binding: 3,
                    resource: BindingResource::TextureView(&rt.depth),
                },
                BindGroupEntry {
                    binding: 4,
                    resource: BindingResource::TextureView(atlas),
                },
                BindGroupEntry {
                    binding: 5,
                    resource: BindingResource::Sampler(linear),
                },
                BindGroupEntry {
                    binding: 6,
                    resource: BindingResource::TextureView(hist),
                },
                BindGroupEntry {
                    binding: 7,
                    resource: BindingResource::TextureView(&rt.ssao),
                },
                BindGroupEntry {
                    binding: 8,
                    resource: BindingResource::TextureView(point_atlas),
                },
                BindGroupEntry {
                    binding: 9,
                    resource: BindingResource::Sampler(comparison),
                },
                BindGroupEntry {
                    binding: 10,
                    resource: probe_meta.as_entire_binding(),
                },
                BindGroupEntry {
                    binding: 11,
                    resource: probe_sh.as_entire_binding(),
                },
            ]
        }
        let make = |hist: &TextureView, label: &str| {
            device.create_bind_group(&BindGroupDescriptor {
                label: Some(label),
                layout,
                entries: &entries(
                    rt, atlas, linear, comparison, point_atlas, probe_meta, probe_sh, hist,
                ),
            })
        };
        (
            make(&rt.shadow_hist_a, "light pass group (hist a)"),
            make(&rt.shadow_hist_b, "light pass group (hist b)"),
        )
    }

    fn build_gi_trace_group(
        device: &Device,
        layout: &BindGroupLayout,
        rt: &RenderTargets,
        gi_proxy: &Buffer,
        linear: &Sampler,
        probe_meta: &Buffer,
        probe_sh: &Buffer,
    ) -> BindGroup {
        device.create_bind_group(&BindGroupDescriptor {
            label: Some("gi trace group"),
            layout,
            entries: &[
                BindGroupEntry {
                    binding: 0,
                    resource: BindingResource::TextureView(&rt.reflect),
                },
                BindGroupEntry {
                    binding: 1,
                    resource: BindingResource::TextureView(&rt.depth),
                },
                BindGroupEntry {
                    binding: 2,
                    resource: BindingResource::TextureView(&rt.gbuffer1),
                },
                BindGroupEntry {
                    binding: 3,
                    resource: BindingResource::Sampler(linear),
                },
                BindGroupEntry {
                    binding: 4,
                    resource: BindingResource::TextureView(&rt.gi_hist),
                },
                BindGroupEntry {
                    binding: 9,
                    resource: BindingResource::Buffer(gi_proxy.as_entire_buffer_binding()),
                },
                // Запечённый объём световых проб (APV этап 1) — ветка
                // ProbeVolume сэмплит объём по world-позиции (см. probes.wgsl).
                BindGroupEntry {
                    binding: 10,
                    resource: probe_meta.as_entire_binding(),
                },
                BindGroupEntry {
                    binding: 11,
                    resource: probe_sh.as_entire_binding(),
                },
            ],
        })
    }

    /// Гарантирует вместимость палитры скиннинга (этап 13c). Палитру читает
    /// geometry group — при росте пересоздаётся только она.
    pub fn ensure_skin_capacity(&mut self, device: &Device, matrices: u64) {
        if matrices <= self.skin_palette_capacity {
            return;
        }
        // Округление до 64 матриц — пересоздание не на каждый новый персонаж.
        let capacity = (matrices + 63) & !63;
        log::info!(
            "палитра скиннинга: {} → {} матриц (рост сцены)",
            self.skin_palette_capacity,
            capacity
        );
        self.skin_palette_capacity = capacity;
        self.skin_palette_buffer = device.create_buffer(&BufferDescriptor {
            label: Some("skin palette"),
            size: capacity * 64,
            usage: BufferUsages::STORAGE | BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        self.geometry_group = Self::build_geometry_group(
            device,
            &self.bgl_geometry,
            &self.instances_buffer,
            &self.cull_buffer,
            &self.skin_palette_buffer,
        );
        self.geometry_sg_group = Self::build_geometry_sg_group(
            device,
            &self.bgl_geometry_sg,
            &self.instances_buffer,
            &self.cull_buffer,
            &self.skin_palette_buffer,
            &self.graph_params_buffer,
            &self.shadow_atlas_view,
            &self.linear_sampler,
            &self.sg_surface_params_buffer,
            &self.sg_material_params_buffer,
            &self.sg_env_view,
        );
    }

    /// Гарантирует вместимость буфера кастомных параметров (42a): рост
    /// сцены ИЛИ смена layout (размер блока) пересоздают буфер и
    /// geometry_sg_group — блоки другого размера в старом буфере
    /// бессмысленны. Содержимое перезаписывается загрузкой кадра.
    pub fn ensure_surface_params_capacity(
        &mut self,
        device: &Device,
        blocks: u64,
        block_bytes: u64,
    ) {
        let grew = Self::realloc_custom_params(
            &mut self.sg_surface_params_buffer,
            &mut self.sg_surface_params_blocks,
            &mut self.sg_surface_params_block_bytes,
            device,
            blocks,
            block_bytes,
        );
        if grew {
            self.rebuild_geometry_sg_group(device);
        }
    }

    /// Материальный набор (42b) — зеркально поверхностному.
    pub fn ensure_material_params_capacity(
        &mut self,
        device: &Device,
        blocks: u64,
        block_bytes: u64,
    ) {
        let grew = Self::realloc_custom_params(
            &mut self.sg_material_params_buffer,
            &mut self.sg_material_params_blocks,
            &mut self.sg_material_params_block_bytes,
            device,
            blocks,
            block_bytes,
        );
        if grew {
            self.rebuild_geometry_sg_group(device);
        }
    }

    /// Пересоздаёт буфер кастомных параметров при нехватке блоков или смене
    /// размера блока; true — буфер новый (группу надо пересобрать).
    fn realloc_custom_params(
        buffer: &mut Buffer,
        blocks: &mut u64,
        block_bytes: &mut u64,
        device: &Device,
        blocks_wanted: u64,
        bytes_wanted: u64,
    ) -> bool {
        let bytes_wanted = bytes_wanted.max(16);
        if blocks_wanted <= *blocks && bytes_wanted == *block_bytes {
            return false;
        }
        // Округление до 256 блоков — пересоздание не на каждый объект/layout.
        let capacity = (blocks_wanted + 255) & !255;
        log::info!(
            "буфер кастомных параметров: {}×{} Б → {}×{} Б",
            blocks,
            block_bytes,
            capacity,
            bytes_wanted
        );
        *blocks = capacity;
        *block_bytes = bytes_wanted;
        *buffer = device.create_buffer(&BufferDescriptor {
            label: Some("sg custom params"),
            size: capacity * bytes_wanted,
            usage: BufferUsages::STORAGE | BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        true
    }

    /// geometry_sg_group биндит оба буфера кастомных параметров (b9/b10) —
    /// пересборка при любом их пересоздании.
    fn rebuild_geometry_sg_group(&mut self, device: &Device) {
        self.geometry_sg_group = Self::build_geometry_sg_group(
            device,
            &self.bgl_geometry_sg,
            &self.instances_buffer,
            &self.cull_buffer,
            &self.skin_palette_buffer,
            &self.graph_params_buffer,
            &self.shadow_atlas_view,
            &self.linear_sampler,
            &self.sg_surface_params_buffer,
            &self.sg_material_params_buffer,
            &self.sg_env_view,
        );
    }

    /// Гарантирует вместимость буфера GI-прокси (BVH растёт со сценой).
    pub fn ensure_gi_proxy_capacity(&mut self, device: &Device, size: u64) {
        if size <= self.gi_proxy_capacity {
            return;
        }
        // Округление до 4 КБ — пересоздание не на каждый кадр.
        let capacity = (size + 4095) & !4095;
        log::info!(
            "GI-прокси буфер: {} → {} байт (рост сцены)",
            self.gi_proxy_capacity,
            capacity
        );
        self.gi_proxy_capacity = capacity;
        self.gi_proxy_buffer = device.create_buffer(&BufferDescriptor {
            label: Some("gi proxies"),
            size: capacity,
            usage: BufferUsages::STORAGE | BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        self.groups.gi_trace = Self::build_gi_trace_group(
            device,
            &self.bgl_gi_trace,
            &self.rt,
            &self.gi_proxy_buffer,
            &self.linear_sampler,
            &self.probe_meta_buffer,
            &self.probe_sh_buffer,
        );
        let (pt_a, pt_b) = Self::build_pt_groups(
            device,
            &self.bgl_pt,
            &self.pt_accum_a,
            &self.pt_accum_b,
            &self.pt_sq_a,
            &self.pt_sq_b,
            &self.pt_sample,
            &self.pt_filter_b,
            &self.rt,
            &self.gi_proxy_buffer,
        );
        self.groups.pt_a = pt_a;
        self.groups.pt_b = pt_b;
    }

    /// Гарантирует вместимость SH-буфера запечённых проб (APV этап 1):
    /// пересоздаёт буфер и пересобирает группы, биндящие его целиком
    /// (свет A/B + gi_trace). Содержимое перезаписывается заливкой кадра.
    pub fn ensure_probe_capacity(&mut self, device: &Device, size: u64) {
        if size <= self.probe_sh_capacity {
            return;
        }
        // Округление до 64 КБ — пересоздание не на каждый бейк.
        let capacity = (size + 65535) & !65535;
        log::info!(
            "SH-буфер проб: {} → {} байт (запекание объёма)",
            self.probe_sh_capacity,
            capacity
        );
        self.probe_sh_capacity = capacity;
        self.probe_sh_buffer = device.create_buffer(&BufferDescriptor {
            label: Some("probe sh"),
            size: capacity,
            usage: BufferUsages::STORAGE | BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        self.groups.gi_trace = Self::build_gi_trace_group(
            device,
            &self.bgl_gi_trace,
            &self.rt,
            &self.gi_proxy_buffer,
            &self.linear_sampler,
            &self.probe_meta_buffer,
            &self.probe_sh_buffer,
        );
        let (light_a, light_b) = Self::build_light_pair(
            device,
            &self.bgl_light,
            &self.rt,
            &self.shadow_atlas_view,
            &self.linear_sampler,
            &self.comparison_sampler,
            &self.point_shadow_atlas_view,
            &self.probe_meta_buffer,
            &self.probe_sh_buffer,
        );
        self.groups.light_a = light_a;
        self.groups.light_b = light_b;
    }

    /// Гарантирует вместимость cull-буфера и слотов теней (библиотека мешей
    /// растёт со сценой — кап снят). Пересоздаёт cull-буфер вместе с его
    /// группами; содержимое перезаписывается загрузкой текущего кадра.
    pub fn ensure_cull_capacity(&mut self, device: &Device, mesh_count: u64) {
        self.ensure_shadow_cull_capacity(device, mesh_count);
        if mesh_count <= self.cull_capacity {
            return;
        }
        // Округление до 8 слотов — пересоздание не на каждый новый меш.
        let capacity = (mesh_count + 7) & !7;
        log::info!(
            "cull-буфер: {} → {} слотов мешей (рост библиотеки)",
            self.cull_capacity,
            capacity
        );
        self.cull_capacity = capacity;
        self.cull_buffer = device.create_buffer(&BufferDescriptor {
            label: Some("cull buffer"),
            size: cull_buffer_size(capacity),
            usage: BufferUsages::STORAGE
                | BufferUsages::INDIRECT
                | BufferUsages::COPY_DST
                | BufferUsages::COPY_SRC,
            mapped_at_creation: false,
        });
        self.geometry_group = Self::build_geometry_group(
            device,
            &self.bgl_geometry,
            &self.instances_buffer,
            &self.cull_buffer,
            &self.skin_palette_buffer,
        );
        self.geometry_sg_group = Self::build_geometry_sg_group(
            device,
            &self.bgl_geometry_sg,
            &self.instances_buffer,
            &self.cull_buffer,
            &self.skin_palette_buffer,
            &self.graph_params_buffer,
            &self.shadow_atlas_view,
            &self.linear_sampler,
            &self.sg_surface_params_buffer,
            &self.sg_material_params_buffer,
            &self.sg_env_view,
        );
        self.cull_group = Self::build_cull_group(
            device,
            &self.bgl_cull_compute,
            &self.instances_buffer,
            &self.cull_buffer,
            &self.occl_params_buffer,
            &self.rt.depth_pyramid,
            &self.occl_counters,
            &self.occl_stats_buffer,
            &self.occl_flags,
        );
        // Стекло тоже биндит cull-буфер (список прозрачных) — пересборка
        // (включая SG-вариант со страницей параметров, SG8).
        self.groups.glass = Self::build_glass_group(
            device,
            &self.bgl_glass,
            &self.instances_buffer,
            &self.cull_buffer,
            &self.rt,
            &self.linear_sampler,
        );
        self.glass_sg_group = Self::build_glass_sg_group(
            device,
            &self.bgl_glass_sg,
            &self.instances_buffer,
            &self.cull_buffer,
            &self.rt,
            &self.linear_sampler,
            &self.graph_params_buffer,
        );
        self.shadow_mesh_ids = uniform_buffer(device, "shadow mesh ids", capacity * UNIFORM_SLOT_BYTES);
        self.shadow_vp_groups = self
            .shadow_vp_buffers
            .iter()
            .enumerate()
            .map(|(i, buffer)| {
                Self::build_shadow_vp_group(
                    device,
                    &self.bgl_shadow_vp,
                    buffer,
                    0,
                    &self.shadow_mesh_ids,
                    &self.shadow_cull_buffer,
                    &self.material_tex_view,
                    &self.material_sampler,
                    &self.shadow_time_buffer,
                    i,
                )
            })
            .collect();
    }

    /// Гарантирует вместимость shadow_cull-буфера (38c): библиотека мешей
    /// растёт — пересоздаёт буфер вместе с группой compute-куллера и группами
    /// shadow_vp (они биндят буфер списков). Содержимое перезаписывается кадром.
    pub fn ensure_shadow_cull_capacity(&mut self, device: &Device, mesh_count: u64) {
        if mesh_count <= self.shadow_cull_capacity {
            return;
        }
        // Округление до 8 слотов — синхронно с cull_capacity.
        let capacity = (mesh_count + 7) & !7;
        log::info!(
            "shadow_cull-буфер: {} → {} слотов мешей (рост библиотеки)",
            self.shadow_cull_capacity,
            capacity
        );
        self.shadow_cull_capacity = capacity;
        self.shadow_cull_buffer = device.create_buffer(&BufferDescriptor {
            label: Some("shadow cull buffer"),
            size: shadow_cull_buffer_size(capacity),
            usage: BufferUsages::STORAGE | BufferUsages::INDIRECT | BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        self.shadow_cull_group = Self::build_shadow_cull_group(
            device,
            &self.bgl_shadow_cull,
            &self.instances_buffer,
            &self.shadow_cull_buffer,
            &self.shadow_volume_vps,
        );
        self.shadow_vp_groups = self
            .shadow_vp_buffers
            .iter()
            .enumerate()
            .map(|(i, buffer)| {
                Self::build_shadow_vp_group(
                    device,
                    &self.bgl_shadow_vp,
                    buffer,
                    0,
                    &self.shadow_mesh_ids,
                    &self.shadow_cull_buffer,
                    &self.material_tex_view,
                    &self.material_sampler,
                    &self.shadow_time_buffer,
                    i,
                )
            })
            .collect();
        // Грани точечных (38d): буфер слотов растёт синхронно, группы граней
        // биндят оба буфера — пересборка.
        self.point_face_ids = uniform_buffer(
            device,
            "point face ids",
            POINT_FACE_TOTAL as u64 * capacity * UNIFORM_SLOT_BYTES,
        );
        self.point_face_vp_groups = (0..POINT_FACE_TOTAL)
            .map(|i| {
                Self::build_shadow_vp_group(
                    device,
                    &self.bgl_shadow_vp,
                    &self.point_face_vp_buffer,
                    (i as u64) * UNIFORM_SLOT_BYTES,
                    &self.point_face_ids,
                    &self.shadow_cull_buffer,
                    &self.material_tex_view,
                    &self.material_sampler,
                    &self.shadow_time_buffer,
                    i,
                )
            })
            .collect();
    }

    /// Число мешей текущего кадра — базы раскладки cull-буфера (вызывается
    /// загрузкой сцены до пассов; шейдер берёт то же значение из заголовка).
    pub fn set_frame_mesh_count(&mut self, mesh_count: usize) {
        self.frame_mesh_count = mesh_count as u64;
    }

    fn build_geometry_group(
        device: &Device,
        layout: &BindGroupLayout,
        instances: &Buffer,
        cull: &Buffer,
        skin_palette: &Buffer,
    ) -> BindGroup {
        device.create_bind_group(&BindGroupDescriptor {
            label: Some("geometry group"),
            layout,
            entries: &[
                BindGroupEntry {
                    binding: 0,
                    resource: instances.as_entire_binding(),
                },
                BindGroupEntry {
                    binding: 1,
                    resource: BindingResource::Buffer(BufferBinding {
                        buffer: cull,
                        offset: 0,
                        // Регион списка одного меша; смещение задаёт
                        // set_bind_group (динамический offset).
                        size: BufferSize::new(MAX_INSTANCES as u64 * 4),
                    }),
                },
                BindGroupEntry {
                    binding: 2,
                    resource: skin_palette.as_entire_binding(),
                },
            ],
        })
    }

    /// SG-вариант geometry-группы (SG8): + страница параметров (b3).
    #[allow(clippy::too_many_arguments)]
    fn build_geometry_sg_group(
        device: &Device,
        layout: &BindGroupLayout,
        instances: &Buffer,
        cull: &Buffer,
        skin_palette: &Buffer,
        params: &Buffer,
        shadow_atlas_view: &TextureView,
        linear: &Sampler,
        surface_params: &Buffer,
        material_params: &Buffer,
        sg_env_view: &TextureView,
    ) -> BindGroup {
        device.create_bind_group(&BindGroupDescriptor {
            label: Some("geometry sg group"),
            layout,
            entries: &[
                BindGroupEntry {
                    binding: 0,
                    resource: instances.as_entire_binding(),
                },
                BindGroupEntry {
                    binding: 1,
                    resource: BindingResource::Buffer(BufferBinding {
                        buffer: cull,
                        offset: 0,
                        size: BufferSize::new(MAX_INSTANCES as u64 * 4),
                    }),
                },
                BindGroupEntry {
                    binding: 2,
                    resource: skin_palette.as_entire_binding(),
                },
                BindGroupEntry {
                    binding: 3,
                    resource: BindingResource::Buffer(BufferBinding {
                        buffer: params,
                        offset: 0,
                        // Окно одной страницы; смещение задаёт set_bind_group.
                        size: BufferSize::new(SG_PARAMS_PAGE_BYTES),
                    }),
                },
                // Теневой атлас (SG12): кастомное освещение шейдер-графов.
                BindGroupEntry {
                    binding: 6,
                    resource: BindingResource::TextureView(shadow_atlas_view),
                },
                BindGroupEntry {
                    binding: 7,
                    resource: BindingResource::Sampler(linear),
                },
                // Кастомные параметры поверхностей (42a) и материала (42b):
                // блоки по инстансам.
                BindGroupEntry {
                    binding: 9,
                    resource: surface_params.as_entire_binding(),
                },
                BindGroupEntry {
                    binding: 10,
                    resource: material_params.as_entire_binding(),
                },
                // Equirect-окружения (SG26f): массив слоёв, сэмпл
                // направлением (sg_env_sample в инжектируемых декларациях).
                BindGroupEntry {
                    binding: 8,
                    resource: BindingResource::TextureView(sg_env_view),
                },
            ],
        })
    }

    /// SG-вариант glass-группы (SG8): + страница параметров (b5).
    fn build_glass_sg_group(
        device: &Device,
        layout: &BindGroupLayout,
        instances: &Buffer,
        cull: &Buffer,
        rt: &RenderTargets,
        linear: &Sampler,
        params: &Buffer,
    ) -> BindGroup {
        device.create_bind_group(&BindGroupDescriptor {
            label: Some("glass sg group"),
            layout,
            entries: &[
                BindGroupEntry {
                    binding: 0,
                    resource: instances.as_entire_binding(),
                },
                BindGroupEntry {
                    binding: 1,
                    resource: BindingResource::Buffer(BufferBinding {
                        buffer: cull,
                        offset: 0,
                        size: BufferSize::new(MAX_INSTANCES as u64 * 4),
                    }),
                },
                BindGroupEntry {
                    binding: 2,
                    resource: BindingResource::TextureView(&rt.scene_color),
                },
                BindGroupEntry {
                    binding: 3,
                    resource: BindingResource::TextureView(&rt.depth),
                },
                BindGroupEntry {
                    binding: 4,
                    resource: BindingResource::Sampler(linear),
                },
                BindGroupEntry {
                    binding: 5,
                    resource: BindingResource::Buffer(BufferBinding {
                        buffer: params,
                        offset: 0,
                        size: BufferSize::new(SG_PARAMS_PAGE_BYTES),
                    }),
                },
            ],
        })
    }

    /// Группа cs_cull: инстансы + cull-буфер + окклюзионный набор (параметры,
    /// пирамида глубины кадра N−1, счётчики гистерезиса, слово статистики).
    /// Пирамиду биндит весь вью (все mip'ы) — шейдер выбирает уровень
    /// textureLoad'ом, как GTAO.
    fn build_cull_group(
        device: &Device,
        layout: &BindGroupLayout,
        instances: &Buffer,
        cull: &Buffer,
        occl_params: &Buffer,
        hi_z: &TextureView,
        occl_counters: &Buffer,
        occl_stats: &Buffer,
        occl_flags: &Buffer,
    ) -> BindGroup {
        device.create_bind_group(&BindGroupDescriptor {
            label: Some("cull group"),
            layout,
            entries: &[
                BindGroupEntry {
                    binding: 0,
                    resource: instances.as_entire_binding(),
                },
                BindGroupEntry {
                    binding: 1,
                    resource: cull.as_entire_binding(),
                },
                BindGroupEntry {
                    binding: 2,
                    resource: occl_params.as_entire_binding(),
                },
                BindGroupEntry {
                    binding: 3,
                    resource: BindingResource::TextureView(hi_z),
                },
                BindGroupEntry {
                    binding: 4,
                    resource: occl_counters.as_entire_binding(),
                },
                BindGroupEntry {
                    binding: 5,
                    resource: occl_stats.as_entire_binding(),
                },
                BindGroupEntry {
                    binding: 6,
                    resource: occl_flags.as_entire_binding(),
                },
            ],
        })
    }

    fn build_frame_group(
        device: &Device,
        layout: &BindGroupLayout,
        frame: &Buffer,
        lights: &Buffer,
        cluster: &Buffer,
        material_tex_view: &TextureView,
        material_sampler: &Sampler,
        post_params: &Buffer,
        material_data_tex_view: &TextureView,
        material_sampler_clamp: &Sampler,
    ) -> BindGroup {
        device.create_bind_group(&BindGroupDescriptor {
            label: Some("frame group"),
            layout,
            entries: &[
                BindGroupEntry {
                    binding: 0,
                    resource: frame.as_entire_binding(),
                },
                BindGroupEntry {
                    binding: 1,
                    resource: lights.as_entire_binding(),
                },
                BindGroupEntry {
                    binding: 2,
                    resource: cluster.as_entire_binding(),
                },
                BindGroupEntry {
                    binding: 3,
                    resource: BindingResource::TextureView(material_tex_view),
                },
                BindGroupEntry {
                    binding: 4,
                    resource: BindingResource::Sampler(material_sampler),
                },
                BindGroupEntry {
                    binding: 5,
                    resource: post_params.as_entire_binding(),
                },
                BindGroupEntry {
                    binding: 6,
                    resource: BindingResource::TextureView(material_data_tex_view),
                },
                BindGroupEntry {
                    binding: 7,
                    resource: BindingResource::Sampler(material_sampler_clamp),
                },
            ],
        })
    }

    fn build_glass_group(
        device: &Device,
        layout: &BindGroupLayout,
        instances: &Buffer,
        cull: &Buffer,
        rt: &RenderTargets,
        linear: &Sampler,
    ) -> BindGroup {
        device.create_bind_group(&BindGroupDescriptor {
            label: Some("glass group"),
            layout,
            entries: &[
                BindGroupEntry {
                    binding: 0,
                    resource: instances.as_entire_binding(),
                },
                BindGroupEntry {
                    binding: 1,
                    resource: BindingResource::Buffer(BufferBinding {
                        buffer: cull,
                        offset: 0,
                        // Регион списка одного меша; смещение задаёт
                        // set_bind_group (динамический offset).
                        size: BufferSize::new(MAX_INSTANCES as u64 * 4),
                    }),
                },
                BindGroupEntry {
                    binding: 2,
                    resource: BindingResource::TextureView(&rt.scene_color),
                },
                BindGroupEntry {
                    binding: 3,
                    resource: BindingResource::TextureView(&rt.depth),
                },
                BindGroupEntry {
                    binding: 4,
                    resource: BindingResource::Sampler(linear),
                },
            ],
        })
    }

    /// Группа пасса частиц (этап 17): весь буфер записей + uniform системы
    /// (динамический offset = слот 256 Б) + глубина кадра (depth-fade).
    #[allow(clippy::too_many_arguments)]
    fn build_particles_group(
        device: &Device,
        layout: &BindGroupLayout,
        particle_buffer: &Buffer,
        params_buffer: &Buffer,
        rt: &RenderTargets,
    ) -> BindGroup {
        device.create_bind_group(&BindGroupDescriptor {
            label: Some("particles group"),
            layout,
            entries: &[
                BindGroupEntry {
                    binding: 0,
                    resource: particle_buffer.as_entire_binding(),
                },
                BindGroupEntry {
                    binding: 1,
                    resource: BindingResource::Buffer(BufferBinding {
                        buffer: params_buffer,
                        offset: 0,
                        // Динамический offset выбирает слот системы (256 Б);
                        // записи адресует instance_index (диапазон дро).
                        size: BufferSize::new(16),
                    }),
                },
                BindGroupEntry {
                    binding: 2,
                    resource: BindingResource::TextureView(&rt.depth),
                },
            ],
        })
    }

    fn build_shadow_vp_group(
        device: &Device,
        layout: &BindGroupLayout,
        vp: &Buffer,
        vp_offset: u64,
        shadow_mesh_ids: &Buffer,
        shadow_cull: &Buffer,
        material_view: &TextureView,
        material_sampler: &Sampler,
        shadow_time: &Buffer,
        index: usize,
    ) -> BindGroup {
        device.create_bind_group(&BindGroupDescriptor {
            label: Some(&format!("cascade vp group {index}")),
            layout,
            entries: &[
                // VP: под-диапазон буфера (грани точечных живут в одном
                // буфере слотами по 256 Б; каскады — offset 0). size None —
                // до конца буфера: шейдер читает первые 64 Б, а малый
                // явный размер range не доходил до шейдера (смок теней).
                BindGroupEntry {
                    binding: 0,
                    resource: BindingResource::Buffer(BufferBinding {
                        buffer: vp,
                        offset: vp_offset,
                        size: None,
                    }),
                },
                BindGroupEntry {
                    binding: 1,
                    resource: BindingResource::Buffer(BufferBinding {
                        buffer: shadow_mesh_ids,
                        offset: 0,
                        size: BufferSize::new(32),
                    }),
                },
                // Список кастеров (объём, меш): vs_shadow берёт инстанс
                // косвенно (динамический offset задаёт теневой пасс).
                BindGroupEntry {
                    binding: 2,
                    resource: BindingResource::Buffer(BufferBinding {
                        buffer: shadow_cull,
                        offset: 0,
                        size: BufferSize::new(SHADOW_LIST_CAP * 4),
                    }),
                },
                // Альбедо-массив + сэмплер (срез альфы, fs_shadow).
                BindGroupEntry {
                    binding: 3,
                    resource: BindingResource::TextureView(material_view),
                },
                BindGroupEntry {
                    binding: 4,
                    resource: BindingResource::Sampler(material_sampler),
                },
                // Время кадра (dither среза альфы, fs_shadow).
                BindGroupEntry {
                    binding: 5,
                    resource: shadow_time.as_entire_binding(),
                },
            ],
        })
    }

    /// Группа compute-куллера кастеров (38c).
    fn build_shadow_cull_group(
        device: &Device,
        layout: &BindGroupLayout,
        instances: &Buffer,
        shadow_cull: &Buffer,
        volume_vps: &Buffer,
    ) -> BindGroup {
        device.create_bind_group(&BindGroupDescriptor {
            label: Some("shadow cull group"),
            layout,
            entries: &[
                BindGroupEntry {
                    binding: 0,
                    resource: instances.as_entire_binding(),
                },
                BindGroupEntry {
                    binding: 1,
                    resource: shadow_cull.as_entire_binding(),
                },
                BindGroupEntry {
                    binding: 2,
                    resource: volume_vps.as_entire_binding(),
                },
            ],
        })
    }

    /// Группы денойза à-trous по паритету (σ-вес читает accum/sq ТОГО ЖЕ
    /// паритета, что и resolve): [iter0 sample→a(шаг 1), iter1 a→b(2),
    /// iter2 b→a(4), iter3 a→b(8), identity sample→b].
    #[allow(clippy::too_many_arguments)]
    fn build_pt_filter_groups(
        device: &Device,
        layout: &BindGroupLayout,
        pt_sample: &Buffer,
        hist_mean: &Buffer,
        hist_sq: &Buffer,
        filter_a: &Buffer,
        filter_b: &Buffer,
        params: &Buffer,
        rt: &RenderTargets,
    ) -> [BindGroup; 5] {
        let make = |label: &str, input: &Buffer, out: &Buffer, slot: usize| {
            device.create_bind_group(&BindGroupDescriptor {
                label: Some(label),
                layout,
                entries: &[
                    BindGroupEntry {
                        binding: 15,
                        resource: input.as_entire_binding(),
                    },
                    BindGroupEntry {
                        binding: 16,
                        resource: out.as_entire_binding(),
                    },
                    BindGroupEntry {
                        binding: 17,
                        resource: BindingResource::TextureView(&rt.depth),
                    },
                    BindGroupEntry {
                        binding: 18,
                        resource: BindingResource::TextureView(&rt.gbuffer0),
                    },
                    BindGroupEntry {
                        binding: 19,
                        resource: BindingResource::TextureView(&rt.gbuffer1),
                    },
                    BindGroupEntry {
                        binding: 20,
                        resource: BindingResource::Buffer(BufferBinding {
                            buffer: params,
                            offset: (slot as u64) * UNIFORM_SLOT_BYTES,
                            size: BufferSize::new(16),
                        }),
                    },
                    BindGroupEntry {
                        binding: 21,
                        resource: hist_sq.as_entire_binding(),
                    },
                    BindGroupEntry {
                        binding: 22,
                        resource: hist_mean.as_entire_binding(),
                    },
                    // Material-маска (id-хэши объектов): id edge-stop денойза.
                    BindGroupEntry {
                        binding: 29,
                        resource: BindingResource::TextureView(&rt.mask),
                    },
                ],
            })
        };
        [
            make("pt filter i0 (sample→a, шаг 1)", pt_sample, filter_a, 0),
            make("pt filter i1 (a→b, шаг 2)", filter_a, filter_b, 1),
            make("pt filter i2 (b→a, шаг 4)", filter_b, filter_a, 2),
            make("pt filter i3 (a→b, шаг 8)", filter_a, filter_b, 3),
            make("pt filter identity (sample→b)", pt_sample, filter_b, 4),
        ]
    }

    /// Группы пост-полировки накопителя: [pol0: pt_display→pol_a (шаг 4),
    /// pol1: pol_a→pol_b (шаг 8)].
    fn build_pt_post_groups(
        device: &Device,
        layout: &BindGroupLayout,
        params: &Buffer,
        rt: &RenderTargets,
    ) -> [BindGroup; 2] {
        let make = |label: &str, input: &TextureView, out: &TextureView, slot: usize| {
            device.create_bind_group(&BindGroupDescriptor {
                label: Some(label),
                layout,
                entries: &[
                    BindGroupEntry {
                        binding: 23,
                        resource: BindingResource::TextureView(input),
                    },
                    BindGroupEntry {
                        binding: 24,
                        resource: BindingResource::TextureView(out),
                    },
                    BindGroupEntry {
                        binding: 25,
                        resource: BindingResource::TextureView(&rt.depth),
                    },
                    BindGroupEntry {
                        binding: 26,
                        resource: BindingResource::TextureView(&rt.gbuffer0),
                    },
                    BindGroupEntry {
                        binding: 27,
                        resource: BindingResource::TextureView(&rt.gbuffer1),
                    },
                    BindGroupEntry {
                        binding: 28,
                        resource: BindingResource::Buffer(BufferBinding {
                            buffer: params,
                            offset: (slot as u64) * UNIFORM_SLOT_BYTES,
                            size: BufferSize::new(16),
                        }),
                    },
                ],
            })
        };
        [
            make(
                "pt post 0 (display→pol_a, шаг 4)",
                &rt.pt_display,
                &rt.pt_display_pol_a,
                5,
            ),
            make(
                "pt post 1 (pol_a→pol_b, шаг 8)",
                &rt.pt_display_pol_a,
                &rt.pt_display_pol_b,
                6,
            ),
        ]
    }

    /// Группы path tracer'а по паритету (пересоздаются при росте прокси-
    /// буфера и ресайзе). Возвращает (история A, история B). Единственное
    /// место сборки PT-биндингов — раскладка bgl_pt и shaders/pathtrace.wgsl.
    #[allow(clippy::too_many_arguments)]
    fn build_pt_groups(
        device: &Device,
        layout: &BindGroupLayout,
        pt_accum_a: &Buffer,
        pt_accum_b: &Buffer,
        pt_sq_a: &Buffer,
        pt_sq_b: &Buffer,
        pt_sample: &Buffer,
        pt_filter_b: &Buffer,
        rt: &RenderTargets,
        gi_proxy: &Buffer,
    ) -> (BindGroup, BindGroup) {
        let make = |label: &str, hist: &Buffer, out: &Buffer, sq_in: &Buffer, sq_out: &Buffer| {
            device.create_bind_group(&BindGroupDescriptor {
                label: Some(label),
                layout,
                entries: &[
                    BindGroupEntry {
                        binding: 0,
                        resource: hist.as_entire_binding(),
                    },
                    BindGroupEntry {
                        binding: 2,
                        resource: BindingResource::TextureView(&rt.pt_display),
                    },
                    BindGroupEntry {
                        binding: 9,
                        resource: gi_proxy.as_entire_binding(),
                    },
                    BindGroupEntry {
                        binding: 3,
                        resource: BindingResource::TextureView(&rt.depth),
                    },
                    BindGroupEntry {
                        binding: 4,
                        resource: BindingResource::TextureView(&rt.gbuffer0),
                    },
                    BindGroupEntry {
                        binding: 5,
                        resource: BindingResource::TextureView(&rt.gbuffer1),
                    },
                    BindGroupEntry {
                        binding: 6,
                        resource: pt_sample.as_entire_binding(),
                    },
                    BindGroupEntry {
                        binding: 7,
                        resource: BindingResource::TextureView(&rt.velocity),
                    },
                    BindGroupEntry {
                        binding: 10,
                        resource: out.as_entire_binding(),
                    },
                    BindGroupEntry {
                        binding: 11,
                        resource: BindingResource::TextureView(&rt.pt_depth_hist),
                    },
                    BindGroupEntry {
                        binding: 12,
                        resource: sq_in.as_entire_binding(),
                    },
                    BindGroupEntry {
                        binding: 13,
                        resource: sq_out.as_entire_binding(),
                    },
                    // Денойзнутый сэмпл (выход cs_filter, всегда filter_b).
                    BindGroupEntry {
                        binding: 14,
                        resource: pt_filter_b.as_entire_binding(),
                    },
                    // Материальная маска: id-хэш текущего пикселя (валидация
                    // cs_resolve) и прошлого (pt_id_hist).
                    BindGroupEntry {
                        binding: 29,
                        resource: BindingResource::TextureView(&rt.mask),
                    },
                    BindGroupEntry {
                        binding: 30,
                        resource: BindingResource::TextureView(&rt.pt_id_hist),
                    },
                ],
            })
        };
        (
            make(
                "pathtrace group (hist a → out b)",
                pt_accum_a,
                pt_accum_b,
                pt_sq_a,
                pt_sq_b,
            ),
            make(
                "pathtrace group (hist b → out a)",
                pt_accum_b,
                pt_accum_a,
                pt_sq_b,
                pt_sq_a,
            ),
        )
    }

    /// Пересоздаёт таргеты, если размеры кадров изменились.
    /// Ресайз внутренних таргетов. Возвращает true, если RenderTargets
    /// пересозданы — пирамида глубины новая (неинициализированная), и кадр
    /// после ресайза окклюзионный тест cs_cull пропускает (gate на стороне
    /// stage: `pyramid_valid`).
    pub fn ensure_size(&mut self, device: &Device, internal: (u32, u32), full: (u32, u32)) -> bool {
        if self.rt.size != internal || self.rt.full_size != full {
            self.rt = RenderTargets::new(device, self.target_format, internal, full);
            self.rebuild_post_groups(device);
            // Пирамида глубины пересоздана — кулл-группа биндит её вью.
            self.cull_group = Self::build_cull_group(
                device,
                &self.bgl_cull_compute,
                &self.instances_buffer,
                &self.cull_buffer,
                &self.occl_params_buffer,
                &self.rt.depth_pyramid,
                &self.occl_counters,
                &self.occl_stats_buffer,
                &self.occl_flags,
            );
            // Маска выделения переехала с rt — группа сэмплит новый вид.
            self.outline_mask_group = device.create_bind_group(&BindGroupDescriptor {
                label: Some("outline mask"),
                layout: &self.bgl_outline_edge,
                entries: &[BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(&self.rt.selection_mask),
                }],
            });
            let (vol, view, grid) = fog_volume(device, internal);
            self.fog_volume = vol;
            self.fog_volume_view = view;
            self.fog_grid = grid;
            // Накопители PT следуют размеру внутреннего кадра (сброс при
            // ресайзе допустим: счётчики обнулятся вместе с буферами).
            for (label, slot) in [
                ("pt accumulation a", &mut self.pt_accum_a),
                ("pt accumulation b", &mut self.pt_accum_b),
                ("pt second moment a", &mut self.pt_sq_a),
                ("pt second moment b", &mut self.pt_sq_b),
                ("pt sample", &mut self.pt_sample),
                ("pt filter a", &mut self.pt_filter_a),
                ("pt filter b", &mut self.pt_filter_b),
            ] {
                *slot = device.create_buffer(&BufferDescriptor {
                    label: Some(label),
                    size: pt_accum_size(internal),
                    usage: BufferUsages::STORAGE,
                    mapped_at_creation: false,
                });
            }
            self.groups = Self::build_rt_groups(
                device,
                &self.rt,
                &self.graph_params_buffer,
                &self.shadow_atlas_view,
                &self.point_shadow_atlas_view,
                &self.fog_volume_view,
                &self.gi_proxy_buffer,
                &self.probe_meta_buffer,
                &self.probe_sh_buffer,
                &self.ssr_miss_buffer,
                &self.pt_accum_a,
                &self.pt_accum_b,
                &self.pt_sq_a,
                &self.pt_sq_b,
                &self.pt_sample,
                &self.pt_filter_a,
                &self.pt_filter_b,
                &self.pt_filter_params,
                &self.instances_buffer,
                &self.cull_buffer,
                &self.particle_buffer,
                &self.particle_params_buffer,
                &self.exposure_buffer,
                &self.fog_volumes_buffer,
                &self.fog_params_buffer,
                &self.decal_storage,
                &self.sky_env_view,
                &self.fog_noise_view,
                &self.fog_heightmap_view,
                RtLayouts {
                    light: &self.bgl_light,
                    sky: &self.bgl_sky,
                    composite: &self.bgl_composite,
                    blit: &self.bgl_blit,
                    gtao_main: &self.bgl_gtao_main,
                    gtao_denoise: &self.bgl_gtao_denoise,
                    sg_compute: &self.bgl_sg_compute,
                    taa: &self.bgl_taa,
                    fog_scatter: &self.bgl_fog_scatter,
                    fog_apply: &self.bgl_fog_apply,
                    ssr: &self.bgl_ssr,
                    gi_trace: &self.bgl_gi_trace,
                    gi_apply: &self.bgl_gi_apply,
                    cas: &self.bgl_cas,
                    easu: &self.bgl_easu,
                    rcas: &self.bgl_rcas,
                    march: &self.bgl_shadow_march,
                    shadow_taa: &self.bgl_shadow_taa,
                    shadow_blur: &self.bgl_shadow_blur,
                    ssr_fallback: &self.bgl_ssr_fallback,
                    pt: &self.bgl_pt,
                    pt_filter: &self.bgl_pt_filter,
                    pt_post: &self.bgl_pt_post,
                    indirect_apply: &self.bgl_indirect_apply,
                    glass: &self.bgl_glass,
                    particles: &self.bgl_particles,
                    bloom: &self.bgl_bloom,
                    exposure: &self.bgl_exposure,
                    dof: &self.bgl_dof,
                    flares: &self.bgl_flares,
                    depth_pyramid_seed: &self.bgl_depth_pyramid_seed,
                    depth_pyramid_down: &self.bgl_depth_pyramid_down,
                    decal: &self.bgl_decal,
                },
                (&self.linear_sampler, &self.comparison_sampler, &self.material_sampler_clamp),
            );
            true
        } else {
            false
        }
    }

    pub fn frame_group(&self) -> &BindGroup {
        &self.frame_group
    }

    /// Frame-группа с compute-видимостью (fog scatter, куллинг).
    pub fn frame_group_compute(&self) -> &BindGroup {
        &self.frame_group_compute
    }

    /// Геометрия кадра: storage-инстансы + cull-буфер (фаза 5).
    /// Второй элемент — динамический offset на список видимых этого меша.
    /// Группа одна на все меши (регион выбирает offset).
    /// Группа геометрии + динамический offset списка (меш, уровень) (49d).
    pub fn geometry(&self, mesh_index: usize, lod: usize) -> (&BindGroup, u32) {
        let offset = (cull_list_base(self.frame_mesh_count)
            + cull_list_slot(mesh_index as u64, lod as u64))
            * 4;
        (&self.geometry_group, offset as u32)
    }

    /// SG-вариант geometry-группы (SG8): draw'ы surface-вариантов.
    pub fn geometry_sg(&self) -> &BindGroup {
        &self.geometry_sg_group
    }

    /// SG-вариант glass-группы (SG8): draw'ы glass-вариантов.
    pub fn glass_sg(&self) -> &BindGroup {
        &self.glass_sg_group
    }

    /// Буфер страниц параметров графов (SG8) — stage заливает каждый кадр.
    pub fn graph_params_buffer(&self) -> &Buffer {
        &self.graph_params_buffer
    }

    /// Группы пост-графов (SG4): 0/1/2 — вход light_buffer/post_a/post_b.
    /// Глубина и альбедо-массив общие.
    fn build_post_groups(
        device: &Device,
        rt: &RenderTargets,
        bgl: &BindGroupLayout,
        material_view: &TextureView,
        data_view: &TextureView,
        sampler: &Sampler,
        params: &Buffer,
    ) -> [BindGroup; 4] {
        // 0 = taa_b (чётный кадр — выход TAA композита), 1 = taa_a
        // (нечётный), 2 = post_a, 3 = post_b (ping-pong цепочки). b4 —
        // страницы параметров (SG8), offset выбирает draw пост-цепочки;
        // b3/b5 — цветной и линейный массивы (ParamTexture по знаку слоя).
        [&rt.taa_b, &rt.taa_a, &rt.post_a, &rt.post_b].map(|src| {
            device.create_bind_group(&BindGroupDescriptor {
                label: Some("sg post group"),
                layout: bgl,
                entries: &[
                    BindGroupEntry {
                        binding: 0,
                        resource: BindingResource::TextureView(src),
                    },
                    BindGroupEntry {
                        binding: 1,
                        resource: BindingResource::TextureView(&rt.depth),
                    },
                    BindGroupEntry {
                        binding: 2,
                        resource: BindingResource::Sampler(sampler),
                    },
                    BindGroupEntry {
                        binding: 3,
                        resource: BindingResource::TextureView(material_view),
                    },
                    BindGroupEntry {
                        binding: 4,
                        resource: BindingResource::Buffer(BufferBinding {
                            buffer: params,
                            offset: 0,
                            size: BufferSize::new(SG_PARAMS_PAGE_BYTES),
                        }),
                    },
                    BindGroupEntry {
                        binding: 5,
                        resource: BindingResource::TextureView(data_view),
                    },
                ],
            })
        })
    }

    fn rebuild_post_groups(&mut self, device: &Device) {
        self.post_groups = Self::build_post_groups(
            device,
            &self.rt,
            &self.bgl_sg_post,
            &self.material_tex_view,
            &self.material_data_tex_view,
            &self.linear_sampler,
            &self.graph_params_buffer,
        );
        self.post_blit_group = device.create_bind_group(&BindGroupDescriptor {
            label: Some("sg post blit"),
            layout: &self.bgl_blit,
            entries: &[
                BindGroupEntry {
                    binding: 0,
                    resource: BindingResource::TextureView(&self.rt.post_a),
                },
                BindGroupEntry {
                    binding: 1,
                    resource: BindingResource::Sampler(&self.linear_sampler),
                },
            ],
        });
    }

    /// Входная группа пост-пасса: 0 = taa_b (чётный кадр), 1 = taa_a
    /// (нечётный), 2 = post_a, 3 = post_b.
    pub fn post_group(&self, idx: usize) -> &BindGroup {
        &self.post_groups[idx]
    }

    /// Группа readback-блита (источник post_a).
    pub fn post_blit_group(&self) -> &BindGroup {
        &self.post_blit_group
    }

    /// Компиляция surface-вариантов (SG2): новые (uid, hash) собираются,
    /// изменившиеся — пересобираются. Ошибка кодогенерации/валидации не
    /// роняет кадр: вариант помечается error, gbuffer-пасс рисует его
    /// инстансы дефолтным пайплайном.
    /// Графы кадра: (uid, статические значения, граф) — SG11b: у одного
    /// uid может быть несколько вариантов (по наборам статов).
    /// `fns` (SG19): тела функций .gsf для эмиссии вызовов.
    /// `custom` (42a): layout кастомных параметров — смещения ноды
    /// «Параметры поверхности».
    pub fn ensure_surface_variants(
        &mut self,
        device: &Device,
        frames: &[&SgFrameGraph],
        fns: &[SgFnGraph],
        custom: &crate::shader_graph::SgCustomParams,
    ) {
        let fn_source = FrameFnSource(fns);
        for fg in frames {
            // Ключ варианта — (uid, стат-хэш). Рукописный код (SG16): хэш
            // текста файла — правка .wgsl сама перекомпилирует вариант.
            let (static_key, hash) = match &fg.code {
                Some(code) => (0, fnv1a(code.as_ref())),
                None => {
                    let sk = crate::shader_graph::ShaderGraph::static_hash_of(&fg.statics);
                    // Хэш layout'а кастомных параметров (42a/42b) — в ХЭШ
                    // варианта (смена layout = перекомпиляция), не в ключ
                    // регистрации: инстанс ищет вариант по чистому стат-ключу.
                    let h = fnv1a(&fg.graph.structure_key_with(&fg.statics, &fn_source))
                        ^ custom.layout_hash();
                    (sk, h)
                }
            };
            let cache_key = (fg.uid, static_key);
            if self.variant_hashes.get(&cache_key) == Some(&hash) {
                continue;
            }
            let variant = match &fg.code {
                Some(code) => self.compile_raw_variant(device, fg.uid, fg.graph.kind, code),
                None => self.compile_surface_variant(
                    device,
                    fg.uid,
                    &fg.graph,
                    &fg.statics,
                    &fn_source,
                    custom,
                ),
            };
            match self
                .surface_variants
                .iter()
                .position(|v| v.uid == fg.uid && v.static_key == static_key)
            {
                Some(i) => self.surface_variants[i] = variant,
                None => self.surface_variants.push(variant),
            }
            self.variant_hashes.insert(cache_key, hash);
        }
    }

    /// Универсальный пасс (SG21c): собрать/обновить рантайм свободного
    /// light-графа. Любая несостыковка (кодоген, реестр, покрытие группы 0,
    /// компиляция) откатывает на встроенный deferred light с ошибкой в
    /// логе — тихо подменять биндинги нельзя.
    pub fn ensure_free_light(
        &mut self,
        device: &Device,
        queue: &Queue,
        free: Option<&crate::snapshot::FreeGraphSnapshot>,
        library: &crate::textures::TextureLibrary,
        data_library: &crate::textures::TextureLibrary,
    ) {
        let Some(free) = free else {
            self.sg_free_light = None;
            return;
        };
        // П.3d: MRT-граф (несколько пинов FreeOutput) — пасс рендерит одну
        // цель (LightBuffer с аддитивным блендингом); мульти-выход не
        // выражается — честный откат на встроенный light.
        let outs = crate::sg_runtime::free_output_count(&free.graph);
        if outs > 1 {
            log::error!(
                "free light: MRT-граф ({outs} выходов @location) — пасс пишет одну цель (LightBuffer)"
            );
            self.sg_free_light = None;
            return;
        }
        // Шейдер пасса — кодоген графа (+ тела его функций).
        let src = match free_source(&free.graph, &free.fns) {
            Ok(src) => src,
            Err(reason) => {
                log::error!("free light: кодоген не сошёлся: {reason}");
                self.sg_free_light = None;
                return;
            }
        };
        let hash = crate::hash::fnv1a(src.as_bytes());
        // Хэш значений собственных буферов (SG21d) + назначений текстур:
        // смена = upload/пересборка бинд-групп без перекомпиляции.
        let values_hash = {
            let mut t = String::new();
            for r in &free.graph.resources {
                for v in &r.values {
                    t.push_str(&format!("{}:{:x}\n", r.name, v.to_bits()));
                }
                if !r.texture.is_empty() {
                    t.push_str(&format!("{}tex={}\n", r.name, r.texture));
                }
            }
            crate::hash::fnv1a(t.as_bytes())
        };
        if self.sg_free_light_size == self.rt.size
            && self
                .sg_free_light
                .as_ref()
                .is_some_and(|p| p.hash == hash && p.values_hash == values_hash)
        {
            return;
        }
        // Реестр: каждый ресурс — на слот движка.
        let resolved = match crate::sg_runtime::resolve_resources(&free.graph.resources) {
            Ok(r) => r,
            Err(reason) => {
                log::error!("free light: {reason}");
                self.sg_free_light = None;
                return;
            }
        };
        // fullscreen_draw биндит ровно группу 0 (frame) и группу 1.
        let max_group = free
            .graph
            .resources
            .iter()
            .map(|r| r.group)
            .max()
            .unwrap_or(0);
        if max_group > 1 {
            log::error!("free light: группы до {max_group} — фуллскрин-хелпер биндит 0 и 1");
            self.sg_free_light = None;
            return;
        }
        // chain_out — цель compute-записи (SG21d), фрагменту не биндится.
        if resolved
            .iter()
            .any(|r| r.source == crate::sg_runtime::SgResourceSource::SgChainOut)
        {
            log::error!("free light: chain_out — ресурс compute-графа, не фрагментного");
            self.sg_free_light = None;
            return;
        }
        // Пользовательская storage-запись (1b) — только compute: фрагментному
        // пассу цель записи не подставляется.
        if resolved
            .iter()
            .any(|r| r.source == crate::sg_runtime::SgResourceSource::UserStorageTexture)
        {
            log::error!("free light: пользовательская storage-цель записи — только compute-графам");
            self.sg_free_light = None;
            return;
        }
        // Группа 0 таблицы обязана покрываться слотами bgl_frame (паритет
        // SG21a): бинд-группа 0 — движковая frame_group.
        for r in resolved.iter().filter(|r| r.resource.group == 0) {
            let covered = bgl_specs::bgl_frame_entries()
                .iter()
                .find(|e| e.binding == r.resource.binding)
                .is_some_and(|e| Self::frame_slot_accepts(e, r.resource.class));
            if !covered {
                log::error!(
                    "free light: группа 0 @{} ({:?}) не покрывается bgl_frame",
                    r.resource.binding,
                    r.resource.name
                );
                self.sg_free_light = None;
                return;
            }
        }
        // Граф-собственные буферы (SG21d): пасс владеет, наполняет values.
        let owned: Vec<(String, Buffer)> = resolved
            .iter()
            .filter(|r| r.source == crate::sg_runtime::SgResourceSource::GraphOwned)
            .map(|r| {
                (
                    r.resource.name.clone(),
                    device.create_buffer(&BufferDescriptor {
                        label: Some(&format!("sg owned {}", r.resource.name)),
                        size: r.resource.min_size.max(4),
                        usage: Self::owned_buffer_usage(r.resource.class),
                        mapped_at_creation: false,
                    }),
                )
            })
            .collect();
        // Группа 1 — лейаут из таблицы (SG21a); пустой граф frame-класса
        // получает пустой лейаут (fullscreen_draw всегда биндит слот 1).
        let higher: Vec<crate::shader_graph::SgResource> = free
            .graph
            .resources
            .iter()
            .filter(|r| r.group == 1)
            .cloned()
            .collect();
        let mut bgl_cache = crate::sg_runtime::SgBglCache::new();
        let bgls = bgl_cache.bgl_map(device, &higher, wgpu::ShaderStages::FRAGMENT);
        // Пустой граф frame-класса: fullscreen_draw всегда биндит слот 1 —
        // даём пустой лейаут.
        let group1_layout = bgls.get(&1).cloned().unwrap_or_else(|| {
            device.create_bind_group_layout(&BindGroupLayoutDescriptor {
                label: Some("sg free light (пустая группа 1)"),
                entries: &[],
            })
        });
        let slots = [Some(&self.bgl_frame), Some(&group1_layout)];
        let module = device.create_shader_module(ShaderModuleDescriptor {
            label: Some("sg free light"),
            source: ShaderSource::Wgsl(std::borrow::Cow::Owned(resolve_imports(&src))),
        });
        let guard = device.push_error_scope(wgpu::ErrorFilter::Validation);
        let pipeline = device.create_render_pipeline(&RenderPipelineDescriptor {
            label: Some("deferred light (sg free)"),
            layout: Some(&pipeline_layout(device, &slots)),
            vertex: fullscreen_vertex_state(&module),
            fragment: Some(FragmentState {
                module: &module,
                entry_point: Some(&free.graph.entry),
                targets: &[Some(ColorTargetState {
                    format: gbuffer_spec::LIGHT_BUFFER_FORMAT,
                    blend: Some(Self::light_blend()),
                    write_mask: ColorWrites::RED | ColorWrites::GREEN | ColorWrites::BLUE,
                })],
                compilation_options: Default::default(),
            }),
            primitive: PrimitiveState::default(),
            depth_stencil: None,
            multisample: MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });
        if let Some(e) = captured_validation_error(device, guard) {
            log::error!("free light: пайплайн не собрался: {e}");
            self.sg_free_light = None;
            return;
        }
        // Пользовательские текстуры (SG24e/П.3a): полная карта по именам
        // ресурсов (загрузка назначения по требованию, заглушки — внутри).
        let user_views = self.sg_user_views(device, queue, &resolved, library, data_library);
        // Бинд-группы 1 по паритету (shadow_vis — история shadow TAA).
        let groups = std::array::from_fn(|i| {
            let hist = if i == 0 {
                &self.rt.shadow_hist_a
            } else {
                &self.rt.shadow_hist_b
            };
            let entries: Vec<BindGroupEntry> = resolved
                .iter()
                .filter(|r| r.resource.group == 1)
                .map(|r| {
                    let resource = match r.source {
                        crate::sg_runtime::SgResourceSource::GraphOwned => {
                            let (_, buf) = owned
                                .iter()
                                .find(|(n, _)| *n == r.resource.name)
                                .expect("собственный буфер создан выше");
                            BindingResource::Buffer(BufferBinding {
                                buffer: buf,
                                offset: 0,
                                size: BufferSize::new(r.resource.min_size.max(4)),
                            })
                        }
                        src => Self::free_bindable(
                            src,
                            &self.rt,
                            hist,
                            &self.shadow_atlas_view,
                            &self.point_shadow_atlas_view,
                            &self.linear_sampler,
                            &self.comparison_sampler,
                            &user_views,
                            &r.resource.name,
                        ),
                    };
                    BindGroupEntry {
                        binding: r.resource.binding,
                        resource,
                    }
                })
                .collect();
            device.create_bind_group(&BindGroupDescriptor {
                label: Some(if i == 0 {
                    "sg free light group (hist a)"
                } else {
                    "sg free light group (hist b)"
                }),
                layout: &group1_layout,
                entries: &entries,
            })
        });
        log::info!(
            "free light: пайплайн собран ({} нод, {} ресурсов)",
            free.graph.nodes.len(),
            free.graph.resources.len()
        );
        // Значения собственных буферов (SG21d): смена хэша — upload.
        if self.sg_free_light.as_ref().map(|p| p.values_hash) != Some(values_hash) {
            for (name, buf) in &owned {
                let values = resolved
                    .iter()
                    .find(|r| {
                        r.source == crate::sg_runtime::SgResourceSource::GraphOwned
                            && r.resource.name == *name
                    })
                    .map(|r| r.resource.values.as_slice())
                    .unwrap_or(&[]);
                let bytes = Self::pack_owned_values(values, buf.size());
                queue.write_buffer(buf, 0, &bytes);
            }
        }
        self.sg_free_light_size = self.rt.size;
        self.sg_free_light = Some(SgFreeLightPass {
            hash,
            values_hash,
            owned: owned.into_iter().map(|(_, b)| b).collect(),
            pipeline,
            groups,
        });
    }

    /// Аддитивный блендинг накопителя света (встроенный и свободный пассы
    /// пишут LightBuffer одинаково — приёмка A/B).
    /// Свободные compute-графы (SG21d) в стеке SG15-стиля: шаг i пишет
    /// chain[i%2], последний — rt.ssao. Несошедшийся шаг убирает весь
    /// стек (откат на шаблонный/built-in GTAO) с ошибкой в логе.
    pub fn ensure_free_compute(
        &mut self,
        device: &Device,
        queue: &Queue,
        free: &[crate::snapshot::FreeGraphSnapshot],
        library: &crate::textures::TextureLibrary,
        data_library: &crate::textures::TextureLibrary,
    ) {
        // Быстрый путь: состав и код стека не менялись И размер кадра тот
        // же (бинд-группы держат виды rt-текстур и пользовательских
        // storage-целей 1б — после ресайза они указывают в мёртвые текстуры).
        if self.sg_free_compute_size == self.rt.size
            && self.sg_free_compute.len() == free.len()
            && free.iter().zip(self.sg_free_compute.iter()).all(|(f, p)| {
                free_source(&f.graph, &f.fns)
                    .map(|s| crate::hash::fnv1a(s.as_bytes()) == p.hash)
                    .unwrap_or(false)
                    && Self::free_values_hash(&f.graph) == p.values_hash
            })
        {
            return;
        }
        self.sg_free_compute = Vec::new();
        let last = free.len().saturating_sub(1);
        let mut out: Vec<SgFreeComputePass> = Vec::new();
        for (i, fc) in free.iter().enumerate() {
            let is_last = i == last;
            let workgroup = fc.graph.entry_workgroup;
            if workgroup == [0, 0, 0] {
                log::error!("free compute[{i}]: {:?} — не compute-entry", fc.graph.entry);
                self.sg_free_compute = Vec::new();
                return;
            }
            let src = match free_source(&fc.graph, &fc.fns) {
                Ok(src) => src,
                Err(reason) => {
                    log::error!("free compute[{i}]: кодоген не сошёлся: {reason}");
                    return;
                }
            };
            let hash = crate::hash::fnv1a(src.as_bytes());
            let values_hash = Self::free_values_hash(&fc.graph);
            let resolved = match crate::sg_runtime::resolve_resources(&fc.graph.resources) {
                Ok(r) => r,
                Err(reason) => {
                    log::error!("free compute[{i}]: {reason}");
                    return;
                }
            };
            // Группа 0 — покрытие слотами bgl_frame_compute (frame из #import
            // + собственные буферы графа там запрещены, как у фрагмента).
            for r in resolved.iter().filter(|r| r.resource.group == 0) {
                let covered = bgl_specs::bgl_frame_compute_entries()
                    .iter()
                    .find(|e| e.binding == r.resource.binding)
                    .is_some_and(|e| Self::frame_slot_accepts(e, r.resource.class));
                if !covered {
                    log::error!(
                        "free compute[{i}]: группа 0 @{} ({:?}) не покрывается bgl_frame_compute",
                        r.resource.binding,
                        r.resource.name
                    );
                    return;
                }
            }
            // Собственные буферы графа (SG21d).
            let owned: Vec<(String, Buffer)> = resolved
                .iter()
                .filter(|r| r.source == crate::sg_runtime::SgResourceSource::GraphOwned)
                .map(|r| {
                    (
                        r.resource.name.clone(),
                        device.create_buffer(&BufferDescriptor {
                            label: Some(&format!("sg owned {}", r.resource.name)),
                            size: r.resource.min_size.max(4),
                            usage: Self::owned_buffer_usage(r.resource.class),
                            mapped_at_creation: false,
                        }),
                    )
                })
                .collect();
            // Пользовательские storage-цели записи (1b): формат из decl,
            // размер — внутренний кадр (сетка dispatch по target_size).
            // Usage строго STORAGE_BINDING: rgba32float/r32uint нерендерабельны,
            // RENDER_ATTACHMENT из rt_texture здесь не нужен.
            let owned_tex: Vec<(String, Texture, TextureView)> = resolved
                .iter()
                .filter(|r| r.source == crate::sg_runtime::SgResourceSource::UserStorageTexture)
                .map(|r| {
                    let fmt = crate::sg_runtime::parse_storage_texture(&r.resource.ty)
                        .map(|(f, _)| f)
                        .unwrap_or(TextureFormat::Rgba8Unorm);
                    let tex = device.create_texture(&TextureDescriptor {
                        label: Some(&format!("sg user storage {}", r.resource.name)),
                        size: Extent3d {
                            width: self.rt.size.0.max(1),
                            height: self.rt.size.1.max(1),
                            depth_or_array_layers: 1,
                        },
                        mip_level_count: 1,
                        sample_count: 1,
                        dimension: TextureDimension::D2,
                        format: fmt,
                        usage: TextureUsages::STORAGE_BINDING,
                        view_formats: &[],
                    });
                    let view = tex.create_view(&Default::default());
                    (r.resource.name.clone(), tex, view)
                })
                .collect();
            // Группа 1: chain_out — цель записи шага (chain[p] или ssao).
            let higher: Vec<crate::shader_graph::SgResource> = fc
                .graph
                .resources
                .iter()
                .filter(|r| r.group == 1)
                .cloned()
                .collect();
            let mut bgl_cache = crate::sg_runtime::SgBglCache::new();
            let bgls = bgl_cache.bgl_map(device, &higher, wgpu::ShaderStages::COMPUTE);
            let group1_layout = bgls.get(&1).cloned().unwrap_or_else(|| {
                device.create_bind_group_layout(&BindGroupLayoutDescriptor {
                    label: Some("sg free compute (пустая группа 1)"),
                    entries: &[],
                })
            });
            let parity = i % 2;
            let module = device.create_shader_module(ShaderModuleDescriptor {
                label: Some(&format!("sg free compute {i}")),
                source: ShaderSource::Wgsl(std::borrow::Cow::Owned(resolve_imports(&src))),
            });
            let slots = [Some(&self.bgl_frame_compute), Some(&group1_layout)];
            let guard = device.push_error_scope(wgpu::ErrorFilter::Validation);
            let pipeline = device.create_compute_pipeline(&ComputePipelineDescriptor {
                label: Some(&format!("sg free compute {i}")),
                layout: Some(&pipeline_layout(device, &slots)),
                module: &module,
                entry_point: Some(&fc.graph.entry),
                compilation_options: Default::default(),
                cache: None,
            });
            if let Some(e) = captured_validation_error(device, guard) {
                log::error!("free compute[{i}]: пайплайн не собрался: {e}");
                return;
            }
            // Пользовательские текстуры (SG24e/П.3a): карта по именам.
            let user_views = self.sg_user_views(device, queue, &resolved, library, data_library);
            let group1 = {
                let entries: Vec<BindGroupEntry> = resolved
                    .iter()
                    .filter(|r| r.resource.group == 1)
                    .map(|r| {
                        let resource = match r.source {
                            crate::sg_runtime::SgResourceSource::SgChainOut => {
                                BindingResource::TextureView(if is_last {
                                    &self.rt.ssao
                                } else {
                                    &self.rt.sg_chain[parity]
                                })
                            }
                            crate::sg_runtime::SgResourceSource::UserStorageTexture => {
                                let (_, _, view) = owned_tex
                                    .iter()
                                    .find(|(n, _, _)| *n == r.resource.name)
                                    .expect("пользовательская storage-цель создана выше");
                                BindingResource::TextureView(view)
                            }
                            crate::sg_runtime::SgResourceSource::GraphOwned => {
                                let (_, buf) = owned
                                    .iter()
                                    .find(|(n, _)| *n == r.resource.name)
                                    .expect("собственный буфер создан выше");
                                BindingResource::Buffer(BufferBinding {
                                    buffer: buf,
                                    offset: 0,
                                    size: BufferSize::new(r.resource.min_size.max(4)),
                                })
                            }
                            src => Self::free_bindable(
                                src,
                                &self.rt,
                                &self.rt.shadow_hist_a,
                                &self.shadow_atlas_view,
                                &self.point_shadow_atlas_view,
                                &self.linear_sampler,
                                &self.comparison_sampler,
                                &user_views,
                                &r.resource.name,
                            ),
                        };
                        BindGroupEntry {
                            binding: r.resource.binding,
                            resource,
                        }
                    })
                    .collect();
                device.create_bind_group(&BindGroupDescriptor {
                    label: Some(&format!("sg free compute {i} group")),
                    layout: &group1_layout,
                    entries: &entries,
                })
            };
            log::info!(
                "free compute[{i}]: пайплайн собран ({:?}, workgroup {workgroup:?})",
                fc.graph.entry
            );
            out.push(SgFreeComputePass {
                hash,
                values_hash,
                pipeline,
                workgroup,
                group1,
                owned,
                owned_tex,
            });
        }
        // Значения собственных буферов (SG21d): стек собран заново —
        // заливаем все values.
        for (i, pass) in out.iter().enumerate() {
            for r in &free[i].graph.resources {
                if r.values.is_empty() {
                    continue;
                }
                if let Some((_, buf)) = pass.owned.iter().find(|(n, _)| *n == r.name) {
                    let bytes = Self::pack_owned_values(&r.values, buf.size());
                    queue.write_buffer(buf, 0, &bytes);
                }
            }
        }
        self.sg_free_compute_size = self.rt.size;
        self.sg_free_compute = out;
    }

    /// Хэш значений собственных буферов графа (SG21d) + назначений
    /// пользовательских текстур (их смена пересобирает бинд-группы).
    fn free_values_hash(graph: &ShaderGraph) -> u64 {
        let mut t = String::new();
        for r in &graph.resources {
            for v in &r.values {
                t.push_str(&format!("{}:{:x}\n", r.name, v.to_bits()));
            }
            if !r.texture.is_empty() {
                t.push_str(&format!("{}tex={}\n", r.name, r.texture));
            }
        }
        crate::hash::fnv1a(t.as_bytes())
    }

    fn light_blend() -> BlendState {
        BlendState {
            color: BlendComponent {
                src_factor: wgpu::BlendFactor::One,
                dst_factor: wgpu::BlendFactor::One,
                operation: wgpu::BlendOperation::Add,
            },
            alpha: BlendComponent {
                src_factor: wgpu::BlendFactor::One,
                dst_factor: wgpu::BlendFactor::One,
                operation: wgpu::BlendOperation::Add,
            },
        }
    }

    /// Слот bgl_frame принимает ресурс такого класса (группа 0 свободного
    /// графа биндится движковой frame-группой).
    fn frame_slot_accepts(
        entry: &wgpu::BindGroupLayoutEntry,
        class: crate::shader_graph::SgResourceClass,
    ) -> bool {
        use crate::shader_graph::SgResourceClass as C;
        matches!(
            (class, &entry.ty),
            (
                C::Uniform,
                wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    ..
                }
            ) | (
                C::StorageRead,
                wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Storage { read_only: true },
                    ..
                }
            )
        )
    }

    /// Usage собственного буфера по классу (SG21d); COPY_DST — под upload
    /// значений из инспектора.
    fn owned_buffer_usage(class: crate::shader_graph::SgResourceClass) -> wgpu::BufferUsages {
        use crate::shader_graph::SgResourceClass as C;
        let base = wgpu::BufferUsages::COPY_DST;
        match class {
            C::Uniform => base | wgpu::BufferUsages::UNIFORM,
            C::StorageRead | C::StorageRw => base | wgpu::BufferUsages::STORAGE,
            _ => base | wgpu::BufferUsages::UNIFORM,
        }
    }

    /// Имена пользовательских текстур, назначенные свободным графам
    /// (хвост SG24e): у читаемой текстуры непустое поле `texture`.
    fn user_texture_names(graphs: &[&ShaderGraph]) -> Vec<String> {
        let mut needed: Vec<String> = Vec::new();
        for g in graphs {
            for r in &g.resources {
                if !r.texture.is_empty()
                    && r.class == crate::shader_graph::SgResourceClass::SampledTexture
                    && !needed.contains(&r.texture)
                {
                    needed.push(r.texture.clone());
                }
            }
        }
        needed
    }

    /// Выселение устаревших пользовательских текстур (хвост SG24e): слоты,
    /// чьё назначение пропало из всех свободных графов кадра, удаляются
    /// (загрузка по требованию — в sg_user_views). Смена назначения при
    /// этом держит оба слота ровно до следующего кадра.
    pub fn ensure_sg_user_textures(&mut self, graphs: &[&ShaderGraph]) {
        let needed = Self::user_texture_names(graphs);
        self.sg_user_textures
            .retain(|name, _| needed.contains(name));
    }

    /// View пользовательской текстуры по назначению ресурса; None —
    /// назначения нет либо текстуры ещё нет в библиотеке (заглушка).
    /// Полная карта пользовательских текстур по ИМЕНИ ресурса: для каждого
    /// SampledTexture — view назначения или заглушка нужной размерности
    /// (2D / массив, П.3a). Вызывается до построения бинд-группы; загрузка
    /// по требованию, выселение — ensure_sg_user_textures.
    pub(crate) fn sg_user_views(
        &mut self,
        device: &Device,
        queue: &Queue,
        resolved: &[crate::sg_runtime::ResolvedResource],
        library: &crate::textures::TextureLibrary,
        data_library: &crate::textures::TextureLibrary,
    ) -> HashMap<String, TextureView> {
        let mut out = HashMap::new();
        for r in resolved
            .iter()
            .filter(|r| r.resource.class == crate::shader_graph::SgResourceClass::SampledTexture)
        {
            if out.contains_key(&r.resource.name) {
                continue;
            }
            let view = self.user_texture_view(device, queue, &r.resource, library, data_library);
            out.insert(r.resource.name.clone(), view);
        }
        out
    }

    /// View пользовательской текстуры ресурса: назначение «имя» — 2D из
    /// библиотеки, «имя;имя;…» — слои texture_2d_array; слоя нет в
    /// библиотеке — белая заглушка нужной размерности (ассет может
    /// доимпортироваться в следующих кадрах — кэш не заполняется).
    fn user_texture_view(
        &mut self,
        device: &Device,
        queue: &Queue,
        r: &crate::shader_graph::SgResource,
        library: &crate::textures::TextureLibrary,
        data_library: &crate::textures::TextureLibrary,
    ) -> TextureView {
        let layers: Vec<String> = r
            .texture
            .split(';')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .collect();
        let is_array = r.ty.contains("_array") || layers.len() > 1;
        let stub = |me: &mut Self| {
            if is_array {
                me.user_white_array_view(device, queue)
            } else {
                me.user_white_view(device, queue)
            }
        };
        if layers.is_empty() {
            return stub(self);
        }
        // Слои: цветная библиотека — основной источник пикера, data —
        // фолбэк. Хоть одного нет — заглушка.
        let mut found = Vec::new();
        for name in &layers {
            let px = library
                .id_of(name)
                .map(|i| {
                    (
                        library.asset(i as usize).rgba.clone(),
                        library.generation(i as usize),
                        true,
                    )
                })
                .or_else(|| {
                    data_library.id_of(name).map(|i| {
                        (
                            data_library.asset(i as usize).rgba.clone(),
                            data_library.generation(i as usize),
                            false,
                        )
                    })
                });
            let Some(px) = px else { return stub(self) };
            found.push(px);
        }
        let gen: u64 = found.iter().map(|(_, g, _)| g).sum();
        if let Some((g, _, view)) = self.sg_user_textures.get(&r.texture) {
            if *g == gen {
                return view.clone();
            }
        }
        let srgb = found[0].2;
        let (tex, view) = if is_array {
            upload_user_array(device, queue, &found, srgb)
        } else {
            upload_user_2d(device, queue, &found[0].0, srgb)
        };
        self.sg_user_textures
            .insert(r.texture.clone(), (gen, tex, view.clone()));
        view
    }

    /// Ленивая белая 1×1 заглушка-массив (один слой) для D2Array-слотов.
    pub(crate) fn user_white_array_view(&mut self, device: &Device, queue: &Queue) -> TextureView {
        if let Some(v) = self.sg_user_white_array.as_ref() {
            return v.clone();
        }
        let tex = device.create_texture(&TextureDescriptor {
            label: Some("sg user white array"),
            size: Extent3d {
                width: 1,
                height: 1,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: TextureDimension::D2,
            format: TextureFormat::Rgba8Unorm,
            usage: TextureUsages::TEXTURE_BINDING | TextureUsages::COPY_DST,
            view_formats: &[],
        });
        queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &tex,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            &[255u8, 255, 255, 255],
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(4),
                rows_per_image: None,
            },
            Extent3d {
                width: 1,
                height: 1,
                depth_or_array_layers: 1,
            },
        );
        let view = tex.create_view(&TextureViewDescriptor {
            dimension: Some(TextureViewDimension::D2Array),
            ..Default::default()
        });
        self.sg_user_white_array = Some(view.clone());
        view
    }

    /// Ленивая белая 1×1 заглушка пользовательских текстур (SG24e):
    /// создание требует queue, которого FrameResources::new не получает.
    pub(crate) fn user_white_view(&mut self, device: &Device, queue: &Queue) -> TextureView {
        if let Some(v) = self.sg_user_white.as_ref() {
            return v.clone();
        }
        let tex = device.create_texture(&TextureDescriptor {
            label: Some("sg user white"),
            size: Extent3d {
                width: 1,
                height: 1,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: TextureDimension::D2,
            format: TextureFormat::Rgba8Unorm,
            usage: TextureUsages::TEXTURE_BINDING | TextureUsages::COPY_DST,
            view_formats: &[],
        });
        queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &tex,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            &[255u8, 255, 255, 255],
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(4),
                rows_per_image: None,
            },
            Extent3d {
                width: 1,
                height: 1,
                depth_or_array_layers: 1,
            },
        );
        let view = tex.create_view(&TextureViewDescriptor::default());
        self.sg_user_white = Some(view.clone());
        view
    }

    fn free_bindable<'a>(
        src: crate::sg_runtime::SgResourceSource,
        rt: &'a RenderTargets,
        hist: &'a TextureView,
        atlas: &'a TextureView,
        point_atlas: &'a TextureView,
        linear: &'a Sampler,
        point_cmp: &'a Sampler,
        // Карта пользовательских текстур: lookup ВНУТРИ руки UserTexture —
        // карта покрывает только SampledTexture-класс (П.3a), жадный
        // аргумент-lookup паниковал на движковых сэмплерах/depth.
        user_views: &'a HashMap<String, TextureView>,
        resource_name: &str,
    ) -> BindingResource<'a> {
        use crate::sg_runtime::{RtView, SgResourceSource as S};
        match src {
            S::RtView(RtView::GAlbedoAo) => BindingResource::TextureView(&rt.gbuffer0),
            S::RtView(RtView::GNormalRough) => BindingResource::TextureView(&rt.gbuffer1),
            S::RtView(RtView::GMetal) => BindingResource::TextureView(&rt.gbuffer2),
            S::RtView(RtView::GDepth) => BindingResource::TextureView(&rt.depth),
            S::RtView(RtView::ShadowAtlas) => BindingResource::TextureView(atlas),
            S::RtView(RtView::PointAtlas) => BindingResource::TextureView(point_atlas),
            S::RtView(RtView::ShadowVis) => BindingResource::TextureView(hist),
            S::RtView(RtView::SsaoTex) => BindingResource::TextureView(&rt.ssao),
            S::LinearSampler => BindingResource::Sampler(linear),
            S::PointComparisonSampler => BindingResource::Sampler(point_cmp),
            // Пользовательские (SG24e/П.3a): сэмплер — линейный пасса,
            // текстура — карта sg_user_views (назначение или заглушка).
            S::UserSampler => BindingResource::Sampler(linear),
            S::UserComparisonSampler => BindingResource::Sampler(point_cmp),
            S::UserTexture => BindingResource::TextureView(
                user_views
                    .get(resource_name)
                    .expect("карта полная: SampledTexture в карте"),
            ),
            S::FrameUniform | S::PointLights | S::LightClusters => {
                unreachable!("буферные слоты живут в группе 0")
            }
            S::GraphOwned | S::SgChainOut | S::UserStorageTexture => {
                unreachable!("собственные буферы, chain_out и storage-цели разбирает вызывающий")
            }
        }
    }

    /// Значения собственного буфера в байты (f32 LE, хвост — нули).
    fn pack_owned_values(values: &[f32], size: u64) -> Vec<u8> {
        let mut bytes = vec![0u8; size as usize];
        for (i, v) in values.iter().enumerate() {
            let o = i * 4;
            if o + 4 <= bytes.len() {
                bytes[o..o + 4].copy_from_slice(&v.to_le_bytes());
            }
        }
        bytes
    }

    fn compile_surface_variant(
        &self,
        device: &Device,
        uid: u64,
        graph: &ShaderGraph,
        statics: &std::collections::BTreeMap<String, crate::shader_graph::SgParamValue>,
        fns: &dyn crate::shader_graph::SgFnSource,
        custom: &crate::shader_graph::SgCustomParams,
    ) -> SurfaceVariant {
        use crate::shader_graph::{self, template_for};
        let static_key = crate::shader_graph::ShaderGraph::static_hash_of(statics);
        let label = format!("sg {uid}@{static_key:x}");
        // SG21e: свободный граф с пинами поверхностного контракта —
        // материал: кан-тело инжектируется в %SG-блок шаблона поверхности.
        if graph.kind == SgKind::Free {
            if !crate::shader_graph_universal::is_free_surface(graph) {
                return Self::error_variant(
                    uid,
                    static_key,
                    "свободный граф не поверхностный контракт — пассы света/compute материалами не назначаются".into(),
                );
            }
            let (template, _) = template_for(SgKind::Surface).expect("surface — шаблонный класс");
            let src = match crate::shader_graph_universal::free_source_surface(graph, template) {
                Ok(s) => s,
                Err(e) => return Self::error_variant(uid, static_key, e),
            };
            if let Err(e) = shader_graph::validate_wgsl(&src) {
                return Self::error_variant(uid, static_key, e);
            }
            let module = device.create_shader_module(ShaderModuleDescriptor {
                label: Some(&label),
                source: ShaderSource::Wgsl(resolve_imports(&src).into()),
            });
            let guard = device.push_error_scope(wgpu::ErrorFilter::Validation);
            let variant = self.variant_with_pipelines(
                device,
                SgKind::Surface,
                uid,
                static_key,
                &label,
                &module,
                graph.render_state,
            );
            return match captured_validation_error(device, guard) {
                Some(e) => Self::error_variant(uid, static_key, e),
                None => variant,
            };
        }
        let (template, _) = match template_for(graph.kind) {
            Ok(t) => t,
            Err(reason) => return Self::error_variant(uid, static_key, reason),
        };
        let src = match shader_graph::fragment_source_with(template, graph, statics, fns, custom) {
            Ok(s) => s,
            Err(e) => return Self::error_variant(uid, static_key, e.to_string()),
        };
        if let Err(e) = shader_graph::validate_wgsl(&src) {
            return Self::error_variant(uid, static_key, e);
        }
        let module = device.create_shader_module(ShaderModuleDescriptor {
            label: Some(&label),
            // #import раскрывается здесь же — wgpu не знает директиву движка
            // (validate_wgsl резолвит у себя, сюда приходит сырой шаблон).
            source: ShaderSource::Wgsl(resolve_imports(&src).into()),
        });
        self.variant_with_pipelines(
            device,
            graph.kind,
            uid,
            static_key,
            &label,
            &module,
            graph.render_state,
        )
    }

    /// Компиляция рукописного шейдера (SG16): источник — файл целиком.
    /// Статические проверки `shader_code` ловят типовые ошибки до создания
    /// пайплайнов (wgpu на расхождение с лейаутом паникует); error scope
    /// страхует остаточные (рассинхрон varying vs↔fs, интерполяции):
    /// битый шейдер = error-вариант с fallback-пайплайном, кадр живёт.
    fn compile_raw_variant(
        &self,
        device: &Device,
        uid: u64,
        kind: SgKind,
        source: &str,
    ) -> SurfaceVariant {
        let static_key = 0;
        let label = format!("raw {uid} {kind:?}");
        if let Err(e) = crate::shader_code::validate_shader_code(source) {
            return Self::error_variant(uid, static_key, e);
        }
        let Ok(resolved) = try_resolve_imports(source) else {
            return Self::error_variant(uid, static_key, "раскрытие #import не удалось".into());
        };
        let module = device.create_shader_module(ShaderModuleDescriptor {
            label: Some(&label),
            source: ShaderSource::Wgsl(resolved.into()),
        });
        let guard = device.push_error_scope(wgpu::ErrorFilter::Validation);
        // Рукописный .wgsl (SG16) — графа и его настроек нет: дефолт.
        let variant = self.variant_with_pipelines(
            device,
            kind,
            uid,
            static_key,
            &label,
            &module,
            crate::shader_graph::SgRenderState::default(),
        );
        match captured_validation_error(device, guard) {
            Some(e) => Self::error_variant(uid, static_key, e),
            None => variant,
        }
    }

    /// Битый вариант: пайплайнов нет, текст ошибки — пользователю (панель,
    /// модалка ассетов). Пассы рисуют его инстансы дефолтным пайплайном.
    fn error_variant(uid: u64, static_key: u64, error: String) -> SurfaceVariant {
        log::warn!("ВАРИАНТ ОШИБКА uid {uid}@{static_key:x}: {error}");
        SurfaceVariant {
            uid,
            static_key,
            error: Some(error),
            gbuffer: None,
            gbuffer_skinned: None,
            glass: None,
            post: None,
            sky_bake: None,
            compute: None,
        }
    }

    /// Пайплайны варианта по классу — общая ступень граф- (SG2) и
    /// raw-компиляции (SG16). Класс выбирает семейство: Surface — gbuffer
    /// (MRT, запись глубины), Glass — forward по trans-спискам (цвет-replace,
    /// глубина read-only), Post/Compute — пассы полного экрана.
    fn variant_with_pipelines(
        &self,
        device: &Device,
        kind: SgKind,
        uid: u64,
        static_key: u64,
        label: &str,
        module: &wgpu::ShaderModule,
        state: crate::shader_graph::SgRenderState,
    ) -> SurfaceVariant {
        match kind {
            // .gsf (SG19) не компилируется как вариант — инвариант extract
            // (функции не попадают в списки графов кадра).
            SgKind::Function => {
                Self::error_variant(uid, static_key, "граф-функция не рендерится сам".into())
            }
            // Свободные графы (SG20a): конвертер без рантайма до SG21;
            // исполнение из собственной ресурсной таблицы появится с
            // sg_pass (SG21c).
            SgKind::Free => Self::error_variant(
                uid,
                static_key,
                "свободный граф не исполняется (SG21 не реализован)".into(),
            ),
            SgKind::Surface => {
                let (gbuffer, gbuffer_skinned) =
                    self.build_surface_pipelines(device, module, label, state);
                SurfaceVariant {
                    uid,
                    static_key,
                    error: None,
                    gbuffer: Some(gbuffer),
                    gbuffer_skinned: Some(gbuffer_skinned),
                    glass: None,
                    post: None,
                    sky_bake: None,
                    compute: None,
                }
            }
            SgKind::Glass => {
                let glass = self.build_glass_pipeline(device, module, label, state);
                SurfaceVariant {
                    uid,
                    static_key,
                    error: None,
                    gbuffer: None,
                    gbuffer_skinned: None,
                    glass: Some(glass),
                    post: None,
                    sky_bake: None,
                    compute: None,
                }
            }
            SgKind::Post => {
                let post = self.build_post_pipeline(device, module, label);
                SurfaceVariant {
                    uid,
                    static_key,
                    error: None,
                    gbuffer: None,
                    gbuffer_skinned: None,
                    glass: None,
                    post: Some(post),
                    sky_bake: None,
                    compute: None,
                }
            }
            SgKind::Sky => {
                let sky_bake = self.build_sky_bake_pipeline(device, module, label);
                SurfaceVariant {
                    uid,
                    static_key,
                    error: None,
                    gbuffer: None,
                    gbuffer_skinned: None,
                    glass: None,
                    post: None,
                    sky_bake: Some(sky_bake),
                    compute: None,
                }
            }
            SgKind::Compute => {
                let compute = self.build_compute_pipeline(device, module, label);
                SurfaceVariant {
                    uid,
                    static_key,
                    error: None,
                    gbuffer: None,
                    gbuffer_skinned: None,
                    glass: None,
                    post: None,
                    sky_bake: None,
                    compute: Some(compute),
                }
            }
        }
    }

    /// Surface: gbuffer-пайплайны (статичный + скин), лейаут
    /// [bgl_frame, bgl_geometry_sg].
    fn build_surface_pipelines(
        &self,
        device: &Device,
        module: &wgpu::ShaderModule,
        label: &str,
        state: crate::shader_graph::SgRenderState,
    ) -> (RenderPipeline, RenderPipeline) {
        let layout = device.create_pipeline_layout(&PipelineLayoutDescriptor {
            label: Some(label),
            bind_group_layouts: &[Some(&self.bgl_frame), Some(&self.bgl_geometry_sg)],
            immediate_size: 0,
        });
        let targets = gbuffer_target_states();
        let static_buffers = [Some(vertex_layout())];
        let skinned_buffers = [Some(vertex_layout()), Some(skin_layout())];
        let make = |entry: &str, skinned: bool| {
            device.create_render_pipeline(&RenderPipelineDescriptor {
                label: Some(&format!("{label} gbuffer")),
                layout: Some(&layout),
                vertex: VertexState {
                    module,
                    entry_point: Some(entry),
                    buffers: if skinned {
                        &skinned_buffers[..]
                    } else {
                        &static_buffers[..]
                    },
                    compilation_options: Default::default(),
                },
                fragment: Some(FragmentState {
                    module,
                    entry_point: Some("fs_gbuffer"),
                    targets: &targets,
                    compilation_options: Default::default(),
                }),
                primitive: PrimitiveState {
                    cull_mode: sg_cull_mode(state.cull),
                    ..Default::default()
                },
                depth_stencil: Some(DepthStencilState {
                    format: gbuffer_spec::DEPTH_FORMAT,
                    depth_write_enabled: Some(state.zwrite),
                    depth_compare: Some(CompareFunction::Less),
                    stencil: Default::default(),
                    bias: Default::default(),
                }),
                multisample: MultisampleState::default(),
                multiview_mask: None,
                cache: None,
            })
        };
        (make("vs_mesh", false), make("vs_mesh_skinned", true))
    }

    /// Glass: forward-пайплайн прозрачных, лейаут [bgl_frame, bgl_glass_sg].
    /// Состояние растеризации (SG27f) из настроек графа: cull и блендинг
    /// цели (zwrite glass исторически выкл — см. тело).
    fn build_glass_pipeline(
        &self,
        device: &Device,
        module: &wgpu::ShaderModule,
        label: &str,
        state: crate::shader_graph::SgRenderState,
    ) -> RenderPipeline {
        let layout = device.create_pipeline_layout(&PipelineLayoutDescriptor {
            label: Some(label),
            bind_group_layouts: &[Some(&self.bgl_frame), Some(&self.bgl_glass_sg)],
            immediate_size: 0,
        });
        device.create_render_pipeline(&RenderPipelineDescriptor {
            label: Some(&format!("{label} glass")),
            layout: Some(&layout),
            vertex: VertexState {
                module,
                entry_point: Some("vs_glass"),
                buffers: &[Some(vertex_layout())],
                compilation_options: Default::default(),
            },
            fragment: Some(FragmentState {
                module,
                entry_point: Some("fs_glass"),
                targets: &[Some(ColorTargetState {
                    format: gbuffer_spec::LIGHT_BUFFER_FORMAT,
                    // SG27f: блендинг из настроек графа (стекло historically
                    // без бленда — refraction со scene copy; альфа/аддитив —
                    // свечения и полупрозрачность). shortcut: бленд-графы в
                    // бакетах сортируются не по глубине, а порядком инстансов
                    // — при артефактах наложения завести сортировку
                    // (scaffold см. draw_list.rs).
                    blend: sg_blend_state(state.blend),
                    write_mask: ColorWrites::ALL,
                })],
                compilation_options: Default::default(),
            }),
            primitive: PrimitiveState {
                cull_mode: sg_cull_mode(state.cull),
                ..Default::default()
            },
            depth_stencil: Some(DepthStencilState {
                format: gbuffer_spec::DEPTH_FORMAT,
                // Запись глубины glass-вариантов исторически выключена
                // (SG27f: state.zwrite применяется только gbuffer-пасу).
                depth_write_enabled: Some(false),
                depth_compare: Some(CompareFunction::Less),
                stencil: Default::default(),
                bias: Default::default(),
            }),
            multisample: MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        })
    }

    /// Post: fullscreen-пайплайн цепочки пост-стека, лейаут
    /// [bgl_frame, bgl_sg_post] (vs_fullscreen приходит из common.wgsl).
    fn build_post_pipeline(
        &self,
        device: &Device,
        module: &wgpu::ShaderModule,
        label: &str,
    ) -> RenderPipeline {
        let layout = device.create_pipeline_layout(&PipelineLayoutDescriptor {
            label: Some(label),
            bind_group_layouts: &[Some(&self.bgl_frame), Some(&self.bgl_sg_post)],
            immediate_size: 0,
        });
        let targets = [Some(ColorTargetState {
            format: gbuffer_spec::LIGHT_BUFFER_FORMAT,
            blend: None,
            write_mask: ColorWrites::ALL,
        })];
        device.create_render_pipeline(&RenderPipelineDescriptor {
            label: Some(&format!("{label} post")),
            layout: Some(&layout),
            vertex: VertexState {
                module,
                entry_point: Some("vs_fullscreen"),
                buffers: &[],
                compilation_options: Default::default(),
            },
            fragment: Some(FragmentState {
                module,
                entry_point: Some("fs_post"),
                targets: &targets,
                compilation_options: Default::default(),
            }),
            primitive: PrimitiveState::default(),
            depth_stencil: None,
            multisample: MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        })
    }

    /// Sky-бейк: тот же fullscreen-контракт, что у пост-пайплайна (лейаут
    /// [bgl_frame, bgl_sg_post], target LIGHT_BUFFER_FORMAT = формат бейка),
    /// но entry шаблона sky_graph.wgsl.
    fn build_sky_bake_pipeline(
        &self,
        device: &Device,
        module: &wgpu::ShaderModule,
        label: &str,
    ) -> RenderPipeline {
        let layout = device.create_pipeline_layout(&PipelineLayoutDescriptor {
            label: Some(label),
            bind_group_layouts: &[Some(&self.bgl_frame), Some(&self.bgl_sg_post)],
            immediate_size: 0,
        });
        let targets = [Some(ColorTargetState {
            format: gbuffer_spec::LIGHT_BUFFER_FORMAT,
            blend: None,
            write_mask: ColorWrites::ALL,
        })];
        device.create_render_pipeline(&RenderPipelineDescriptor {
            label: Some(&format!("{label} sky bake")),
            layout: Some(&layout),
            vertex: VertexState {
                module,
                entry_point: Some("vs_fullscreen"),
                buffers: &[],
                compilation_options: Default::default(),
            },
            fragment: Some(FragmentState {
                module,
                entry_point: Some("fs_sky_graph"),
                targets: &targets,
                compilation_options: Default::default(),
            }),
            primitive: PrimitiveState::default(),
            depth_stencil: None,
            multisample: MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        })
    }

    /// Compute: пайплайн стека сцены, лейаут [bgl_frame_compute, bgl_sg_compute].
    fn build_compute_pipeline(
        &self,
        device: &Device,
        module: &wgpu::ShaderModule,
        label: &str,
    ) -> ComputePipeline {
        let layout = device.create_pipeline_layout(&PipelineLayoutDescriptor {
            label: Some(label),
            bind_group_layouts: &[Some(&self.bgl_frame_compute), Some(&self.bgl_sg_compute)],
            immediate_size: 0,
        });
        device.create_compute_pipeline(&ComputePipelineDescriptor {
            label: Some(&format!("{label} compute")),
            layout: Some(&layout),
            module,
            entry_point: Some("cs_main"),
            compilation_options: Default::default(),
            cache: None,
        })
    }

    /// Вариант по индексу (индексы стабильны в пределах кадра).
    pub(crate) fn surface_variant(&self, idx: usize) -> &SurfaceVariant {
        &self.surface_variants[idx]
    }

    /// Дро-бакеты граф-инстансов текущего кадра (заполняет stage.prepare).
    pub(crate) fn graph_draws(&self) -> &[GraphDraw] {
        &self.graph_draws
    }

    /// Дро-бакеты прозрачных граф-инстансов (стекло, SG3).
    pub(crate) fn glass_graph_draws(&self) -> &[GraphDraw] {
        &self.glass_graph_draws
    }

    /// Ленивое создание GPU-буферов мешей из библиотеки снапшота: новые
    /// (файловые) меши заливаются при первом появлении, дальше — кэш по id.
    /// Реимпорт (этап 15c): выросло поколение меша — буферы пересоздаются.
    pub fn ensure_meshes(&mut self, device: &Device, library: &MeshLibrary) {
        for i in 0..library.len() {
            let id = MeshId(i as u32);
            let asset = library.asset(id);
            let uploaded = self.mesh_gens.get(&id).copied();
            if uploaded == Some(asset.generation) {
                continue;
            }
            let gpu = match &asset.skin {
                // Скин-меш (этап 13c): + вторая vertex-запись JOINTS/WEIGHTS.
                // Уровни у скинов не собираются (49b) — только LOD0.
                Some(skin) => {
                    asset
                        .cpu
                        .build_skinned(skin, device, &format!("mesh {}", asset.name))
                }
                None if asset.lods.is_empty() => {
                    asset.cpu.build(device, &format!("mesh {}", asset.name))
                }
                // Многоуровневый (49d): уровни конкатенируются с ребейзом.
                None => CpuMesh::build_with_lods(
                    &asset.cpu,
                    &asset.lods,
                    device,
                    &format!("mesh {}", asset.name),
                ),
            };
            self.meshes.insert(id, gpu);
            self.mesh_gens.insert(id, asset.generation);
        }
    }

    /// GPU-буферы меша (к моменту пассов `ensure_meshes` уже отработал).
    pub fn mesh(&self, id: MeshId) -> &GpuMesh {
        &self.meshes[&id]
    }

    /// Заливает слои equirect-окружений (SG26f) по сменившимся ключам.
    /// Массив фиксированный — write_texture по слою, пересборка групп не
    /// нужна. Слои сверх ёмкости игнорируются (приложение предупреждает).
    pub fn ensure_sg_envs(&mut self, queue: &Queue, layers: &[crate::snapshot::SgEnvLayerSnapshot]) {
        // Первый звонок: занулить весь массив (new() без queue — здесь он
        // есть), иначе незапечённые слои читают неинициализированную память.
        if !self.sg_env_zeroed {
            let zeros = vec![
                0u8;
                (crate::textures::SG_ENV_WIDTH
                    * crate::textures::SG_ENV_HEIGHT
                    * 8 // RGBA f16 — 8 байт на пиксель
                    * crate::textures::SG_ENV_LAYERS as u32) as usize
            ];
            queue.write_texture(
                wgpu::TexelCopyTextureInfo {
                    texture: &self.sg_env_tex,
                    mip_level: 0,
                    origin: wgpu::Origin3d::ZERO,
                    aspect: wgpu::TextureAspect::All,
                },
                &zeros,
                wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(crate::textures::SG_ENV_WIDTH * 8),
                    rows_per_image: Some(crate::textures::SG_ENV_HEIGHT),
                },
                Extent3d {
                    width: crate::textures::SG_ENV_WIDTH,
                    height: crate::textures::SG_ENV_HEIGHT,
                    depth_or_array_layers: crate::textures::SG_ENV_LAYERS as u32,
                },
            );
            self.sg_env_zeroed = true;
        }
        for (i, env) in layers.iter().enumerate().take(crate::textures::SG_ENV_LAYERS) {
            if env.key == 0 || env.key == self.sg_env_keys[i] {
                continue;
            }
            if env.width != crate::textures::SG_ENV_WIDTH || env.height != crate::textures::SG_ENV_HEIGHT
            {
                log::warn!(
                    "sg env слой {i}: {}×{}, ожидалось {}×{} — пропуск",
                    env.width,
                    env.height,
                    crate::textures::SG_ENV_WIDTH,
                    crate::textures::SG_ENV_HEIGHT
                );
                continue;
            }
            // RGBA f16 — 8 байт на пиксель, row-major без паддинга.
            queue.write_texture(
                wgpu::TexelCopyTextureInfo {
                    texture: &self.sg_env_tex,
                    mip_level: 0,
                    origin: wgpu::Origin3d {
                        x: 0,
                        y: 0,
                        z: i as u32,
                    },
                    aspect: wgpu::TextureAspect::All,
                },
                &env.rgba_f16,
                wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(env.width * 8),
                    rows_per_image: Some(env.height),
                },
                Extent3d {
                    width: env.width,
                    height: env.height,
                    depth_or_array_layers: 1,
                },
            );
            self.sg_env_keys[i] = env.key;
        }
    }

    /// HDRI-небо (sky-пасс): смена ключа снапшота — заливка equirect
    /// rgba16float полного разрешения и пересбор sky-группы. None →
    /// ключ 0: текстура остаётся с прошлого env (кадрируется frame.sky.x),
    /// группа не трогается. `bake` — режим sky-графа: группа биндит бейк
    /// (ensure_sky_bake обязан пройти раньше), env-ключ игнорируется.
    pub fn ensure_sky_env(
        &mut self,
        device: &Device,
        queue: &Queue,
        env: Option<&crate::snapshot::SkyEnvSnapshot>,
        bake: bool,
    ) {
        let key = env.map_or(0, |e| e.key);
        if key == self.sky_env_key && bake == self.sky_group_bake {
            return;
        }
        if let Some(env) = env {
            let size = Extent3d {
                width: env.width,
                height: env.height,
                depth_or_array_layers: 1,
            };
            self.sky_env_tex = device.create_texture(&TextureDescriptor {
                label: Some("sky env"),
                size,
                mip_level_count: 1,
                sample_count: 1,
                dimension: TextureDimension::D2,
                format: TextureFormat::Rgba16Float,
                usage: TextureUsages::TEXTURE_BINDING | TextureUsages::COPY_DST,
                view_formats: &[],
            });
            // RGBA f16 — 8 байт на пиксель, row-major без паддинга.
            queue.write_texture(
                wgpu::TexelCopyTextureInfo {
                    texture: &self.sky_env_tex,
                    mip_level: 0,
                    origin: wgpu::Origin3d::ZERO,
                    aspect: wgpu::TextureAspect::All,
                },
                &env.rgba_f16,
                wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(env.width * 8),
                    rows_per_image: Some(env.height),
                },
                size,
            );
            self.sky_env_view = self
                .sky_env_tex
                .create_view(&TextureViewDescriptor::default());
        }
        self.sky_env_key = key;
        self.sky_group_bake = bake;
        let env_view = if bake {
            self.sky_bake_view
                .as_ref()
                .expect("sky group: бейк не создан — ensure_sky_bake раньше ensure_sky_env")
        } else {
            &self.sky_env_view
        };
        self.groups.sky = Self::build_sky_group(
            device,
            &self.bgl_sky,
            &self.rt.depth,
            env_view,
            &self.linear_sampler,
        );
    }

    /// Текстуры тумана (шум + карта высот): пересоздают R8Unorm-текстуры
    /// и view при смене ключей и пересобирают fog scatter group (группа
    /// биндит оба view). None — возврат к 1×1 плейсхолдерам (шум даёт
    /// множитель 1, рельеф/маска реки отключены флагом в uniform).
    pub fn ensure_fog_textures(
        &mut self,
        device: &Device,
        queue: &Queue,
        noise: Option<&crate::snapshot::FogNoiseSnapshot>,
        heightmap: Option<&crate::snapshot::FogNoiseSnapshot>,
    ) {
        let noise_key = noise.map_or(0, |n| n.key);
        let hm_key = heightmap.map_or(0, |n| n.key);
        if noise_key == self.fog_noise_key && hm_key == self.fog_heightmap_key {
            return;
        }
        if let Some(n) = noise {
            self.fog_noise_tex = upload_fog_tex(device, queue, "fog noise", n);
            self.fog_noise_view = self
                .fog_noise_tex
                .create_view(&TextureViewDescriptor::default());
        } else {
            self.fog_noise_view = self.fog_noise_placeholder_view.clone();
        }
        if let Some(n) = heightmap {
            self.fog_heightmap_tex = upload_fog_tex(device, queue, "fog heightmap", n);
            self.fog_heightmap_view = self
                .fog_heightmap_tex
                .create_view(&TextureViewDescriptor::default());
        } else {
            self.fog_heightmap_view = self.fog_heightmap_placeholder_view.clone();
        }
        self.fog_noise_key = noise_key;
        self.fog_heightmap_key = hm_key;
        self.groups.fog_scatter = device.create_bind_group(&BindGroupDescriptor {
            label: Some("fog scatter group"),
            layout: &self.bgl_fog_scatter,
            entries: &[
                BindGroupEntry {
                    binding: 0,
                    resource: BindingResource::TextureView(&self.fog_volume_view),
                },
                BindGroupEntry {
                    binding: 1,
                    resource: BindingResource::TextureView(&self.shadow_atlas_view),
                },
                BindGroupEntry {
                    binding: 2,
                    resource: BindingResource::Sampler(&self.comparison_sampler),
                },
                BindGroupEntry {
                    binding: 3,
                    resource: self.fog_volumes_buffer.as_entire_binding(),
                },
                BindGroupEntry {
                    binding: 4,
                    resource: BindingResource::TextureView(&self.point_shadow_atlas_view),
                },
                BindGroupEntry {
                    binding: 5,
                    resource: self.fog_params_buffer.as_entire_binding(),
                },
                BindGroupEntry {
                    binding: 6,
                    resource: BindingResource::TextureView(&self.fog_noise_view),
                },
                BindGroupEntry {
                    binding: 7,
                    resource: BindingResource::Sampler(&self.linear_sampler),
                },
                BindGroupEntry {
                    binding: 8,
                    resource: BindingResource::TextureView(&self.fog_heightmap_view),
                },
                BindGroupEntry {
                    binding: 9,
                    resource: BindingResource::Sampler(&self.material_sampler_clamp),
                },
            ],
        });
    }

    /// Equirect-бейк sky-графа: 2048×1024 rgba16float, приёмник пасса бейка
    /// и env-текстура sky-пасса. Создаётся один раз, содержимое перезаписывает
    /// пасс бейка каждый кадр (анимированные графы — живьём).
    pub fn ensure_sky_bake(&mut self, device: &Device) {
        if self.sky_bake_tex.is_some() {
            return;
        }
        let tex = device.create_texture(&TextureDescriptor {
            label: Some("sky graph bake"),
            size: Extent3d {
                width: SKY_BAKE_WIDTH,
                height: SKY_BAKE_HEIGHT,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: TextureDimension::D2,
            format: TextureFormat::Rgba16Float,
            usage: TextureUsages::TEXTURE_BINDING
                | TextureUsages::RENDER_ATTACHMENT
                | TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        self.sky_bake_view = Some(tex.create_view(&TextureViewDescriptor::default()));
        self.sky_bake_tex = Some(tex);
    }

    /// Sky-группа: глубина (ручное перекрытие) + env equirect + сэмплер.
    fn build_sky_group(
        device: &Device,
        layout: &BindGroupLayout,
        depth: &TextureView,
        env: &TextureView,
        linear: &Sampler,
    ) -> BindGroup {
        device.create_bind_group(&BindGroupDescriptor {
            label: Some("sky group"),
            layout,
            entries: &[
                BindGroupEntry {
                    binding: 0,
                    resource: BindingResource::TextureView(depth),
                },
                BindGroupEntry {
                    binding: 1,
                    resource: BindingResource::TextureView(env),
                },
                BindGroupEntry {
                    binding: 2,
                    resource: BindingResource::Sampler(linear),
                },
            ],
        })
    }

    /// Ленивая заливка слоёв текстурных массивов из библиотек снапшота
    /// (этап 7b; data-библиотека — 44b): слой = индекс записи (0 — белый,
    /// заливается как прочие). Рост библиотеки сверх ёмкости пересоздаёт
    /// массив (кап снят, верх — лимит устройства на texture array).
    /// Реимпорт (этап 15c): выросло поколение слоя — слой перезаливается.
    pub fn ensure_textures(
        &mut self,
        device: &Device,
        queue: &Queue,
        library: &crate::textures::TextureLibrary,
        data_library: &crate::textures::TextureLibrary,
    ) {
        let max_layers = device.limits().max_texture_array_layers;
        // Цветной массив (sRGB): альбедо/emissive — декод на сэмпле.
        let mut grown_color = false;
        if library.len() as u32 > self.material_tex_layers {
            // Округление до 8 слоёв — пересоздание не на каждую текстуру.
            let capacity = ((library.len() as u32 + 7) & !7).min(max_layers);
            if library.len() as u32 > max_layers {
                log::warn!(
                    "текстур {} — лимит устройства {max_layers}, лишние не попадут в рендер",
                    library.len()
                );
            }
            log::info!(
                "текстурный массив: {} → {} слоёв (рост библиотеки)",
                self.material_tex_layers,
                capacity
            );
            self.material_tex = device.create_texture(&TextureDescriptor {
                label: Some("material textures"),
                size: Extent3d {
                    width: crate::textures::TEXTURE_SIZE,
                    height: crate::textures::TEXTURE_SIZE,
                    depth_or_array_layers: capacity,
                },
                mip_level_count: crate::textures::TEXTURE_MIP_LEVELS,
                sample_count: 1,
                dimension: TextureDimension::D2,
                format: TextureFormat::Rgba8UnormSrgb,
                usage: TextureUsages::TEXTURE_BINDING | TextureUsages::COPY_DST,
                view_formats: &[],
            });
            self.material_tex_view = self.material_tex.create_view(&TextureViewDescriptor {
                label: Some("material textures view"),
                dimension: Some(TextureViewDimension::D2Array),
                ..Default::default()
            });
            // Массив новый — заливать все слои заново.
            self.textures_uploaded = 0;
            self.texture_gens.clear();
            self.material_tex_layers = capacity;
            grown_color = true;
        }
        // Data-массив (44b): normal/MR — ЛИНЕЙНЫЙ (rgba8unorm, без декода).
        if data_library.len() as u32 > self.material_data_tex_layers {
            let capacity = ((data_library.len() as u32 + 7) & !7).min(max_layers);
            if data_library.len() as u32 > max_layers {
                log::warn!(
                    "карт {} — лимит устройства {max_layers}, лишние не попадут в рендер",
                    data_library.len()
                );
            }
            log::info!(
                "data-массив карт: {} → {} слоёв (рост библиотеки)",
                self.material_data_tex_layers,
                capacity
            );
            self.material_data_tex = device.create_texture(&TextureDescriptor {
                label: Some("material data textures"),
                size: Extent3d {
                    width: crate::textures::TEXTURE_SIZE,
                    height: crate::textures::TEXTURE_SIZE,
                    depth_or_array_layers: capacity,
                },
                mip_level_count: crate::textures::TEXTURE_MIP_LEVELS,
                sample_count: 1,
                dimension: TextureDimension::D2,
                format: TextureFormat::Rgba8Unorm,
                usage: TextureUsages::TEXTURE_BINDING | TextureUsages::COPY_DST,
                view_formats: &[],
            });
            self.material_data_tex_view =
                self.material_data_tex.create_view(&TextureViewDescriptor {
                    label: Some("material data textures view"),
                    dimension: Some(TextureViewDimension::D2Array),
                    ..Default::default()
                });
            self.data_textures_uploaded = 0;
            self.data_texture_gens.clear();
            self.material_data_tex_layers = capacity;
        }
        if grown_color {
            // Клоны view'ов — нельзя заём &self при пересборке группы.
            let color_view = self.material_tex_view.clone();
            let data_view = self.material_data_tex_view.clone();
            self.frame_group = Self::build_frame_group(
                device,
                &self.bgl_frame,
                &self.frame_buffer,
                &self.lights_buffer,
                &self.cluster_buffer,
                &color_view,
                &self.material_sampler,
                &self.post_params_buffer,
                &data_view,
                &self.material_sampler_clamp,
            );
            // Пост-графы биндят цветной массив (SG4) — группы пересобираются.
            self.rebuild_post_groups(device);
            // Теневые vp-группы несут view того же массива (срез альфы,
            // fs_shadow) — пересборка обязательна.
            self.shadow_vp_groups = self
                .shadow_vp_buffers
                .iter()
                .enumerate()
                .map(|(i, buffer)| {
                    Self::build_shadow_vp_group(
                        device,
                        &self.bgl_shadow_vp,
                        buffer,
                        0,
                        &self.shadow_mesh_ids,
                        &self.shadow_cull_buffer,
                        &self.material_tex_view,
                        &self.material_sampler,
                        &self.shadow_time_buffer,
                        i,
                    )
                })
                .collect();
            self.point_face_vp_groups = (0..POINT_FACE_TOTAL)
                .map(|i| {
                    Self::build_shadow_vp_group(
                        device,
                        &self.bgl_shadow_vp,
                        &self.point_face_vp_buffer,
                        (i as u64) * UNIFORM_SLOT_BYTES,
                        &self.point_face_ids,
                        &self.shadow_cull_buffer,
                        &self.material_tex_view,
                        &self.material_sampler,
                        &self.shadow_time_buffer,
                        i,
                    )
                })
                .collect();
        }
        Self::upload_layers(
            queue,
            library,
            &self.material_tex,
            self.material_tex_layers as usize,
            &mut self.textures_uploaded,
            &mut self.texture_gens,
        );
        Self::upload_layers(
            queue,
            data_library,
            &self.material_data_tex,
            self.material_data_tex_layers as usize,
            &mut self.data_textures_uploaded,
            &mut self.data_texture_gens,
        );
    }

    /// Заливка новых/переимпортированных слоёв одного массива (общий
    /// хелпер цветной и data-библиотек, 44b).
    fn upload_layers(
        queue: &Queue,
        library: &crate::textures::TextureLibrary,
        texture: &Texture,
        capacity: usize,
        uploaded: &mut usize,
        gens: &mut Vec<u64>,
    ) {
        let count = library.len().min(capacity);
        for i in 0..count {
            let gen = library.generation(i);
            let uploaded_gen = gens.get(i).copied();
            // Новый слой (выше uploaded) или реимпортированный (поколение
            // выросло) — заливаем.
            let is_new = i >= *uploaded;
            if !is_new && uploaded_gen == Some(gen) {
                continue;
            }
            let asset = library.asset(i);
            let (w0, h0) = (crate::textures::TEXTURE_SIZE, crate::textures::TEXTURE_SIZE);
            Self::write_layer_level(queue, texture, i as u32, 0, w0, h0, &asset.rgba);
            for (mi, mip) in asset.mips.iter().enumerate() {
                let w = w0 >> (mi + 1);
                let h = h0 >> (mi + 1);
                Self::write_layer_level(queue, texture, i as u32, mi as u32 + 1, w, h, mip);
            }
            match gens.get_mut(i) {
                Some(slot) => *slot = gen,
                None => gens.insert(i, gen),
            }
        }
        *uploaded = (*uploaded).max(count);
    }

    /// Заливка одного мип-уровня слоя. Ряды меньше 256 байт (нижние мипы)
    /// паддятся до кратности COPY_BYTES_PER_ROW_ALIGNMENT.
    fn write_layer_level(
        queue: &Queue,
        texture: &Texture,
        layer: u32,
        level: u32,
        w: u32,
        h: u32,
        rgba: &[u8],
    ) {
        let bpr = w * 4;
        let align = wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;
        let destination = wgpu::TexelCopyTextureInfo {
            texture,
            mip_level: level,
            origin: wgpu::Origin3d { x: 0, y: 0, z: layer },
            aspect: wgpu::TextureAspect::All,
        };
        let extent = Extent3d {
            width: w,
            height: h,
            depth_or_array_layers: 1,
        };
        if bpr % align == 0 {
            queue.write_texture(
                destination,
                rgba,
                wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(bpr),
                    rows_per_image: Some(h),
                },
                extent,
            );
        } else {
            let stride = bpr.div_ceil(align) * align;
            let mut padded = vec![0u8; (stride * h) as usize];
            for y in 0..h {
                let (s, d) = ((y * bpr) as usize, (y * stride) as usize);
                padded[d..d + bpr as usize].copy_from_slice(&rgba[s..s + bpr as usize]);
            }
            queue.write_texture(
                destination,
                &padded,
                wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(stride),
                    rows_per_image: Some(h),
                },
                extent,
            );
        }
    }

    /// Группа compute-куллинга (чтение инстансов, запись cull-буфера).
    pub fn cull_group(&self) -> &BindGroup {
        &self.cull_group
    }

    /// Tiny-uniform настроек окклюзионного куллинга (пишет stage каждый кадр).
    pub fn occl_params_buffer(&self) -> &Buffer {
        &self.occl_params_buffer
    }

    /// Слово статистики окклюзии ([0] = отсечено инстансов; readback).
    pub fn occl_stats_buffer(&self) -> &Buffer {
        &self.occl_stats_buffer
    }

    /// Флаги видимости по слоту инстанса (0 = видим; readback в extract).
    pub fn occl_flags(&self) -> &Buffer {
        &self.occl_flags
    }

    pub fn instances_buffer(&self) -> &Buffer {
        &self.instances_buffer
    }

    /// Cull-буфер: indirect-аргументы читаются draw_indexed_indirect'ом.
    pub fn cull_buffer(&self) -> &Buffer {
        &self.cull_buffer
    }

    /// Indirect-аргументы меша: смещение в cull-буфере (байты).
    /// [`CullRegion::Transparent`] — аргументы forward-пасса (за
    /// opaque-регионом).
    /// Слово-смещение indirect-аргумента (меш, уровень, половина) (49d).
    pub fn indirect_args_offset(&self, mesh_index: usize, lod: usize, region: CullRegion) -> u64 {
        let base = match region {
            CullRegion::Opaque => CULL_ARGS_BASE,
            CullRegion::Transparent => cull_trans_args_base(self.frame_mesh_count),
        };
        (base + cull_args_slot(mesh_index as u64, lod as u64)) * 4
    }

    /// Список прозрачных (меш, уровень): динамический offset биндинга (байты).
    pub fn trans_geometry_offset(&self, mesh_index: usize, lod: usize) -> u32 {
        ((cull_trans_list_base(self.frame_mesh_count)
            + cull_list_slot(mesh_index as u64, lod as u64))
            * 4) as u32
    }

    /// Группа forward-пасса стекла.
    pub fn glass_group(&self) -> &BindGroup {
        &self.groups.glass
    }

    /// Группа пасса частиц (этап 17).
    pub fn particle_group(&self) -> &BindGroup {
        &self.groups.particles
    }

    /// Квад частиц (статичный вершинный буфер).
    pub fn particle_quad(&self) -> &Buffer {
        &self.particle_vertex_buffer
    }

    pub fn particle_params_buffer(&self) -> &Buffer {
        &self.particle_params_buffer
    }

    pub fn particle_buffer(&self) -> &Buffer {
        &self.particle_buffer
    }

    /// Гарантирует вместимость буфера записей частиц (этап 17). Группа
    /// биндит буфер целиком — пересоздаётся вместе с ним.
    /// Сетка редактора (этап 24a): рост вершинного буфера под кадр.
    /// Прирост округляется до 64 Ki f32 — пересоздание не каждый кадр.
    pub fn ensure_grid_capacity(&mut self, device: &Device, floats: u64) {
        if floats <= self.grid_vertex_capacity {
            return;
        }
        let block = 64 * 1024;
        let capacity = (floats + block - 1) & !(block - 1);
        log::info!(
            "буфер сетки: {} → {} f32",
            self.grid_vertex_capacity,
            capacity
        );
        self.grid_vertex_capacity = capacity;
        self.grid_vertex_buffer = device.create_buffer(&BufferDescriptor {
            label: Some("editor grid lines"),
            size: capacity * 4,
            usage: BufferUsages::VERTEX | BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
    }

    /// Вспышка поверхности: рост вершинного буфера под ассет (тот же шаг,
    /// что у сетки — пересоздание разовое, буфер живёт до конца вспышки).
    pub fn ensure_surface_flash_capacity(&mut self, device: &Device, floats: u64) {
        if floats <= self.surface_flash_vertex_capacity {
            return;
        }
        let block = 64 * 1024;
        let capacity = (floats + block - 1) & !(block - 1);
        log::info!(
            "буфер вспышки поверхности: {} → {} f32",
            self.surface_flash_vertex_capacity,
            capacity
        );
        self.surface_flash_vertex_capacity = capacity;
        self.surface_flash_vertex_buffer = device.create_buffer(&BufferDescriptor {
            label: Some("surface flash verts"),
            size: capacity * 4,
            usage: BufferUsages::VERTEX | BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
    }

    pub fn ensure_particle_capacity(&mut self, device: &Device, records: u64) {
        if records <= self.particle_capacity {
            return;
        }
        // Округление до 256 записей — пересоздание не на каждую систему.
        let capacity = (records + 255) & !255;
        log::info!(
            "буфер частиц: {} → {} записей (рост сцены)",
            self.particle_capacity,
            capacity
        );
        self.particle_capacity = capacity;
        self.particle_buffer = device.create_buffer(&BufferDescriptor {
            label: Some("particles storage"),
            size: particle_buffer_size(capacity),
            usage: BufferUsages::STORAGE | BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        self.groups.particles = Self::build_particles_group(
            device,
            &self.bgl_particles,
            &self.particle_buffer,
            &self.particle_params_buffer,
            &self.rt,
        );
    }

    /// Группа копии сцены для стекла (fogged → scene_color).
    pub fn scene_color_copy_group(&self) -> &BindGroup {
        &self.groups.scene_color_copy
    }

    pub fn shadow_vp(&self, cascade: usize) -> (&BindGroup, &Buffer) {
        (
            &self.shadow_vp_groups[cascade],
            &self.shadow_vp_buffers[cascade],
        )
    }

    /// Буфер id мешей для динамического оффсета теневого пасса.
    pub fn shadow_mesh_ids(&self) -> &Buffer {
        &self.shadow_mesh_ids
    }

    /// Shadow_cull-буфер: indirect-аргументы + списки кастеров (38c).
    pub fn shadow_cull_buffer(&self) -> &Buffer {
        &self.shadow_cull_buffer
    }

    /// Группа compute-куллера кастеров.
    pub fn shadow_cull_group(&self) -> &BindGroup {
        &self.shadow_cull_group
    }

    /// Пайплайн compute-куллера кастеров.
    pub fn shadow_cull_pipeline(&self) -> &wgpu::ComputePipeline {
        &self.shadow_cull_pipeline
    }

    /// Uniform VP теневых объёмов (cs_shadow_cull).
    pub fn shadow_volume_vps(&self) -> &Buffer {
        &self.shadow_volume_vps
    }

    /// Байт-смещение indirect-аргумента (объём v, меш m, секция s).
    pub fn shadow_args_offset(&self, volume: usize, slot: usize) -> u64 {
        shadow_args_bytes(
            volume as u64,
            slot as u64,
            self.frame_mesh_count,
            self.frame_shadow_total,
        )
    }

    /// Байт-смещение списка кастеров (динамический offset vs_shadow).
    pub fn shadow_list_offset(&self, volume: usize, slot: usize) -> u32 {
        shadow_list_bytes(
            volume as u64,
            slot as u64,
            self.frame_mesh_count,
            self.frame_shadow_total,
        )
    }

    /// Таблица section_base текущего кадра и общее число слотов (пассы
    /// переводят (меш, секция) в слот тем же маппингом, что cs_shadow_cull).
    pub fn frame_shadow_slots(&self) -> (&[u32], u64) {
        (&self.frame_shadow_slots, self.frame_shadow_total)
    }

    /// Теневая таблица слотов кадра (префикс по мешам + итог; считает stage
    /// из surface_count мешей — тот же маппинг, что в заголовке буфера).
    pub fn set_frame_shadow_slots(&mut self, section_base: Vec<u32>, total: u64) {
        self.frame_shadow_slots = section_base;
        self.frame_shadow_total = total;
    }

    /// Пары (меш, локальная секция), реально живущие в кадре, — пассы теней
    /// рисуют дро только по ним. Маппинг локальной секции тот же, что в
    /// cs_shadow_cull: реальная секция в свой слот, whole-mesh сэнтинел и
    /// мусор — в последний (whole) слот меша.
    pub fn shadow_draw_pairs(
        &self,
        instances: &[InstanceSnapshot],
        mesh_count: usize,
    ) -> Vec<(u32, Vec<u32>)> {
        let base = &self.frame_shadow_slots;
        let mut map = std::collections::BTreeMap::new();
        for inst in instances {
            let m = inst.mesh.0 as u32;
            if (m as usize) >= mesh_count || (m as usize + 1) >= base.len() {
                continue; // меш вне библиотеки/таблицы кадра
            }
            let sections = base[m as usize + 1] - base[m as usize];
            // sections ≥ 1 (whole-слот гарантирован); сэнтинел u32::MAX не
            // переполняет — сравнение без сложения.
            let local = if inst.section >= sections - 1 {
                sections - 1
            } else {
                inst.section
            };
            map.entry(m)
                .or_insert_with(std::collections::BTreeSet::new)
                .insert(local);
        }
        map.into_iter()
            .map(|(m, locals)| (m, locals.into_iter().collect()))
            .collect()
    }

    /// Группа грани точечных (38d): VP грани + слот огня + список кастеров.
    pub fn point_face_vp_group(&self, face: usize) -> &BindGroup {
        &self.point_face_vp_groups[face]
    }

    /// Буфер слотов огней граней.
    pub fn point_face_ids(&self) -> &Buffer {
        &self.point_face_ids
    }

    /// Буфер VP всех граней точечных (слоты по UNIFORM_SLOT_BYTES).
    pub fn point_face_vp_buffer(&self) -> &Buffer {
        &self.point_face_vp_buffer
    }

    /// Динамический offset слота (грань, меш) в point_face_ids.
    pub fn point_face_offset(&self, face: usize, mesh_index: usize) -> u32 {
        ((face as u64 * self.frame_mesh_count + mesh_index as u64) * UNIFORM_SLOT_BYTES) as u32
    }

    /// Пайплайны граней точечных (статичный/скин).
    pub fn shadow_point_pipeline(&self) -> &RenderPipeline {
        &self.shadow_point_pipeline
    }

    pub fn shadow_point_skinned_pipeline(&self) -> &RenderPipeline {
        &self.shadow_point_skinned_pipeline
    }

    pub fn decal_group(&self) -> &BindGroup {
        &self.groups.decal
    }

    pub fn decal_storage(&self) -> &Buffer {
        &self.decal_storage
    }

    pub fn fog_scatter_group(&self) -> &BindGroup {
        &self.groups.fog_scatter
    }

    pub fn fog_apply_group(&self) -> &BindGroup {
        &self.groups.fog_apply
    }

    pub fn ssr_group(&self) -> &BindGroup {
        &self.groups.ssr
    }

    pub fn gi_trace_group(&self) -> &BindGroup {
        &self.groups.gi_trace
    }

    pub fn gi_apply_group(&self) -> &BindGroup {
        &self.groups.gi_apply
    }

    pub fn cas_group(&self) -> &BindGroup {
        &self.groups.cas
    }

    /// Теневой атлас (диагностика).
    pub fn shadow_atlas_texture(&self) -> &Texture {
        &self.shadow_atlas
    }

    /// Свет-группа по паритету: читает историю теней, записанную в этом кадре.
    pub fn light_group(&self, parity: u32) -> &BindGroup {
        if parity.is_multiple_of(2) {
            &self.groups.light_a
        } else {
            &self.groups.light_b
        }
    }

    /// Группа марча теней (атлас + сэмплер).
    pub fn shadow_march_group(&self) -> &BindGroup {
        &self.groups.shadow_march
    }

    /// Группы blur поля видимости: H (vis→tmp) и V (tmp→vis).
    pub fn shadow_blur_h_group(&self) -> &BindGroup {
        &self.groups.shadow_blur_h
    }
    pub fn shadow_blur_v_group(&self) -> &BindGroup {
        &self.groups.shadow_blur_v
    }

    /// Группа SSR-фолбэка (маска, список, сцена, прокси, reflect-storage).
    pub fn ssr_fallback_group(&self) -> &BindGroup {
        &self.groups.ssr_fallback
    }

    /// Группа path tracer'а (accum + HDR-таргет + прокси).
    /// Группа path tracer'а по паритету кадра.
    /// Чётный кадр (0): читает историю A, пишет B (там история прошлого
    /// кадра — ровно один кадр давности). Нечётный (1): наоборот.
    pub fn pt_group(&self, parity: u32) -> &BindGroup {
        if parity.is_multiple_of(2) {
            &self.groups.pt_a
        } else {
            &self.groups.pt_b
        }
    }

    /// Группа итерации денойза à-trous: 0..3 — итерации цепочки, 4 —
    /// identity (денойз выключен: sample→b). parity выбирает, из какого
    /// буфера истории берётся σ (тот же, что читает resolve).
    pub fn pt_filter_group(&self, parity: u32, iter: usize) -> &BindGroup {
        &self.groups.pt_filter[(parity % 2) as usize][iter]
    }

    /// Группа итерации пост-полировки: 0 — pt_display→pol_a, 1 — pol_a→pol_b.
    pub fn pt_post_group(&self, iter: usize) -> &BindGroup {
        &self.groups.pt_post[iter]
    }

    /// Группа аддитивного применения непрямого света (фаза 5e).
    pub fn indirect_apply_group(&self) -> &BindGroup {
        &self.groups.indirect_apply
    }

    pub fn ssr_miss_buffer(&self) -> &Buffer {
        &self.ssr_miss_buffer
    }

    /// Группа теневого TAA по паритету (0: история B → выход A).
    pub fn shadow_taa_group(&self, parity: u32) -> &BindGroup {
        if parity.is_multiple_of(2) {
            &self.groups.shadow_taa_a
        } else {
            &self.groups.shadow_taa_b
        }
    }

    pub fn sky_group(&self) -> &BindGroup {
        &self.groups.sky
    }

    /// Equirect-бейк sky-графа (приёмник пасса бейка).
    pub fn sky_bake_view(&self) -> Option<&TextureView> {
        self.sky_bake_view.as_ref()
    }

    /// GTAO-группы: main и две итерации денойза (raw→hist→ssao).
    pub fn gtao_main_group(&self) -> &BindGroup {
        &self.groups.gtao_main
    }
    pub fn gtao_denoise_a_group(&self) -> &BindGroup {
        &self.groups.gtao_denoise_a
    }
    pub fn gtao_denoise_b_group(&self) -> &BindGroup {
        &self.groups.gtao_denoise_b
    }

    /// Группа шага стека compute-графов (SG15): step — индекс в стеке,
    /// is_last — писать в rt.ssao вместо цепочки.
    pub fn sg_compute_group(&self, step: usize, is_last: bool) -> &BindGroup {
        let parity = step % 2;
        let base = if is_last { 2 } else { 0 };
        &self.groups.sg_compute[base + parity]
    }

    /// TAA-группа по паритету кадра: 0 — история A (выход B), 1 — наоборот.
    pub fn taa_group(&self, parity: u32) -> &BindGroup {
        if parity.is_multiple_of(2) {
            &self.groups.taa_a
        } else {
            &self.groups.taa_b
        }
    }

    /// View-выход TAA по паритету (совпадает с тем, что читает композит).
    pub fn taa_out_view(&self, parity: u32) -> &TextureView {
        if parity.is_multiple_of(2) {
            &self.rt.taa_b
        } else {
            &self.rt.taa_a
        }
    }

    /// Композит-группа по паритету (читает выход TAA этого кадра).
    /// Автоэкспозиция: группа по паритету (источник — выход TAA).
    pub fn exposure_group(&self, parity: u32) -> &BindGroup {
        &self.groups.exposure[parity as usize]
    }

    /// Пирамида глубины (этап 34b): сид-группа и down-группы по уровням.
    pub fn depth_pyramid_seed_group(&self) -> &BindGroup {
        &self.groups.depth_pyramid_seed
    }

    pub fn depth_pyramid_down_groups(&self) -> &[BindGroup] {
        &self.groups.depth_pyramid_down
    }

    /// Число уровней пирамиды глубины (включая сид).
    pub fn depth_pyramid_levels(&self) -> u32 {
        self.rt.depth_pyramid_levels
    }

    /// DoF: группа по паритету (источник — выход TAA + глубина).
    pub fn dof_group(&self, parity: u32) -> &BindGroup {
        &self.groups.dof[parity as usize]
    }

    /// Lens flares: группа по паритету.
    pub fn flares_group(&self, parity: u32) -> &BindGroup {
        &self.groups.flares[parity as usize]
    }

    /// Bloom (Beautify): down — [0,1] выход TAA по паритету, [2..] мипы.
    pub fn bloom_down_group(&self, idx: usize) -> &BindGroup {
        &self.groups.bloom_down[idx]
    }

    /// Bloom up: (узкий слой, слой своего размера) для up3..up0.
    pub fn bloom_up_group(&self, idx: usize) -> &BindGroup {
        &self.groups.bloom_up[idx]
    }

    pub fn composite_group(&self, parity: u32) -> &BindGroup {
        if parity.is_multiple_of(2) {
            &self.groups.composite_a
        } else {
            &self.groups.composite_b
        }
    }

    pub fn blit_group(&self) -> &BindGroup {
        &self.groups.blit
    }

    /// FSR EASU: читает sharpened (фаза 5).
    pub fn easu_group(&self) -> &BindGroup {
        &self.groups.easu
    }

    /// FSR RCAS: читает upscaled (фаза 5).
    pub fn rcas_group(&self) -> &BindGroup {
        &self.groups.rcas
    }
}

/// Загрузка пользовательской 2D-текстуры из библиотеки (хвост SG24e):
/// 512² RGBA, формат по источнику (цветная — sRGB с декодом на сэмпле).
fn upload_user_2d(
    device: &Device,
    queue: &Queue,
    rgba: &[u8],
    srgb: bool,
) -> (Texture, TextureView) {
    let size = crate::textures::TEXTURE_SIZE;
    let tex = device.create_texture(&TextureDescriptor {
        label: Some("sg user texture"),
        size: Extent3d {
            width: size,
            height: size,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: TextureDimension::D2,
        format: if srgb {
            TextureFormat::Rgba8UnormSrgb
        } else {
            TextureFormat::Rgba8Unorm
        },
        usage: TextureUsages::TEXTURE_BINDING | TextureUsages::COPY_DST,
        view_formats: &[],
    });
    queue.write_texture(
        wgpu::TexelCopyTextureInfo {
            texture: &tex,
            mip_level: 0,
            origin: wgpu::Origin3d::ZERO,
            aspect: wgpu::TextureAspect::All,
        },
        rgba,
        wgpu::TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(size * 4),
            rows_per_image: None,
        },
        Extent3d {
            width: size,
            height: size,
            depth_or_array_layers: 1,
        },
    );
    let view = tex.create_view(&TextureViewDescriptor::default());
    (tex, view)
}

/// Загрузка пользовательского массива (П.3a): «имя;имя;…» → слои одной
/// texture_2d_array (стороны слоёв в библиотеке одинаковы — 512²).
fn upload_user_array(
    device: &Device,
    queue: &Queue,
    layers: &[(Vec<u8>, u64, bool)],
    srgb: bool,
) -> (Texture, TextureView) {
    let size = crate::textures::TEXTURE_SIZE;
    let tex = device.create_texture(&TextureDescriptor {
        label: Some("sg user texture array"),
        size: Extent3d {
            width: size,
            height: size,
            depth_or_array_layers: layers.len() as u32,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: TextureDimension::D2,
        format: if srgb {
            TextureFormat::Rgba8UnormSrgb
        } else {
            TextureFormat::Rgba8Unorm
        },
        usage: TextureUsages::TEXTURE_BINDING | TextureUsages::COPY_DST,
        view_formats: &[],
    });
    for (i, (rgba, _, _)) in layers.iter().enumerate() {
        queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &tex,
                mip_level: 0,
                origin: wgpu::Origin3d {
                    x: 0,
                    y: 0,
                    z: i as u32,
                },
                aspect: wgpu::TextureAspect::All,
            },
            rgba,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(size * 4),
                rows_per_image: None,
            },
            Extent3d {
                width: size,
                height: size,
                depth_or_array_layers: 1,
            },
        );
    }
    let view = tex.create_view(&TextureViewDescriptor {
        dimension: Some(TextureViewDimension::D2Array),
        ..Default::default()
    });
    (tex, view)
}


/// Раскладка shadow_cull-буфера: (объём, слот) уникальны и в границах
/// буфера при любом total_slots — регрессия Sponza (104 слота > 40
/// объёмов: шаг MAX_SHADOW_VOLUMES накладывал слоты соседних каскадов).
#[test]
fn shadow_cull_layout_slots_are_unique() {
    let mesh_count = 3u64;
    let total_slots = 104u64; // Sponza: 103 секции + whole
    let size_words = shadow_cull_buffer_size(mesh_count) / 4;
    let mut seen = std::collections::HashSet::new();
    for v in 0..4u64 {
        for slot in 0..total_slots {
            let args = shadow_args_slot(v, slot, mesh_count, total_slots);
            let list = shadow_list_slot(v, slot, mesh_count, total_slots);
            // Аргументы в пределах args-региона (до базы списков).
            assert!(args + CULL_ARGS_STRIDE <= shadow_list_base(mesh_count, total_slots));
            // Списки в границах буфера и 256Б-выровнены (динамические offset'ы).
            assert!(list + SHADOW_LIST_CAP <= size_words);
            assert_eq!(list * 4 % 256, 0, "выравнивание списка");
            // Уникальность: аргументы не пересекаются со списками и между парами.
            assert!(seen.insert(("args", args)), "дубль args v{v} slot{slot}");
            assert!(seen.insert(("list", list)), "дубль list v{v} slot{slot}");
        }
    }
}

#[cfg(test)]
mod sg_user_texture_tests {
    use super::*;
    use crate::shader_graph::SgResourceClass;

    fn user_tex(name: &str, texture: &str) -> crate::shader_graph::SgResource {
        crate::shader_graph::SgResource {
            name: name.into(),
            class: SgResourceClass::SampledTexture,
            ty: "texture_2d<f32>".into(),
            group: 1,
            binding: 0,
            min_size: 0,
            values: Vec::new(),
            texture: texture.into(),
        }
    }

    /// Сбор назначений: только у SampledTexture с непустым `texture`,
    /// без дублей, из light и compute-стека вместе.
    #[test]
    fn user_texture_names_collect_unique() {
        let mut light = crate::shader_graph::ShaderGraph::new_surface("light");
        light.resources = vec![
            user_tex("noise", "assets/tex/noise.png"),
            user_tex("mask", "assets/tex/mask.png"),
            // Дубль назначения — второй раз не собирается.
            user_tex("noise2", "assets/tex/noise.png"),
            // Пустое назначение и движковый ресурс не собираются.
            user_tex("stub", ""),
        ];
        let mut compute = crate::shader_graph::ShaderGraph::new_surface("compute");
        compute.resources = vec![user_tex("mask", "assets/tex/mask.png")];
        let graphs = [&light, &compute];
        assert_eq!(
            FrameResources::user_texture_names(&graphs),
            vec![
                "assets/tex/noise.png".to_string(),
                "assets/tex/mask.png".to_string(),
            ]
        );
        assert!(FrameResources::user_texture_names(&[]).is_empty());
    }
}
