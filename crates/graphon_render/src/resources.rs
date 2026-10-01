//! Межкадровые ресурсы рендера: GBuffer-таргеты, теневой атлас, uniform-буферы,
//! пайплайны и бинд-группы. Пересоздаются только при изменении размера кадра.
//!
//! Раскладка uniform'ов зеркалит шейдеры (см. shaders/*.wgsl); размеры — константы
//! ниже, WGSL-структуры обязаны совпадать с ними побайтно.

use std::collections::HashMap;

use wgpu::{
    BindGroup, BindGroupDescriptor, BindGroupEntry, BindGroupLayout, BindGroupLayoutDescriptor,
    BindGroupLayoutEntry, BindingResource, BindingType, BlendComponent, BlendState, Buffer,
    BufferBinding, BufferBindingType, BufferDescriptor, BufferSize, BufferUsages, ColorTargetState,
    ColorWrites, CompareFunction, DepthStencilState, Device, Extent3d, FilterMode, FragmentState,
    ComputePipeline, ComputePipelineDescriptor, MultisampleState, PipelineLayoutDescriptor, PrimitiveState, RenderPipeline,
    RenderPipelineDescriptor, Sampler, SamplerBindingType, SamplerDescriptor, Queue,
    ShaderModuleDescriptor, ShaderSource, Texture, TextureDescriptor, TextureDimension,
    TextureFormat, TextureSampleType, TextureUsages, TextureView, TextureViewDescriptor,
    TextureViewDimension, VertexAttribute, VertexBufferLayout, VertexFormat, VertexState,
    VertexStepMode,
};

use crate::csm::SHADOW_ATLAS_SIZE;
use crate::draw_list::SHADOW_CASCADES;
use crate::passes::gbuffer as gbuffer_spec;
use crate::mesh::{GpuMesh, MeshId, MeshLibrary, skin_layout, vertex_layout};
use crate::shader_graph::{SgKind, ShaderGraph};
use crate::snapshot::{MAX_DECALS, MAX_INSTANCES, MAX_POINT_LIGHTS};

/// Размер Frame-uniform (см. Frame в shaders/*.wgsl):
/// 4 mat4 + 9 vec4 + 4 mat4 (csm) + prev_view_proj + taa + fog + post + shadows.
pub const FRAME_UNIFORM_SIZE: u64 = 800;
/// Uniform-массив точечного света: 32 × { vec4 pos_radius, vec4 color }.
pub const LIGHTS_UNIFORM_SIZE: u64 = (MAX_POINT_LIGHTS * 32) as u64;
/// Параметры пост-стека (Beautify-каталог): 14 × vec4 (PostParams в
/// shaders/composite.wgsl, сборка — build_post_params в stage.rs).
pub const POST_PARAMS_SIZE: u64 = 224;
/// Uniform-массив туманных объёмов: 16 × { vec4 center_radius, vec4 tint_density }.
pub const FOG_VOLUMES_UNIFORM_SIZE: u64 = (crate::snapshot::MAX_FOG_VOLUMES * 32) as u64;
/// Сетка кластеров света (фаза 3, приём Bevy): 16×16 экран × 16 слайсов глубины.
pub const CLUSTER_TILES: u32 = 16;
pub const CLUSTER_SLICES: u32 = 16;
/// Битмаски кластеров: u32 на кластер (до 32 огней).
pub const CLUSTER_BUFFER_SIZE: u64 =
    (CLUSTER_TILES * CLUSTER_TILES * CLUSTER_SLICES * 4) as u64;
/// Прокси сцены для GI-фолбэка: заголовок + сферы + OBB + узлы BVH (фаза 5).
/// Буфер растёт динамически — см. `ensure_gi_proxy_capacity`.
pub const GI_PROXY_BUFFER_SIZE: u64 = 8192;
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
/// Запись инстанса в storage-буфере: 3 mat4 + 5 vec4 (params2 = webray-
/// материалы: transmission, ior). 68 f32 = 272 байта.
pub const INSTANCE_RECORD_SIZE: u64 = 272;
/// Раскладка cull-буфера в словах u32 (зеркалит shaders/cull.wgsl) —
/// ДИНАМИЧЕСКАЯ, от фактического числа мешей библиотеки (кап снят): слово 0
/// — заголовок с mesh_count, дальше indirect-аргументы (по 8 слов на меш,
/// opaque затем прозрачные), за ними выровненные на 256 байт списки видимых.
/// Биндинг списка использует динамическое смещение
/// (min_storage_buffer_offset_alignment). Шейдер вычисляет те же базы из
/// mesh_count заголовка — расхождение формул недопустимо.
pub const CULL_ARGS_BASE: u64 = 4;
pub const CULL_ARGS_STRIDE: u64 = 8;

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
/// Аргументы forward-пасса прозрачных (n × 8 слов) сразу за opaque.
pub fn cull_trans_args_base(mesh_count: u64) -> u64 {
    CULL_ARGS_BASE + mesh_count * CULL_ARGS_STRIDE
}
/// База списков: конец trans-аргументов, поднят до кратного 64 слов (256 Б)
/// для динамических offset'ов.
pub fn cull_list_base(mesh_count: u64) -> u64 {
    (cull_trans_args_base(mesh_count) + mesh_count * CULL_ARGS_STRIDE + 63) & !63
}
/// Списки прозрачных — после opaque-списков (n × MAX_INSTANCES).
pub fn cull_trans_list_base(mesh_count: u64) -> u64 {
    cull_list_base(mesh_count) + mesh_count * MAX_INSTANCES as u64
}
/// Шейдер-графы (SG2): база региона CPU-списков граф-инстансов (в словах).
/// Слоты по GRAPH_SLOT_ENTRIES записей, выравнивание 1024 Б — годится для
/// динамических offset'ов биндинга cull.
pub fn cull_graph_words_base(mesh_count: u64) -> u64 {
    cull_trans_list_base(mesh_count) + mesh_count * MAX_INSTANCES as u64
}
/// Максимум дро-бакетов (вариант × меш × значения параметров) граф-
/// инстансов за кадр. SG8: бакет ключуется и значениями параметров
/// (params_key), бакетов стало больше — 128.
pub const MAX_GRAPH_DRAWS: usize = 128;
/// Страниц параметров под пост-цепочку (SG8): после слотов surface/glass.
pub const SG_POST_PARAM_PAGES: usize = 16;
/// Всего страниц буфера параметров графов (16 × vec4 = 256 Б каждая).
pub const SG_PARAMS_PAGES: usize = MAX_GRAPH_DRAWS + SG_POST_PARAM_PAGES;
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
    cull_trans_args_base(mesh_count) + mesh_count * CULL_ARGS_STRIDE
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
/// Декаль: model + inv_model + color_alpha.
pub const DECAL_UNIFORM_SIZE: u64 = 160;
/// Срезов по глубине в froxel-объёме тумана.
pub const FOG_SLICES: u32 = 64;
/// Экранных пикселей на фроксель по XY.
pub const FOG_TILE: u32 = 16;

/// Модули, доступные шейдерам для `#import "имя.wgsl"` (имя → исходник).
/// Общие структуры/функции живут в shaders/common.wgsl; здесь они лишь
/// вкомпиливаются в бинарник — wgpu не имеет своего include-механизма.
const SHADER_MODULES: &[(&str, &str)] = &[
    ("common.wgsl", include_str!("../../../shaders/common.wgsl")),
    ("objects.wgsl", include_str!("../../../shaders/objects.wgsl")),
    ("proxies.wgsl", include_str!("../../../shaders/proxies.wgsl")),
];

/// Разрешает директивы `#import "имя.wgsl"`: подставляет текст модуля вместо
/// строки директивы. Include-once — повторный импорт того же файла
/// пропускается (это же разрывает циклы). Раскрытие рекурсивное.
pub(crate) fn resolve_imports(src: &str) -> String {
    let mut out = String::with_capacity(src.len() * 2);
    expand_imports(src, &mut out, &mut std::collections::HashSet::new());
    out
}

fn expand_imports(src: &str, out: &mut String, seen: &mut std::collections::HashSet<&'static str>) {
    for line in src.lines() {
        let Some(name) = line.trim_start().strip_prefix("#import ") else {
            out.push_str(line);
            out.push('\n');
            continue;
        };
        let name = name.trim().trim_matches('"');
        let (module_name, module_src) = SHADER_MODULES
            .iter()
            .find(|(n, _)| *n == name)
            .unwrap_or_else(|| panic!("shader #import: неизвестный модуль {name:?}"));
        if seen.insert(module_name) {
            expand_imports(module_src, out, seen);
        }
    }
}

fn shader(device: &Device, label: &str, src: &str) -> wgpu::ShaderModule {
    let resolved = resolve_imports(src);
    device.create_shader_module(ShaderModuleDescriptor {
        label: Some(label),
        source: ShaderSource::Wgsl(std::borrow::Cow::Owned(resolved)),
    })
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
        size: Extent3d { width: size.0.max(1), height: size.1.max(1), depth_or_array_layers: 1 },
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
        size: Extent3d { width: grid.0, height: grid.1, depth_or_array_layers: grid.2 },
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
    pub gbuffer1: TextureView,
    /// Текстура gbuffer1 (диагностика: CPU-реплей SSAO).
    pub gbuffer1_tex: Texture,
    pub gbuffer2: TextureView,
    pub depth: TextureView,
    /// Текстура главной глубины (диагностика: CPU-реплей SSAO).
    pub depth_tex: Texture,
    /// SSAO (R8).
    pub ssao: TextureView,
    /// Velocity (RG16F): NDC-дельта кадра, вход TAA.
    pub velocity: TextureView,
    /// Material Mask (R32U): биты юзерских пост-эффектов (Unigine).
    pub mask: TextureView,
    /// Сцена с SSR (вход тумана).
    pub reflect: TextureView,
    /// Копия LightBuffer до стекла (сэмпл forward-пасса прозрачных —
    /// сам attachment сэмплить нельзя; обновляется блитом перед forward).
    pub scene_color: TextureView,
    /// Косинус-иррадианс SSRTGI (¼ разрешения).
    pub gi: TextureView,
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
    /// Сырой сэмпл текущего кадра — не текстура, а storage-буфер в
    /// FrameResources (`pt_sample`): текстуру нельзя записать и прочитать
    /// в одном кадре (wgpu STORAGE_WRITE_ONLY эксклюзивен).
    /// Сцена с туманом — вход TAA.
    pub fogged: TextureView,
    /// TAA ping-pong (RGBA16F ×2).
    pub taa_a: TextureView,
    pub taa_b: TextureView,
    /// Промежуточный sRGB-таргет композита (читается blit-стадией).
    pub intermediate: TextureView,
    /// Шейдер-графы (SG4): ping-pong цепочки пост-эффектов; последний граф
    /// пишет light_buffer, эти двое — промежуточные шаги.
    pub post_a: TextureView,
    pub post_b: TextureView,
    /// Bloom (пост-стек Beautify): пирамида даунсемплов ½…1/32 (d0..d4) и
    /// прогрессивный апсемпл 1/16…½ (u3..u0); композит читает up0.
    pub bloom_d0: TextureView,
    pub bloom_d1: TextureView,
    pub bloom_d2: TextureView,
    pub bloom_d3: TextureView,
    pub bloom_d4: TextureView,
    pub bloom_u0: TextureView,
    pub bloom_u1: TextureView,
    pub bloom_u2: TextureView,
    pub bloom_u3: TextureView,
    /// Lens flares (Beautify): ¼-res аддитивный пасс (anamorphic + sun).
    pub flares: TextureView,
    #[allow(dead_code)]
    keep_alive: Vec<Texture>,
}

impl RenderTargets {
    fn new(
        device: &Device,
        target_format: TextureFormat,
        internal: (u32, u32),
        full: (u32, u32),
    ) -> Self {
        let mut keep_alive = Vec::with_capacity(12);
        let mut make_at =
            |label: &str, format: TextureFormat, size: (u32, u32)| {
                let (texture, view) =
                    rt_texture(device, label, format, size, TextureUsages::empty());
                keep_alive.push(texture);
                view
            };
        // Bloom-пирамида: уровни ½, ¼, ⅛, 1/16, 1/32 внутреннего размера
        // (минимум 1×1 — мелкие окна не должны ломать создание).
        let half = (internal.0.max(2) / 2, internal.1.max(2) / 2);
        let bloom_d0 = make_at("bloom d0", gbuffer_spec::LIGHT_BUFFER_FORMAT, half);
        let bloom_d1 = make_at("bloom d1", gbuffer_spec::LIGHT_BUFFER_FORMAT, (half.0 / 2, half.1 / 2));
        let bloom_d2 = make_at("bloom d2", gbuffer_spec::LIGHT_BUFFER_FORMAT, (half.0 / 4, half.1 / 4));
        let bloom_d3 = make_at("bloom d3", gbuffer_spec::LIGHT_BUFFER_FORMAT, (half.0 / 8, half.1 / 8));
        let bloom_d4 = make_at("bloom d4", gbuffer_spec::LIGHT_BUFFER_FORMAT, (half.0 / 16, half.1 / 16));
        let bloom_u3 = make_at("bloom u3", gbuffer_spec::LIGHT_BUFFER_FORMAT, (half.0 / 8, half.1 / 8));
        let bloom_u2 = make_at("bloom u2", gbuffer_spec::LIGHT_BUFFER_FORMAT, (half.0 / 4, half.1 / 4));
        let bloom_u1 = make_at("bloom u1", gbuffer_spec::LIGHT_BUFFER_FORMAT, (half.0 / 2, half.1 / 2));
        let bloom_u0 = make_at("bloom u0", gbuffer_spec::LIGHT_BUFFER_FORMAT, half);
        let flares = make_at("lens flares", gbuffer_spec::LIGHT_BUFFER_FORMAT, (half.0 / 2, half.1 / 2));
        let mut make = |label: &str, format: TextureFormat| make_at(label, format, internal);
        let light_buffer = make("light buffer", gbuffer_spec::LIGHT_BUFFER_FORMAT);
        let gbuffer0 = make("gbuffer0", gbuffer_spec::GBUFFER_FORMATS[0]);
        // GBuffer1 напрямую: нужна ручка текстуры для дампа нормалей.
        let (gbuffer1_tex, gbuffer1) = rt_texture(
            device,
            "gbuffer1",
            gbuffer_spec::GBUFFER_FORMATS[1],
            internal,
            TextureUsages::COPY_SRC,
        );
        let gbuffer2 = make("gbuffer2", gbuffer_spec::GBUFFER_FORMATS[2]);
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
        let ssao = make("ssao", TextureFormat::R8Unorm);
        let velocity = make("velocity", gbuffer_spec::VELOCITY_FORMAT);
        let mask = make("material mask", TextureFormat::R32Uint);
        let fogged = make("fogged", gbuffer_spec::LIGHT_BUFFER_FORMAT);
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
            TextureUsages::STORAGE_BINDING,
        );
        // Апскейл-таргет — полного размера окна (фаза 5, FSR EASU).
        let upscaled = make_at("upscaled", target_format, full);
        keep_alive.push(pt_display_tex);
        keep_alive.push(pt_display_pol_a_tex);
        keep_alive.push(pt_display_pol_b_tex);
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
        // (сырой сэмпл кадра живёт буфером pt_sample в FrameResources)
        // reflect: рендер-таргет SSR и storage-запись BVH-фолбэка (фаза 5c).
        let (reflect_tex, reflect) = rt_texture(
            device,
            "reflect",
            gbuffer_spec::LIGHT_BUFFER_FORMAT,
            internal,
            TextureUsages::STORAGE_BINDING,
        );
        keep_alive.push(reflect_tex);
        // Копия сцены для сэмплирования forward-пассом стекла.
        let (scene_color_tex, scene_color) = rt_texture(
            device,
            "scene color",
            gbuffer_spec::LIGHT_BUFFER_FORMAT,
            internal,
            TextureUsages::RENDER_ATTACHMENT,
        );
        keep_alive.push(scene_color_tex);
        // GI: ¼-разрешение (замыкание make уже неактивно).
        let (gi, gi_applied) = {
            let (gi_tex, gi_view) = rt_texture(
                device,
                "gi irradiance",
                gbuffer_spec::LIGHT_BUFFER_FORMAT,
                (internal.0.max(4) / 4, internal.1.max(4) / 4),
                TextureUsages::empty(),
            );
            let (ap_tex, ap_view) = rt_texture(
                device,
                "gi applied",
                gbuffer_spec::LIGHT_BUFFER_FORMAT,
                internal,
                TextureUsages::empty(),
            );
            keep_alive.push(gi_tex);
            keep_alive.push(ap_tex);
            (gi_view, ap_view)
        };
        Self {
            size: internal,
            full_size: full,
            light_buffer,
            gbuffer0,
            gbuffer1,
            gbuffer1_tex,
            gbuffer2,
            depth,
            depth_tex,
            ssao,
            velocity,
            mask,
            reflect,
            scene_color,
            gi,
            gi_applied,
            fogged,
            taa_a,
            taa_b,
            intermediate,
            post_a,
            post_b,
            bloom_d0,
            bloom_d1,
            bloom_d2,
            bloom_d3,
            bloom_d4,
            bloom_u0,
            bloom_u1,
            bloom_u2,
            bloom_u3,
            flares,
            sharpened,
            upscaled,
            ssr_miss,
            shadow_vis,
            shadow_hist_a,
            shadow_hist_b,
            pt_display,
            pt_display_pol_a,
            pt_display_pol_b,
            pt_depth_hist,
            pt_depth_hist_tex,
            keep_alive,
        }
    }
}

/// Бинд-группы, зависящие от таргетов (пересоздаются вместе с ними).
struct RtGroups {
    light_a: BindGroup,
    light_b: BindGroup,
    sky: BindGroup,
    ssao: BindGroup,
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
    /// Bloom (Beautify): down — [0,1] выход TAA по паритету, [2..5] мипы
    /// d0..d3; up — (узкий слой, слой своего размера) для up3..up0.
    bloom_down: [BindGroup; 6],
    bloom_up: [BindGroup; 4],
    /// Автоэкспозиция: [0] пари 0 (src taa_b), [1] пари 1 (src taa_a).
    exposure: [BindGroup; 2],
    /// DoF: [0] пари 0, [1] пари 1.
    dof: [BindGroup; 2],
    /// Lens flares: [0] пари 0, [1] пари 1.
    flares: [BindGroup; 2],
}

/// Лейауты для пересборки rt-групп.
struct RtLayouts<'a> {
    light: &'a BindGroupLayout,
    sky: &'a BindGroupLayout,
    composite: &'a BindGroupLayout,
    blit: &'a BindGroupLayout,
    ssao: &'a BindGroupLayout,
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
}

/// Скомпилированный surface-вариант шейдер-графа (SG2). Ошибка валидации
/// не роняет кадр: вариант рисуется дефолтным gbuffer-пайплайном, текст —
/// в панель редактора.
pub(crate) struct SurfaceVariant {
    pub uid: u64,
    /// Хэш набора статических значений (SG11b): 0 — дефолты.
    pub static_key: u64,
    pub kind: SgKind,
    pub error: Option<String>,
    pub gbuffer: Option<RenderPipeline>,
    pub gbuffer_skinned: Option<RenderPipeline>,
    /// Forward-пайплайн стекла (SG3; только у графов kind == Glass).
    pub glass: Option<RenderPipeline>,
    /// Fullscreen-пайплайн пост-эффекта (SG4; kind == Post).
    pub post: Option<RenderPipeline>,
}

/// Один дро граф-инстансов (SG2): CPU-список в слоте хвоста cull-буфера.
#[derive(Clone, Copy, Debug)]
pub(crate) struct GraphDraw {
    /// Индекс в surface_variants.
    pub variant: usize,
    pub mesh: u32,
    /// Байт-смещение слота списка — динамический offset биндинга cull.
    pub byte_offset: u32,
    /// Байт-смещение страницы параметров (SG8) — динамический offset
    /// биндинга sg_params.
    pub params_offset: u32,
    pub count: u32,
}

/// MRT-цели gbuffer-пайплайна (общие дефолтному пути и surface-вариантам).
fn gbuffer_target_states() -> [Option<ColorTargetState>; 6] {
    [
        Some(ColorTargetState { format: gbuffer_spec::LIGHT_BUFFER_FORMAT, blend: None, write_mask: ColorWrites::ALL }),
        Some(ColorTargetState { format: gbuffer_spec::GBUFFER_FORMATS[0], blend: None, write_mask: ColorWrites::ALL }),
        Some(ColorTargetState { format: gbuffer_spec::GBUFFER_FORMATS[1], blend: None, write_mask: ColorWrites::ALL }),
        Some(ColorTargetState { format: gbuffer_spec::GBUFFER_FORMATS[2], blend: None, write_mask: ColorWrites::ALL }),
        Some(ColorTargetState { format: gbuffer_spec::VELOCITY_FORMAT, blend: None, write_mask: ColorWrites::ALL }),
        Some(ColorTargetState { format: TextureFormat::R32Uint, blend: None, write_mask: ColorWrites::ALL }),
    ]
}

/// FNV-1a по байтам (каноничная реализация — [`crate::hash::fnv1a`]).
fn fnv1a(data: &str) -> u64 {
    crate::hash::fnv1a(data.as_bytes())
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
    #[allow(dead_code)]
    bgl_light: BindGroupLayout,
    bgl_sky: BindGroupLayout,
    bgl_composite: BindGroupLayout,
    bgl_bloom: BindGroupLayout,
    bgl_exposure: BindGroupLayout,
    bgl_dof: BindGroupLayout,
    bgl_flares: BindGroupLayout,
    bgl_blit: BindGroupLayout,
    #[allow(dead_code)]
    bgl_sg_post: BindGroupLayout,
    bgl_ssao: BindGroupLayout,
    bgl_taa: BindGroupLayout,
    #[allow(dead_code)]
    #[allow(dead_code)]
    bgl_decal: BindGroupLayout, // используется decal_pipeline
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
    /// Оверлей редактора (этап 3): инвертированный хулл выделенного.
    pub outline_pipeline: RenderPipeline,
    /// Сетка земли редактора (этап 24a): CPU-линии, read-only глубина.
    pub grid_pipeline: RenderPipeline,
    /// Вершины сетки (pos+color), перезаписываются каждый кадр из render().
    pub grid_vertex_buffer: Buffer,
    /// Число вершин текущего кадра (0 — пасс не рисует).
    pub grid_vertex_count: u32,
    /// Ёмкость `grid_vertex_buffer` в f32; растёт при необходимости.
    grid_vertex_capacity: u64,
    pub light_pipeline: RenderPipeline,
    pub sky_pipeline: RenderPipeline,
    pub composite_pipeline: RenderPipeline,
    pub blit_pipeline: RenderPipeline,
    pub ssao_pipeline: RenderPipeline,
    pub taa_pipeline: RenderPipeline,
    pub bloom_down0_pipeline: RenderPipeline,
    pub bloom_down_pipeline: RenderPipeline,
    pub bloom_up_pipeline: RenderPipeline,
    pub exposure_pipeline: ComputePipeline,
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
    /// FSR 1.0 (фаза 5): апскейл EASU и шарпенинг RCAS.
    pub easu_pipeline: RenderPipeline,
    pub rcas_pipeline: RenderPipeline,
    /// Мягкие тени Tiny Glade (фаза 5b): марч и накопление.
    pub shadow_march_pipeline: RenderPipeline,
    pub shadow_taa_pipeline: RenderPipeline,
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
    pub exposure_buffer: Buffer,
    pub cluster_buffer: Buffer,
    pub gi_proxy_buffer: Buffer,
    /// Вместимость gi_proxy_buffer (байт); растёт по требованию.
    gi_proxy_capacity: u64,
    /// Палитра joint-матриц скиннинга (этап 13c): компактный блок на
    /// анимированный инстанс, base блока — в Object.info.y.
    pub skin_palette_buffer: Buffer,
    /// Вместимость палитры (матриц); растёт по требованию.
    skin_palette_capacity: u64,
    pub instances_buffer: Buffer,
    pub cull_buffer: Buffer,
    /// Вместимость cull-буфера и слотов теней в мешах; растёт с библиотекой
    /// (`ensure_cull_capacity`).
    cull_capacity: u64,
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
    decal_buffers: Vec<Buffer>,
    decal_groups: Vec<BindGroup>,
    shadow_vp_buffers: Vec<Buffer>,
    shadow_mesh_ids: Buffer,
    shadow_vp_groups: Vec<BindGroup>,

    pub shadow_atlas: Texture,
    pub shadow_atlas_view: TextureView,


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

    pub rt: RenderTargets,
    groups: RtGroups,
    target_format: TextureFormat,
}

impl FrameResources {
    pub fn new(
        device: &Device,
        target_format: TextureFormat,
        size: (u32, u32),
        full: (u32, u32),
    ) -> Self {
        // --- Лейауты -----------------------------------------------------
        let bgl_frame = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("bgl frame"),
            entries: &[
                BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                    ty: BindingType::Buffer {
                        ty: BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: BufferSize::new(FRAME_UNIFORM_SIZE),
                    },
                    count: None,
                },
                BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: BindingType::Buffer {
                        ty: BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: BufferSize::new(LIGHTS_UNIFORM_SIZE),
                    },
                    count: None,
                },
                // Кластерные битмаски света; лишний для остальных шейдеров
                // биндинг в лейауте допустим (naga требует покрытия, не 1:1).
                BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: BindingType::Buffer {
                        ty: BufferBindingType::Storage { read_only: true },
                        has_dynamic_offset: false,
                        min_binding_size: BufferSize::new(4),
                    },
                    count: None,
                },
                // Альбедо-текстуры материалов (этап 7b): массив слоёв + сэмплер.
                BindGroupLayoutEntry {
                    binding: 3,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2Array,
                        multisampled: false,
                    },
                    count: None,
                },
                BindGroupLayoutEntry {
                    binding: 4,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
                // Параметры пост-стека (Beautify): единый буфер всех пассов.
                BindGroupLayoutEntry {
                    binding: 5,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: BindingType::Buffer {
                        ty: BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: BufferSize::new(POST_PARAMS_SIZE),
                    },
                    count: None,
                },
                // NB: теневой атлас (SG12) не здесь — лимит
                // max_sampled_textures_per_shader_stage (16) считается по
                // ЛЕЙАУТУ; +1 к bgl_frame ломает чужие пассы. Атлас живёт в
                // bgl_geometry_sg (только у SG-вариантов).
            ],
        });

        // Тот же Frame-uniform для compute-стадий (fog scatter).
        let bgl_frame_compute = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("bgl frame compute"),
            entries: &[
                BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: BindingType::Buffer {
                        ty: BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: BufferSize::new(FRAME_UNIFORM_SIZE),
                    },
                    count: None,
                },
                BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: BindingType::Buffer {
                        ty: BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: BufferSize::new(LIGHTS_UNIFORM_SIZE),
                    },
                    count: None,
                },
                BindGroupLayoutEntry {
                    binding: 5,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: BindingType::Buffer {
                        ty: BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: BufferSize::new(POST_PARAMS_SIZE),
                    },
                    count: None,
                },
            ],
        });

        // Геометрия (фаза 5): storage-инстансы + cull-буфер для vertex-пуллинга.
        let bgl_geometry = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("bgl geometry"),
            entries: &[
                BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                    ty: BindingType::Buffer {
                        ty: BufferBindingType::Storage { read_only: true },
                        has_dynamic_offset: false,
                        min_binding_size: BufferSize::new(INSTANCE_RECORD_SIZE),
                    },
                    count: None,
                },
                BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                    ty: BindingType::Buffer {
                        ty: BufferBindingType::Storage { read_only: true },
                        // Смещение на регион списка видимого меша.
                        has_dynamic_offset: true,
                        min_binding_size: BufferSize::new(4),
                    },
                    count: None,
                },
                // Палитра скиннинга (этап 13c): base блока инстанса — в
                // Object.info.y; статичные шейдеры биндинг не объявляют.
                BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::VERTEX,
                    ty: BindingType::Buffer {
                        ty: BufferBindingType::Storage { read_only: true },
                        has_dynamic_offset: false,
                        min_binding_size: BufferSize::new(64),
                    },
                    count: None,
                },
            ],
        });

        // Тот же набор + страница параметров графов (SG8, b3): layout
        // ТОЛЬКО surface-вариантов — дефолтный путь (и тени, чей layout
        // делит bgl_geometry) не получает лишний биндинг.
        let bgl_geometry_sg = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("bgl geometry sg"),
            entries: &[
                BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                    ty: BindingType::Buffer {
                        ty: BufferBindingType::Storage { read_only: true },
                        has_dynamic_offset: false,
                        min_binding_size: BufferSize::new(INSTANCE_RECORD_SIZE),
                    },
                    count: None,
                },
                BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                    ty: BindingType::Buffer {
                        ty: BufferBindingType::Storage { read_only: true },
                        // Смещение на регион списка видимого меша.
                        has_dynamic_offset: true,
                        min_binding_size: BufferSize::new(4),
                    },
                    count: None,
                },
                BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::VERTEX,
                    ty: BindingType::Buffer {
                        ty: BufferBindingType::Storage { read_only: true },
                        has_dynamic_offset: false,
                        min_binding_size: BufferSize::new(64),
                    },
                    count: None,
                },
                BindGroupLayoutEntry {
                    binding: 3,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: BindingType::Buffer {
                        ty: BufferBindingType::Uniform,
                        has_dynamic_offset: true,
                        min_binding_size: BufferSize::new(
                            crate::shader_graph::SG_PARAMS_PAGE_FLOATS as u64 * 4,
                        ),
                    },
                    count: None,
                },
                // Теневой атлас (SG12): декларируют только SG-варианты с
                // нодой shadow-atten (инжект shader_graph::SG_SHADOW_DECLS).
                // Лейаутовый лимит сэмпл-текстур — см. NB в bgl_frame.
                BindGroupLayoutEntry {
                    binding: 6,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: BindingType::Texture {
                        sample_type: TextureSampleType::Depth,
                        view_dimension: TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                BindGroupLayoutEntry {
                    binding: 7,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });

        // Тот же набор с записью для compute-куллинга.
        let bgl_cull_compute = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("bgl cull compute"),
            entries: &[
                BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: BindingType::Buffer {
                        ty: BufferBindingType::Storage { read_only: true },
                        has_dynamic_offset: false,
                        min_binding_size: BufferSize::new(INSTANCE_RECORD_SIZE),
                    },
                    count: None,
                },
                BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: BindingType::Buffer {
                        ty: BufferBindingType::Storage { read_only: false },
                        has_dynamic_offset: false,
                        min_binding_size: BufferSize::new(4),
                    },
                    count: None,
                },
            ],
        });

        let bgl_shadow_vp = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("bgl shadow vp"),
            entries: &[
                BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::VERTEX,
                    ty: BindingType::Buffer {
                        ty: BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: BufferSize::new(SHADOW_VP_SIZE),
                    },
                    count: None,
                },
                // id рисуемого меша (динамический оффсет, слоты по 256 Б):
                // без фильтра в vs_shadow каждый меш рисовался с матрицей
                // КАЖДОГО инстанса — гигантские «линзы»-блокеры в атласе.
                BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::VERTEX,
                    ty: BindingType::Buffer {
                        ty: BufferBindingType::Uniform,
                        has_dynamic_offset: true,
                        min_binding_size: BufferSize::new(16),
                    },
                    count: None,
                },
            ],
        });

        let color_tex = |binding: u32, filterable: bool| BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: BindingType::Texture {
                sample_type: TextureSampleType::Float { filterable },
                view_dimension: TextureViewDimension::D2,
                multisampled: false,
            },
            count: None,
        };
        let depth_tex = |binding: u32| BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: BindingType::Texture {
                sample_type: TextureSampleType::Depth,
                view_dimension: TextureViewDimension::D2,
                multisampled: false,
            },
            count: None,
        };
        let depth_tex_compute = |binding: u32| BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::COMPUTE,
            ty: BindingType::Texture {
                sample_type: TextureSampleType::Depth,
                view_dimension: TextureViewDimension::D2,
                multisampled: false,
            },
            count: None,
        };

        let bgl_light = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("bgl light pass"),
            entries: &[
                color_tex(0, true),
                color_tex(1, true),
                color_tex(2, true),
                depth_tex(3),
                depth_tex(4),
                BindGroupLayoutEntry {
                    binding: 5,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: BindingType::Sampler(SamplerBindingType::Filtering),
                    count: None,
                },
                // Накопленная видимость теней (фаза 5b), экранное разрешение.
                BindGroupLayoutEntry {
                    binding: 6,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: BindingType::Texture {
                        sample_type: TextureSampleType::Float { filterable: true },
                        view_dimension: TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                color_tex(7, true), // ssao
            ],
        });

        let bgl_sky = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("bgl sky"),
            entries: &[depth_tex(0)],
        });

        let bgl_composite = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("bgl composite"),
            entries: &[
                color_tex(0, true),
                depth_tex(1),
                color_tex(2, true),
                color_tex(3, true),
                color_tex(4, true),
                BindGroupLayoutEntry {
                    binding: 5,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: BindingType::Sampler(SamplerBindingType::Filtering),
                    count: None,
                },
                color_tex(6, true),  // ssao
                color_tex(7, true),  // velocity
                color_tex(9, true),  // gi (¼ res)
                color_tex(10, true), // shadow_vis (накопленное поле теней)
                color_tex(11, true), // pt_display (HDR-среднее path tracer'а)
                color_tex(12, true), // gi_applied (сцена + indirect, полное разрешение)
                color_tex(14, true), // pt_display_pol_b (пост-полировка, флаг shadows.w)
                color_tex(16, true), // bloom up0 (½-res, пост-стек Beautify)
                color_tex(18, true), // lens flares (¼-res, адд до тонмапа)
                BindGroupLayoutEntry {
                    binding: 17,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: BindingType::Buffer {
                        ty: BufferBindingType::Storage { read_only: true },
                        has_dynamic_offset: false,
                        min_binding_size: BufferSize::new(16),
                    },
                    count: None,
                },
                BindGroupLayoutEntry {
                    binding: 8,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: BindingType::Texture {
                        sample_type: TextureSampleType::Uint,
                        view_dimension: TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
            ],
        });

        let bgl_blit = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("bgl blit"),
            // группа 1: только текстура+сэмплер (uniform идёт группой 0)
            entries: &[
                color_tex(0, true),
                BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: BindingType::Sampler(SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });

        // Шейдер-графы (SG4): входы пост-пасса — цвет, глубина, сэмплер,
        // альбедо-массив (зеркалит shaders/post_graph.wgsl).
        let bgl_sg_post = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("bgl sg post"),
            entries: &[
                color_tex(0, true), // scene_color
                depth_tex(1),       // g_depth
                BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: BindingType::Sampler(SamplerBindingType::Filtering),
                    count: None,
                },
                BindGroupLayoutEntry {
                    binding: 3,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: BindingType::Texture {
                        sample_type: TextureSampleType::Float { filterable: true },
                        view_dimension: TextureViewDimension::D2Array,
                        multisampled: false,
                    },
                    count: None,
                },
                // Страница параметров пост-графа (SG8): layout биндит буфер
                // один на все страницы, offset выбирает draw (пост-цепочка).
                BindGroupLayoutEntry {
                    binding: 4,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: BindingType::Buffer {
                        ty: BufferBindingType::Uniform,
                        has_dynamic_offset: true,
                        min_binding_size: BufferSize::new(
                            crate::shader_graph::SG_PARAMS_PAGE_FLOATS as u64 * 4,
                        ),
                    },
                    count: None,
                },
            ],
        });

        let bgl_ssao = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("bgl ssao"),
            entries: &[
                depth_tex(0),
                color_tex(1, true),
                BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: BindingType::Sampler(SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });

        let bgl_taa = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("bgl taa"),
            entries: &[
                color_tex(0, true),
                color_tex(1, true),
                BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: BindingType::Sampler(SamplerBindingType::Filtering),
                    count: None,
                },
                depth_tex(3),
                color_tex(4, true), // velocity
            ],
        });

        // Bloom (Beautify): источник + слой ре-адда + сэмплер (общая для
        // down/up-пассов; down-пассы биндят src в оба слота).
        let bgl_bloom = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("bgl bloom"),
            entries: &[
                color_tex(0, true),
                color_tex(1, true),
                BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: BindingType::Sampler(SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });

        // Автоэкспозиция: TAA-выход + сэмплер + состояние (storage rw).
        let bgl_exposure = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("bgl exposure"),
            entries: &[
                BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: BindingType::Texture {
                        sample_type: TextureSampleType::Float { filterable: true },
                        view_dimension: TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: BindingType::Sampler(SamplerBindingType::Filtering),
                    count: None,
                },
                BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: BindingType::Buffer {
                        ty: BufferBindingType::Storage { read_only: false },
                        has_dynamic_offset: false,
                        min_binding_size: BufferSize::new(16),
                    },
                    count: None,
                },
            ],
        });

        // DoF v1: выход TAA + главная глубина + сэмплер.
        let bgl_dof = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("bgl dof"),
            entries: &[
                color_tex(0, true),
                depth_tex(1),
                BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: BindingType::Sampler(SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });

        // Lens flares: выход TAA + глубина + сэмплер.
        let bgl_flares = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("bgl flares"),
            entries: &[
                color_tex(0, true),
                depth_tex(1),
                BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: BindingType::Sampler(SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });

        let bgl_decal = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("bgl decal"),
            entries: &[BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                ty: BindingType::Buffer {
                    ty: BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: BufferSize::new(DECAL_UNIFORM_SIZE),
                },
                count: None,
            }],
        });

        let bgl_fog_scatter = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("bgl fog scatter"),
            entries: &[
                BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: BindingType::StorageTexture {
                        access: wgpu::StorageTextureAccess::WriteOnly,
                        format: gbuffer_spec::LIGHT_BUFFER_FORMAT,
                        view_dimension: TextureViewDimension::D3,
                    },
                    count: None,
                },
                depth_tex_compute(1),
                BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: BindingType::Sampler(SamplerBindingType::Comparison),
                    count: None,
                },
                BindGroupLayoutEntry {
                    binding: 3,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: BindingType::Buffer {
                        ty: BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: BufferSize::new(FOG_VOLUMES_UNIFORM_SIZE),
                    },
                    count: None,
                },
            ],
        });

        let bgl_fog_apply = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("bgl fog apply"),
            entries: &[
                BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: BindingType::Texture {
                        sample_type: TextureSampleType::Float { filterable: true },
                        view_dimension: TextureViewDimension::D3,
                        multisampled: false,
                    },
                    count: None,
                },
                BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: BindingType::Sampler(SamplerBindingType::Filtering),
                    count: None,
                },
                depth_tex(2),
                color_tex(3, true),
            ],
        });

        let bgl_ssr = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("bgl ssr"),
            entries: &[
                color_tex(0, true), // scene (light_buffer)
                depth_tex(1),
                color_tex(2, true), // normal+rough
                color_tex(3, true), // metal/f0
                BindGroupLayoutEntry {
                    binding: 4,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: BindingType::Sampler(SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });

        let bgl_cas = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("bgl cas"),
            entries: &[
                color_tex(0, true),
                BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: BindingType::Sampler(SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });

        // FSR 1.0 (фаза 5): EASU читает текстуру сэмплером, RCAS — texelFetch.
        let bgl_easu = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("bgl easu"),
            entries: &[
                color_tex(0, true),
                BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: BindingType::Sampler(SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });
        let bgl_rcas = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("bgl rcas"),
            entries: &[color_tex(0, true)],
        });

        // Мягкие тени Tiny Glade (фаза 5b): марч читает атлас, TAA — массивы.
        let bgl_shadow_march = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("bgl shadow march"),
            entries: &[
                depth_tex(0),       // главная глубина (приёмник)
                depth_tex(1),       // теневой атлас (поле блокеров)
                color_tex(2, true), // нормали (normal-offset приёмника)
                BindGroupLayoutEntry {
                    binding: 3,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: BindingType::Sampler(SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });
        let bgl_shadow_taa = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("bgl shadow taa"),
            entries: &[
                color_tex(0, true), // сырая видимость марча
                color_tex(1, true), // история (prev)
                depth_tex(2),
                BindGroupLayoutEntry {
                    binding: 3,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: BindingType::Sampler(SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });

        let bgl_gi_trace = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("bgl gi trace"),
            entries: &[
                color_tex(0, true), // scene (reflect)
                depth_tex(1),
                color_tex(2, true), // normal+rough
                BindGroupLayoutEntry {
                    binding: 3,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: BindingType::Sampler(SamplerBindingType::Filtering),
                    count: None,
                },
                BindGroupLayoutEntry {
                    // Прокси-сцена: слот общий с ssr_fallback — объявление
                    // буфера живёт в shaders/proxies.wgsl (binding 9).
                    binding: 9,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: BindingType::Buffer {
                        ty: BufferBindingType::Storage { read_only: true },
                        has_dynamic_offset: false,
                        min_binding_size: BufferSize::new(16),
                    },
                    count: None,
                },
            ],
        });

        // SSR-фолбэк (фаза 5c): компакция промахов + трасса по прокси-BVH.
        let compute_tex = |binding: u32, filterable: bool| BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::COMPUTE,
            ty: BindingType::Texture {
                sample_type: TextureSampleType::Float { filterable },
                view_dimension: TextureViewDimension::D2,
                multisampled: false,
            },
            count: None,
        };
        let bgl_ssr_fallback = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("bgl ssr fallback"),
            entries: &[
                compute_tex(0, false), // маска промахов
                BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: BindingType::Buffer {
                        ty: BufferBindingType::Storage { read_only: false },
                        has_dynamic_offset: false,
                        min_binding_size: BufferSize::new(4),
                    },
                    count: None,
                },
                compute_tex(2, true), // scene (LightBuffer)
                BindGroupLayoutEntry {
                    binding: 3,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: BindingType::Texture {
                        sample_type: TextureSampleType::Depth,
                        view_dimension: TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                compute_tex(4, true), // нормали+roughness
                compute_tex(5, true), // metal/f0
                BindGroupLayoutEntry {
                    // Прокси-сцена: слот общий с gi_trace — объявление
                    // буфера живёт в shaders/proxies.wgsl (binding 9).
                    binding: 9,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: BindingType::Buffer {
                        ty: BufferBindingType::Storage { read_only: true },
                        has_dynamic_offset: false,
                        min_binding_size: BufferSize::new(16),
                    },
                    count: None,
                },
                BindGroupLayoutEntry {
                    binding: 7,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: BindingType::StorageTexture {
                        access: wgpu::StorageTextureAccess::WriteOnly,
                        format: gbuffer_spec::LIGHT_BUFFER_FORMAT,
                        view_dimension: TextureViewDimension::D2,
                    },
                    count: None,
                },
                BindGroupLayoutEntry {
                    binding: 8,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: BindingType::Sampler(SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });

        let bgl_gi_apply = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("bgl gi apply"),
            entries: &[
                color_tex(0, true), // scene (reflect)
                color_tex(1, true), // gi ¼
                color_tex(2, true), // albedo
                depth_tex(3),
                BindGroupLayoutEntry {
                    binding: 4,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: BindingType::Sampler(SamplerBindingType::Filtering),
                    count: None,
                },
                color_tex(5, true), // нормали+roughness (BRDF-lobe радиус)
                color_tex(6, true), // SSAO (гид денойзера)
                color_tex(7, true), // gbuffer2 (shading model, SG12)
            ],
        });

        // Path tracer (фаза 5d): compute — accum read_write, HDR-таргет write,
        // прокси на слоте 9 (конвенция proxies.wgsl).
        let bgl_pt = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("bgl pathtrace"),
            entries: &[
                BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: BindingType::Buffer {
                        ty: BufferBindingType::Storage { read_only: false },
                        has_dynamic_offset: false,
                        min_binding_size: BufferSize::new(16),
                    },
                    count: None,
                },
                BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: BindingType::StorageTexture {
                        access: wgpu::StorageTextureAccess::WriteOnly,
                        format: TextureFormat::Rgba16Float,
                        view_dimension: TextureViewDimension::D2,
                    },
                    count: None,
                },
                BindGroupLayoutEntry {
                    // Прокси-сцена: слот общий с gi_trace/ssr_fallback —
                    // объявление буфера живёт в shaders/proxies.wgsl.
                    binding: 9,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: BindingType::Buffer {
                        ty: BufferBindingType::Storage { read_only: true },
                        has_dynamic_offset: false,
                        min_binding_size: BufferSize::new(16),
                    },
                    count: None,
                },
                depth_tex_compute(3),  // главная глубина (приёмник/валидация)
                compute_tex(4, false), // gbuffer0: albedo
                compute_tex(5, false), // gbuffer1: нормаль+roughness
                // Сырой сэмпл кадра — storage-буфер: буфер, в отличие от
                // текстуры, допустимо читать и писать в одном кадре.
                BindGroupLayoutEntry {
                    binding: 6,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: BindingType::Buffer {
                        ty: BufferBindingType::Storage { read_only: false },
                        has_dynamic_offset: false,
                        min_binding_size: BufferSize::new(16),
                    },
                    count: None,
                },
                compute_tex(7, true), // velocity (RG16F)
                depth_tex_compute(11), // история глубины прошлого кадра (валидация cs_resolve)
                // Выход resolve'а (ping-pong: читаем accum, пишем accum_out).
                BindGroupLayoutEntry {
                    binding: 10,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: BindingType::Buffer {
                        ty: BufferBindingType::Storage { read_only: false },
                        has_dynamic_offset: false,
                        min_binding_size: BufferSize::new(16),
                    },
                    count: None,
                },
                // Вторые моменты сэмплов (ping-pong синхронно с 0/10):
                // σ распределения пикселя для статистического теста истории.
                BindGroupLayoutEntry {
                    binding: 12,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: BindingType::Buffer {
                        ty: BufferBindingType::Storage { read_only: false },
                        has_dynamic_offset: false,
                        min_binding_size: BufferSize::new(16),
                    },
                    count: None,
                },
                BindGroupLayoutEntry {
                    binding: 13,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: BindingType::Buffer {
                        ty: BufferBindingType::Storage { read_only: false },
                        has_dynamic_offset: false,
                        min_binding_size: BufferSize::new(16),
                    },
                    count: None,
                },
                // Денойзнутый сэмпл кадра (выход цепочки cs_filter) — вход
                // cs_resolve. Всегда pt_filter_b: фильтр-цепочка заканчивается
                // в b и при 4 итерациях, и в identity-режиме.
                BindGroupLayoutEntry {
                    binding: 14,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: BindingType::Buffer {
                        ty: BufferBindingType::Storage { read_only: true },
                        has_dynamic_offset: false,
                        min_binding_size: BufferSize::new(16),
                    },
                    count: None,
                },
            ],
        });

        // Денойз à-trous (группа фильтра): вход/выход-буферы, GBuffer для
        // edge-stopping весов, params (шаг итерации). Флаг денойза живёт в
        // frame.shadows.w — params пишутся один раз при создании (шаги —
        // константы), а флаг меняется в рантайме без пересборки групп.
        let bgl_pt_filter = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("bgl pathtrace filter"),
            entries: &[
                // Номера 15..20 — не пересекаются с bgl_pt в том же @group(1).
                BindGroupLayoutEntry {
                    binding: 15,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: BindingType::Buffer {
                        ty: BufferBindingType::Storage { read_only: true },
                        has_dynamic_offset: false,
                        min_binding_size: BufferSize::new(16),
                    },
                    count: None,
                },
                BindGroupLayoutEntry {
                    binding: 16,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: BindingType::Buffer {
                        ty: BufferBindingType::Storage { read_only: false },
                        has_dynamic_offset: false,
                        min_binding_size: BufferSize::new(16),
                    },
                    count: None,
                },
                depth_tex_compute(17), // главная глубина (edge stop по глубине)
                compute_tex(18, false), // gbuffer0: albedo (демодуляция цвета)
                compute_tex(19, false), // gbuffer1: нормаль (edge stop)
                BindGroupLayoutEntry {
                    binding: 20,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: BindingType::Buffer {
                        ty: BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: BufferSize::new(16),
                    },
                    count: None,
                },
                // Дисперсия/среднее истории того же паритета (SVGF-вес).
                BindGroupLayoutEntry {
                    binding: 21,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: BindingType::Buffer {
                        ty: BufferBindingType::Storage { read_only: true },
                        has_dynamic_offset: false,
                        min_binding_size: BufferSize::new(16),
                    },
                    count: None,
                },
                BindGroupLayoutEntry {
                    binding: 22,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: BindingType::Buffer {
                        ty: BufferBindingType::Storage { read_only: true },
                        has_dynamic_offset: false,
                        min_binding_size: BufferSize::new(16),
                    },
                    count: None,
                },
            ],
        });

        // Пост-полировка накопителя (этап B): вход-текстура (pt_display или
        // pol_a), выход-storage pol, GBuffer для весов, params (шаг 4/8).
        let bgl_pt_post = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("bgl pathtrace post"),
            entries: &[
                BindGroupLayoutEntry {
                    binding: 23,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: BindingType::Texture {
                        sample_type: TextureSampleType::Float { filterable: false },
                        view_dimension: TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                BindGroupLayoutEntry {
                    binding: 24,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: BindingType::StorageTexture {
                        access: wgpu::StorageTextureAccess::WriteOnly,
                        format: TextureFormat::Rgba16Float,
                        view_dimension: TextureViewDimension::D2,
                    },
                    count: None,
                },
                depth_tex_compute(25),  // главная глубина
                compute_tex(26, false), // gbuffer0: albedo
                compute_tex(27, false), // gbuffer1: нормаль
                BindGroupLayoutEntry {
                    binding: 28,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: BindingType::Buffer {
                        ty: BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: BufferSize::new(16),
                    },
                    count: None,
                },
            ],
        });

        // Аддитивное применение непрямого света (indirect_apply.wgsl).
        let bgl_indirect_apply = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("bgl indirect apply"),
            entries: &[
                color_tex(0, true), // pt_display (накопленное непрямое)
                depth_tex(1),
                color_tex(3, true), // pt_display_pol_b (пост-полировка, shadows.w)
                BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: BindingType::Sampler(SamplerBindingType::Filtering),
                    count: None,
                },
                color_tex(4, true), // gbuffer2 (shading model, SG12)
            ],
        });

        // Стекло (forward-пасс прозрачных): инстансы, trans-список (динамич.
        // offset), копия сцены, глубина, сэмплер.
        let bgl_glass = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("bgl glass"),
            entries: &[
                BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                    ty: BindingType::Buffer {
                        ty: BufferBindingType::Storage { read_only: true },
                        has_dynamic_offset: false,
                        min_binding_size: BufferSize::new(INSTANCE_RECORD_SIZE),
                    },
                    count: None,
                },
                BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                    ty: BindingType::Buffer {
                        ty: BufferBindingType::Storage { read_only: true },
                        has_dynamic_offset: true,
                        min_binding_size: BufferSize::new(4),
                    },
                    count: None,
                },
                color_tex(2, true), // scene_color
                depth_tex(3),
                BindGroupLayoutEntry {
                    binding: 4,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: BindingType::Sampler(SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });

        // Стекло SG-вариантов (SG8): то же + страница параметров (b5).
        // Дефолтный glass-пайплайн остаётся на bgl_glass без лишнего
        // биндинга.
        let bgl_glass_sg = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("bgl glass sg"),
            entries: &[
                BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                    ty: BindingType::Buffer {
                        ty: BufferBindingType::Storage { read_only: true },
                        has_dynamic_offset: false,
                        min_binding_size: BufferSize::new(INSTANCE_RECORD_SIZE),
                    },
                    count: None,
                },
                BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                    ty: BindingType::Buffer {
                        ty: BufferBindingType::Storage { read_only: true },
                        has_dynamic_offset: true,
                        min_binding_size: BufferSize::new(4),
                    },
                    count: None,
                },
                color_tex(2, true), // scene_color
                depth_tex(3),
                BindGroupLayoutEntry {
                    binding: 4,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: BindingType::Sampler(SamplerBindingType::Filtering),
                    count: None,
                },
                BindGroupLayoutEntry {
                    binding: 5,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: BindingType::Buffer {
                        ty: BufferBindingType::Uniform,
                        has_dynamic_offset: true,
                        min_binding_size: BufferSize::new(
                            crate::shader_graph::SG_PARAMS_PAGE_FLOATS as u64 * 4,
                        ),
                    },
                    count: None,
                },
            ],
        });

        // Частицы (этап 17): записи + uniform системы (динамический offset)
        // + глубина для мягких частиц.
        let bgl_particles = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("bgl particles"),
            entries: &[
                BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::VERTEX,
                    ty: BindingType::Buffer {
                        ty: BufferBindingType::Storage { read_only: true },
                        has_dynamic_offset: false,
                        min_binding_size: BufferSize::new(
                            (crate::snapshot::PARTICLE_RECORD_FLOATS * 4) as u64,
                        ),
                    },
                    count: None,
                },
                BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                    ty: BindingType::Buffer {
                        ty: BufferBindingType::Uniform,
                        has_dynamic_offset: true,
                        min_binding_size: BufferSize::new(16),
                    },
                    count: None,
                },
                depth_tex(2),
            ],
        });

        // --- Шейдеры и пайплайны -----------------------------------------
        let mesh_shader = shader(device, "mesh.wgsl", include_str!("../../../shaders/mesh.wgsl"));
        let shadow_shader =
            shader(device, "shadow.wgsl", include_str!("../../../shaders/shadow.wgsl"));
        let light_shader = shader(device, "light.wgsl", include_str!("../../../shaders/light.wgsl"));
        let sky_shader = shader(device, "sky.wgsl", include_str!("../../../shaders/sky.wgsl"));
        let composite_shader =
            shader(device, "composite.wgsl", include_str!("../../../shaders/composite.wgsl"));
        let blit_shader = shader(device, "blit.wgsl", include_str!("../../../shaders/blit.wgsl"));
        let ssao_shader = shader(device, "ssao.wgsl", include_str!("../../../shaders/ssao.wgsl"));
        let taa_shader = shader(device, "taa.wgsl", include_str!("../../../shaders/taa.wgsl"));
        let decal_shader =
            shader(device, "decal.wgsl", include_str!("../../../shaders/decal.wgsl"));
        let fog_scatter_shader =
            shader(device, "fog_scatter.wgsl", include_str!("../../../shaders/fog_scatter.wgsl"));
        let fog_apply_shader =
            shader(device, "fog_apply.wgsl", include_str!("../../../shaders/fog_apply.wgsl"));
        let ssr_shader = shader(device, "ssr.wgsl", include_str!("../../../shaders/ssr.wgsl"));
        let cas_shader = shader(device, "cas.wgsl", include_str!("../../../shaders/cas.wgsl"));
        let gi_trace_shader =
            shader(device, "gi_trace.wgsl", include_str!("../../../shaders/gi_trace.wgsl"));
        let gi_apply_shader =
            shader(device, "gi_apply.wgsl", include_str!("../../../shaders/gi_apply.wgsl"));

        let pl = |layouts: &[Option<&BindGroupLayout>]| {
            device.create_pipeline_layout(&PipelineLayoutDescriptor {
                label: Some("pipeline layout"),
                bind_group_layouts: layouts,
                immediate_size: 0,
            })
        };
        fn fullscreen_vertex_state(module: &wgpu::ShaderModule) -> VertexState<'_> {
            VertexState {
                module,
                entry_point: Some("vs_fullscreen"),
                buffers: &[],
                compilation_options: Default::default(),
            }
        }

        let shadow_pipeline = device.create_render_pipeline(&RenderPipelineDescriptor {
            label: Some("shadow depth"),
            layout: Some(&pl(&[Some(&bgl_shadow_vp), Some(&bgl_geometry)])),
            vertex: VertexState {
                module: &shadow_shader,
                entry_point: Some("vs_shadow"),
                buffers: &[Some(vertex_layout())],
                compilation_options: Default::default(),
            },
            fragment: None,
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
            layout: Some(&pl(&[Some(&bgl_shadow_vp), Some(&bgl_geometry)])),
            vertex: VertexState {
                module: &shadow_shader,
                entry_point: Some("vs_shadow_skinned"),
                buffers: &[Some(vertex_layout()), Some(skin_layout())],
                compilation_options: Default::default(),
            },
            fragment: None,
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
            layout: Some(&pl(&[Some(&bgl_frame), Some(&bgl_geometry)])),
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
            layout: Some(&pl(&[Some(&bgl_frame), Some(&bgl_geometry)])),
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

        // Оверлей редактора (этап 3): инвертированный хулл выделенного
        // инстанса. Depth read-only (тест по готовой глубине, запись —
        // только в fogged), cull Front — рисуются задние грани расширенного
        // хулла = силуэт. Материалы инстансов не трогает (PT-сброс не нужен).
        let outline_shader =
            shader(device, "outline.wgsl", include_str!("../../../shaders/outline.wgsl"));
        let outline_pipeline = device.create_render_pipeline(&RenderPipelineDescriptor {
            label: Some("editor outline"),
            layout: Some(&pl(&[Some(&bgl_frame), Some(&bgl_geometry)])),
            vertex: VertexState {
                module: &outline_shader,
                entry_point: Some("vs_outline"),
                buffers: &[Some(vertex_layout())],
                compilation_options: Default::default(),
            },
            fragment: Some(FragmentState {
                module: &outline_shader,
                entry_point: Some("fs_outline"),
                targets: &[Some(ColorTargetState {
                    format: gbuffer_spec::LIGHT_BUFFER_FORMAT,
                    blend: None,
                    write_mask: ColorWrites::ALL,
                })],
                compilation_options: Default::default(),
            }),
            primitive: PrimitiveState {
                cull_mode: Some(wgpu::Face::Front),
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

        // Сетка земли редактора (этап 24a): CPU-линии одним LineList-дро.
        // Blend поверх кадра (fogged), глубина read-only LessEqual — сетка
        // за геометрией скрыта. Материалы не трогает (PT-сброс не нужен).
        let grid_shader =
            shader(device, "grid.wgsl", include_str!("../../../shaders/grid.wgsl"));
        let grid_pipeline = device.create_render_pipeline(&RenderPipelineDescriptor {
            label: Some("editor grid"),
            layout: Some(&pl(&[Some(&bgl_frame)])),
            vertex: VertexState {
                module: &grid_shader,
                entry_point: Some("vs_grid"),
                buffers: &[Some(VertexBufferLayout {
                    array_stride: 24,
                    step_mode: VertexStepMode::Vertex,
                    attributes: &[
                        VertexAttribute { offset: 0, shader_location: 0, format: VertexFormat::Float32x3 },
                        VertexAttribute { offset: 12, shader_location: 1, format: VertexFormat::Float32x3 },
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

        // Свет копится аддитивно в LightBuffer, где уже лежит emissive (Flax).
        let additive = BlendState {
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
        };
        let light_pipeline = device.create_render_pipeline(&RenderPipelineDescriptor {
            label: Some("deferred light"),
            layout: Some(&pl(&[Some(&bgl_frame), Some(&bgl_light)])),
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
            layout: Some(&pl(&[Some(&bgl_frame), Some(&bgl_sky)])),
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
            layout: Some(&pl(&[Some(&bgl_frame), Some(&bgl_composite)])),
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
            layout: Some(&pl(&[Some(&bgl_frame), Some(&bgl_blit)])),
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
            layout: Some(&pl(&[Some(&bgl_frame), Some(&bgl_blit)])),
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

        let ssao_pipeline = device.create_render_pipeline(&RenderPipelineDescriptor {
            label: Some("ssao"),
            layout: Some(&pl(&[Some(&bgl_frame), Some(&bgl_ssao)])),
            vertex: fullscreen_vertex_state(&ssao_shader),
            fragment: Some(FragmentState {
                module: &ssao_shader,
                entry_point: Some("fs_ssao"),
                targets: &[Some(ColorTargetState {
                    format: TextureFormat::R8Unorm,
                    blend: None,
                    write_mask: ColorWrites::RED,
                })],
                compilation_options: Default::default(),
            }),
            primitive: PrimitiveState::default(),
            depth_stencil: None,
            multisample: MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });

        let taa_pipeline = device.create_render_pipeline(&RenderPipelineDescriptor {
            label: Some("taa resolve"),
            layout: Some(&pl(&[Some(&bgl_frame), Some(&bgl_taa)])),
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
        let bloom_shader =
            shader(device, "bloom.wgsl", include_str!("../../../shaders/bloom.wgsl"));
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
            layout: Some(&pl(&[Some(&bgl_frame), Some(&bgl_bloom)])),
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
            layout: Some(&pl(&[Some(&bgl_frame), Some(&bgl_bloom)])),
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
            layout: Some(&pl(&[Some(&bgl_frame), Some(&bgl_bloom)])),
            vertex: fullscreen_vertex_state(&bloom_shader),
            fragment: Some(bloom_fragment("fs_bloom_up")),
            primitive: PrimitiveState::default(),
            depth_stencil: None,
            multisample: MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });

        // Автоэкспозиция (Beautify): compute-редукция средней яркости.
        let exposure_shader =
            shader(device, "exposure.wgsl", include_str!("../../../shaders/exposure.wgsl"));
        let exposure_pipeline = device.create_compute_pipeline(&ComputePipelineDescriptor {
            label: Some("eye adaptation"),
            layout: Some(&pl(&[Some(&bgl_frame_compute), Some(&bgl_exposure)])),
            module: &exposure_shader,
            entry_point: Some("cs_exposure"),
            compilation_options: Default::default(),
            cache: None,
        });

        // DoF v1 (Beautify «Blur»): CoC-размытие выхода TAA.
        let dof_shader =
            shader(device, "dof.wgsl", include_str!("../../../shaders/dof.wgsl"));
        let dof_pipeline = device.create_render_pipeline(&RenderPipelineDescriptor {
            label: Some("dof"),
            layout: Some(&pl(&[Some(&bgl_frame), Some(&bgl_dof)])),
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
        let flares_shader =
            shader(device, "flares.wgsl", include_str!("../../../shaders/flares.wgsl"));
        let flares_pipeline = device.create_render_pipeline(&RenderPipelineDescriptor {
            label: Some("lens flares"),
            layout: Some(&pl(&[Some(&bgl_frame), Some(&bgl_flares)])),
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

        // Декаль: blend по альфе в GBuffer0, остальные MRT не трогает.
        let decal_alpha = BlendState {
            color: BlendComponent {
                src_factor: wgpu::BlendFactor::SrcAlpha,
                dst_factor: wgpu::BlendFactor::OneMinusSrcAlpha,
                operation: wgpu::BlendOperation::Add,
            },
            alpha: BlendComponent {
                src_factor: wgpu::BlendFactor::One,
                dst_factor: wgpu::BlendFactor::OneMinusSrcAlpha,
                operation: wgpu::BlendOperation::Add,
            },
        };
        let decal_pipeline = device.create_render_pipeline(&RenderPipelineDescriptor {
            label: Some("decals"),
            layout: Some(&pl(&[Some(&bgl_frame), Some(&bgl_decal)])),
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
                        blend: Some(decal_alpha),
                        write_mask: ColorWrites::ALL,
                    }),
                    // gbuffer1: мокрые нормали (RG) + roughness (B), lerp по альфе.
                    Some(ColorTargetState {
                        format: gbuffer_spec::GBUFFER_FORMATS[1],
                        blend: Some(decal_alpha),
                        write_mask: ColorWrites::RED | ColorWrites::GREEN | ColorWrites::BLUE,
                    }),
                    Some(ColorTargetState {
                        format: gbuffer_spec::GBUFFER_FORMATS[2],
                        blend: None,
                        write_mask: ColorWrites::empty(),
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
                layout: Some(&pl(&[Some(&bgl_frame_compute), Some(&bgl_fog_scatter)])),
                module: &fog_scatter_shader,
                entry_point: Some("cs_froxel"),
                compilation_options: Default::default(),
                cache: None,
            });

        let fog_apply_pipeline = device.create_render_pipeline(&RenderPipelineDescriptor {
            label: Some("fog apply"),
            layout: Some(&pl(&[Some(&bgl_frame), Some(&bgl_fog_apply)])),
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
            layout: Some(&pl(&[Some(&bgl_frame), Some(&bgl_ssr)])),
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
            layout: Some(&pl(&[Some(&bgl_frame), Some(&bgl_cas)])),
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
        let shadow_march_shader =
            shader(device, "shadow_march.wgsl", include_str!("../../../shaders/shadow_march.wgsl"));
        let shadow_taa_shader =
            shader(device, "shadow_taa.wgsl", include_str!("../../../shaders/shadow_taa.wgsl"));
        let shadow_r8 = || {
            Some(ColorTargetState {
                format: TextureFormat::R8Unorm,
                blend: None,
                write_mask: ColorWrites::ALL,
            })
        };
        let shadow_march_pipeline = device.create_render_pipeline(&RenderPipelineDescriptor {
            label: Some("shadow march"),
            layout: Some(&pl(&[Some(&bgl_frame), Some(&bgl_shadow_march)])),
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
            layout: Some(&pl(&[Some(&bgl_frame), Some(&bgl_shadow_taa)])),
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

        // SSR-фолбэк (фаза 5c): компакция промахов и трасса по BVH.
        let ssr_fallback_shader =
            shader(device, "ssr_fallback.wgsl", include_str!("../../../shaders/ssr_fallback.wgsl"));
        let ssr_compact_pipeline =
            device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some("ssr compact"),
                layout: Some(&pl(&[Some(&bgl_frame_compute), Some(&bgl_ssr_fallback)])),
                module: &ssr_fallback_shader,
                entry_point: Some("cs_compact"),
                compilation_options: Default::default(),
                cache: None,
            });
        let ssr_zero_pipeline =
            device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some("ssr zero"),
                layout: Some(&pl(&[Some(&bgl_frame_compute), Some(&bgl_ssr_fallback)])),
                module: &ssr_fallback_shader,
                entry_point: Some("cs_zero"),
                compilation_options: Default::default(),
                cache: None,
            });
        let ssr_fallback_pipeline =
            device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some("ssr fallback"),
                layout: Some(&pl(&[Some(&bgl_frame_compute), Some(&bgl_ssr_fallback)])),
                module: &ssr_fallback_shader,
                entry_point: Some("cs_fallback"),
                compilation_options: Default::default(),
                cache: None,
            });

        // Path tracer (фаза 5d, webray-style): прогрессивное накопление.
        let pt_shader =
            shader(device, "pathtrace.wgsl", include_str!("../../../shaders/pathtrace.wgsl"));
        // Структура Unigine: сэмпл-генератор и temporal-накопитель — два
        // пайплайна одной группы (cs_trace → pt_raw, cs_resolve → pt_display).
        let pt_trace_pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("pathtrace trace"),
            layout: Some(&pl(&[Some(&bgl_frame_compute), Some(&bgl_pt)])),
            module: &pt_shader,
            entry_point: Some("cs_trace"),
            compilation_options: Default::default(),
            cache: None,
        });
        let pt_resolve_pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("pathtrace resolve"),
            layout: Some(&pl(&[Some(&bgl_frame_compute), Some(&bgl_pt)])),
            module: &pt_shader,
            entry_point: Some("cs_resolve"),
            compilation_options: Default::default(),
            cache: None,
        });
        // Пространственный денойз свежего сэмпла (à-trous, порядок Unigine
        // «денойз → temporal»): между cs_trace и cs_resolve, 1–4 итерации.
        let pt_filter_pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("pathtrace filter"),
            layout: Some(&pl(&[Some(&bgl_frame_compute), Some(&bgl_pt_filter)])),
            module: &pt_shader,
            entry_point: Some("cs_filter"),
            compilation_options: Default::default(),
            cache: None,
        });
        let pt_post_pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("pathtrace post"),
            layout: Some(&pl(&[Some(&bgl_frame_compute), Some(&bgl_pt_post)])),
            module: &pt_shader,
            entry_point: Some("cs_filter_display"),
            compilation_options: Default::default(),
            cache: None,
        });

        // Непрямое освещение (фаза 5e): аддитивное применение накопленного
        // терма к LightBuffer — тот же аддитивный блендинг, что у deferred_light.
        let indirect_apply_shader = shader(
            device,
            "indirect_apply.wgsl",
            include_str!("../../../shaders/indirect_apply.wgsl"),
        );
        let indirect_apply_pipeline = device.create_render_pipeline(&RenderPipelineDescriptor {
            label: Some("indirect apply"),
            layout: Some(&pl(&[Some(&bgl_frame), Some(&bgl_indirect_apply)])),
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
            layout: Some(&pl(&[Some(&bgl_frame), Some(&bgl_blit)])),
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
        let glass_shader = shader(device, "glass.wgsl", include_str!("../../../shaders/glass.wgsl"));
        let glass_pipeline = device.create_render_pipeline(&RenderPipelineDescriptor {
            label: Some("glass forward"),
            layout: Some(&pl(&[Some(&bgl_frame), Some(&bgl_glass)])),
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
        let particle_shader =
            shader(device, "particles.wgsl", include_str!("../../../shaders/particles.wgsl"));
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
        let mk_particle_pipeline =
            |label: &'static str, blend: BlendState, writes: ColorWrites| {
                device.create_render_pipeline(&RenderPipelineDescriptor {
                    label: Some(label),
                    layout: Some(&pl(&[Some(&bgl_frame), Some(&bgl_particles)])),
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
            layout: Some(&pl(&[Some(&bgl_frame), Some(&bgl_easu)])),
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
            layout: Some(&pl(&[Some(&bgl_frame), Some(&bgl_rcas)])),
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
            layout: Some(&pl(&[Some(&bgl_frame), Some(&bgl_gi_trace)])),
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
            layout: Some(&pl(&[Some(&bgl_frame), Some(&bgl_gi_apply)])),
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
        let cull_shader = shader(device, "cull.wgsl", include_str!("../../../shaders/cull.wgsl"));
        let cull_pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("cull"),
            layout: Some(&pl(&[Some(&bgl_frame_compute), Some(&bgl_cull_compute)])),
            module: &cull_shader,
            entry_point: Some("cs_cull"),
            compilation_options: Default::default(),
            cache: None,
        });

        // --- Uniform-буферы и группы --------------------------------------
        let frame_buffer = uniform_buffer(device, "frame uniform", FRAME_UNIFORM_SIZE);
        let lights_buffer = uniform_buffer(device, "lights uniform", LIGHTS_UNIFORM_SIZE);
        let post_params_buffer = uniform_buffer(device, "post params", POST_PARAMS_SIZE);
        let fog_volumes_buffer = uniform_buffer(device, "fog volumes", FOG_VOLUMES_UNIFORM_SIZE);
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
        // Палитра скиннинга (этап 13c): начально 256 матриц (4 персонажа
        // по 64 джойнта); растёт через ensure_skin_capacity.
        let skin_palette_buffer = device.create_buffer(&BufferDescriptor {
            label: Some("skin palette"),
            size: SKIN_PALETTE_INITIAL * 64,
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
            size: crate::snapshot::MAX_PARTICLE_SYSTEMS as u64 * 256,
            usage: BufferUsages::UNIFORM | BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let particle_vertex_buffer = {
            // Квад 2 треугольниками, corner ±0.5 (то же, что stage::f32_bytes).
            let quad: Vec<f32> = vec![
                -0.5, -0.5, 0.5, -0.5, 0.5, 0.5, -0.5, -0.5, 0.5, 0.5, -0.5, 0.5,
            ];
            let bytes = unsafe {
                std::slice::from_raw_parts(quad.as_ptr().cast::<u8>(), quad.len() * 4)
            };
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
        // Шаги итераций à-trous (константы): 7 слотов по 256 Б — 4 итерации
        // pre-фильтра (1/2/4/8), identity (1), 2 итерации пост-полировки
        // (4/8). Флаг денойза в frame.shadows.w — буфер пишется один раз.
        let pt_filter_params = device.create_buffer(&BufferDescriptor {
            label: Some("pt filter params"),
            size: 7 * 256,
            usage: BufferUsages::UNIFORM,
            mapped_at_creation: true,
        });
        {
            let steps: [f32; 7] = [1.0, 2.0, 4.0, 8.0, 1.0, 4.0, 8.0];
            let mut p = pt_filter_params
                .get_mapped_range_mut(..)
                .expect("params map");
            for (slot, step) in steps.iter().enumerate() {
                p.slice(slot * 256..slot * 256 + 4)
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
            mip_level_count: 1,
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
            mag_filter: FilterMode::Linear,
            min_filter: FilterMode::Linear,
            mipmap_filter: wgpu::MipmapFilterMode::Nearest,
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
        );
        let frame_group_compute = device.create_bind_group(&BindGroupDescriptor {
            label: Some("frame group compute"),
            layout: &bgl_frame_compute,
            entries: &[
                BindGroupEntry { binding: 0, resource: frame_buffer.as_entire_binding() },
                BindGroupEntry { binding: 1, resource: lights_buffer.as_entire_binding() },
                BindGroupEntry { binding: 5, resource: post_params_buffer.as_entire_binding() },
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
        let cull_group = Self::build_cull_group(
            device,
            &bgl_cull_compute,
            &instances_buffer,
            &cull_buffer,
        );

        let shadow_vp_buffers: Vec<Buffer> = (0..SHADOW_CASCADES)
            .map(|i| uniform_buffer(device, &format!("cascade vp {i}"), SHADOW_VP_SIZE))
            .collect();
        // Слоты по 256 Б (слот m содержит id меша m): vs_shadow отбрасывает
        // инстансы чужих мешей (без фильтра атлас заполняли «линзы»: матрица
        // земли на сфер/куб-мешах). Ёмкость растёт с библиотекой.
        let shadow_mesh_ids: Buffer =
            uniform_buffer(device, "shadow mesh ids", INITIAL_MESH_CAPACITY * 256);
        let shadow_vp_groups: Vec<BindGroup> = shadow_vp_buffers
            .iter()
            .enumerate()
            .map(|(i, buffer)| {
                Self::build_shadow_vp_group(
                    device,
                    &bgl_shadow_vp,
                    buffer,
                    &shadow_mesh_ids,
                    i,
                )
            })
            .collect();

        let decal_buffers: Vec<Buffer> = (0..MAX_DECALS)
            .map(|i| uniform_buffer(device, &format!("decal {i}"), DECAL_UNIFORM_SIZE))
            .collect();
        let decal_groups: Vec<BindGroup> = decal_buffers
            .iter()
            .enumerate()
            .map(|(i, buffer)| {
                device.create_bind_group(&BindGroupDescriptor {
                    label: Some(&format!("decal group {i}")),
                    layout: &bgl_decal,
                    entries: &[BindGroupEntry { binding: 0, resource: buffer.as_entire_binding() }],
                })
            })
            .collect();

        // --- Тени, геометрия, сэмплеры ------------------------------------
        let (shadow_atlas, shadow_atlas_view) = rt_texture(
            device,
            "shadow atlas",
            gbuffer_spec::DEPTH_FORMAT,
            (SHADOW_ATLAS_SIZE, SHADOW_ATLAS_SIZE),
            TextureUsages::COPY_SRC, // диагностика: дамп атласа
        );
        let (fog_volume, fog_volume_view, fog_grid) = fog_volume(device, size);

        // GPU-буферы мешей создаются ЛЕНИВО из библиотеки снапшота
        // (см. ensure_meshes) — к первому кадру процедурные и файловые
        // залиты одинаково.
        let meshes: HashMap<MeshId, GpuMesh> = HashMap::new();
        let mesh_gens: HashMap<MeshId, u64> = HashMap::new();

        let linear_sampler = device.create_sampler(&SamplerDescriptor {
            label: Some("linear"),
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
        );

        let rt = RenderTargets::new(device, target_format, size, full);
        let groups = Self::build_rt_groups(
            device,
            &rt,
            &shadow_atlas_view,
            &fog_volume_view,
            &gi_proxy_buffer,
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
            RtLayouts {
                light: &bgl_light,
                sky: &bgl_sky,
                composite: &bgl_composite,
                blit: &bgl_blit,
                ssao: &bgl_ssao,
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
            },
            (&linear_sampler, &comparison_sampler),
        );
        let post_groups = Self::build_post_groups(
            device,
            &rt,
            &bgl_sg_post,
            &material_tex_view,
            &linear_sampler,
            &graph_params_buffer,
        );
        let post_blit_group = device.create_bind_group(&BindGroupDescriptor {
            label: Some("sg post blit"),
            layout: &bgl_blit,
            entries: &[
                BindGroupEntry { binding: 0, resource: BindingResource::TextureView(&rt.post_a) },
                BindGroupEntry { binding: 1, resource: BindingResource::Sampler(&linear_sampler) },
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
            bgl_dof,
            bgl_flares,
            bgl_blit,
            bgl_sg_post,
            bgl_ssao,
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
            outline_pipeline,
            grid_pipeline,
            grid_vertex_buffer,
            grid_vertex_count: 0,
            grid_vertex_capacity,
            light_pipeline,
            sky_pipeline,
            composite_pipeline,
            bloom_down0_pipeline,
            bloom_down_pipeline,
            bloom_up_pipeline,
            exposure_pipeline,
            dof_pipeline,
            flares_pipeline,
            blit_pipeline,
            ssao_pipeline,
            taa_pipeline,
            decal_pipeline,
            fog_scatter_pipeline,
            fog_apply_pipeline,
            ssr_pipeline,
            gi_trace_pipeline,
            gi_apply_pipeline,
            cas_pipeline,
            cull_pipeline,
            easu_pipeline,
            rcas_pipeline,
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
            exposure_buffer,
            cluster_buffer,
            gi_proxy_buffer,
            gi_proxy_capacity: GI_PROXY_BUFFER_SIZE,
            skin_palette_buffer,
            skin_palette_capacity: SKIN_PALETTE_INITIAL,
            instances_buffer,
            cull_buffer,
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
            material_tex_layers: INITIAL_TEXTURE_LAYERS,
            textures_uploaded: 0,
            texture_gens: Vec::new(),
            frame_group_compute,
            geometry_group,
            geometry_sg_group,
            glass_sg_group,
            graph_params_buffer,
            cull_group,
            cull_capacity: INITIAL_MESH_CAPACITY,
            frame_mesh_count: 0,
            surface_variants: Vec::new(),
            variant_hashes: HashMap::new(),
            graph_draws: Vec::new(),
            glass_graph_draws: Vec::new(),
            bgl_shadow_vp,
            decal_buffers,
            decal_groups,
            shadow_vp_buffers,
            shadow_mesh_ids,
            shadow_vp_groups,
            shadow_atlas,
            shadow_atlas_view,
            fog_volume,
            fog_volume_view,
            fog_grid,
            meshes,
            mesh_gens,
            linear_sampler,
            comparison_sampler,
            rt,
            groups,
            target_format,
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn build_rt_groups(
        device: &Device,
        rt: &RenderTargets,
        atlas: &TextureView,
        fog_volume_view: &TextureView,
        gi_proxy: &Buffer,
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
        layouts: RtLayouts<'_>,
        samplers: (&Sampler, &Sampler),
    ) -> RtGroups {
        let RtLayouts {
            light,
            sky,
            composite,
            blit: blit_layout,
            ssao,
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
        } = layouts;
        let (linear, comparison) = samplers;
        fn tex(view: &TextureView) -> BindingResource<'_> {
            BindingResource::TextureView(view)
        }

        #[allow(clippy::too_many_arguments)]
        fn light_entries<'a>(
            gbuffer0: &'a TextureView,
            gbuffer1: &'a TextureView,
            gbuffer2: &'a TextureView,
            depth: &'a TextureView,
            atlas: &'a TextureView,
            linear: &'a Sampler,
            hist: &'a TextureView,
            ssao: &'a TextureView,
        ) -> Vec<BindGroupEntry<'a>> {
            vec![
                BindGroupEntry { binding: 0, resource: tex(gbuffer0) },
                BindGroupEntry { binding: 1, resource: tex(gbuffer1) },
                BindGroupEntry { binding: 2, resource: tex(gbuffer2) },
                BindGroupEntry { binding: 3, resource: tex(depth) },
                BindGroupEntry { binding: 4, resource: tex(atlas) },
                BindGroupEntry { binding: 5, resource: BindingResource::Sampler(linear) },
                BindGroupEntry { binding: 6, resource: tex(hist) },
                BindGroupEntry { binding: 7, resource: tex(ssao) },
            ]
        }
        let light_entries = |hist| {
            light_entries(&rt.gbuffer0, &rt.gbuffer1, &rt.gbuffer2, &rt.depth, atlas, linear, hist, &rt.ssao)
        };
        // Пари 0 пишет историю A → свет читает A; пари 1 — B.
        let [light_a, light_b] = std::array::from_fn(|i| {
            let hist = if i == 0 { &rt.shadow_hist_a } else { &rt.shadow_hist_b };
            device.create_bind_group(&BindGroupDescriptor {
                label: Some(if i == 0 { "light pass group (hist a)" } else { "light pass group (hist b)" }),
                layout: light,
                entries: &light_entries(hist),
            })
        });
        let shadow_march = device.create_bind_group(&BindGroupDescriptor {
            label: Some("shadow march group"),
            layout: march,
            entries: &[
                BindGroupEntry { binding: 0, resource: tex(&rt.depth) },
                BindGroupEntry { binding: 1, resource: tex(atlas) },
                BindGroupEntry { binding: 2, resource: tex(&rt.gbuffer1) },
                BindGroupEntry { binding: 3, resource: BindingResource::Sampler(linear) },
            ],
        });
        // Обратная пара: пари 0 пишет A → TAA читает B (hist b→a) и наоборот.
        let [shadow_taa_a, shadow_taa_b] = std::array::from_fn(|i| {
            let hist = if i == 0 { &rt.shadow_hist_b } else { &rt.shadow_hist_a };
            device.create_bind_group(&BindGroupDescriptor {
                label: Some(if i == 0 { "shadow taa group (hist b→a)" } else { "shadow taa group (hist a→b)" }),
                layout: shadow_taa,
                entries: &[
                    BindGroupEntry { binding: 0, resource: tex(&rt.shadow_vis) },
                    BindGroupEntry { binding: 1, resource: tex(hist) },
                    BindGroupEntry { binding: 2, resource: tex(&rt.depth) },
                    BindGroupEntry { binding: 3, resource: BindingResource::Sampler(linear) },
                ],
            })
        });
        let sky = device.create_bind_group(&BindGroupDescriptor {
            label: Some("sky group"),
            layout: sky,
            entries: &[BindGroupEntry { binding: 0, resource: tex(&rt.depth) }],
        });
        let ssao = device.create_bind_group(&BindGroupDescriptor {
            label: Some("ssao group"),
            layout: ssao,
            entries: &[
                BindGroupEntry { binding: 0, resource: tex(&rt.depth) },
                BindGroupEntry { binding: 1, resource: tex(&rt.gbuffer1) },
                BindGroupEntry { binding: 2, resource: BindingResource::Sampler(linear) },
            ],
        });
        let fog_scatter = device.create_bind_group(&BindGroupDescriptor {
            label: Some("fog scatter group"),
            layout: fog_scatter,
            entries: &[
                BindGroupEntry {
                    binding: 0,
                    resource: BindingResource::TextureView(fog_volume_view),
                },
                BindGroupEntry { binding: 1, resource: tex(atlas) },
                BindGroupEntry { binding: 2, resource: BindingResource::Sampler(comparison) },
                BindGroupEntry { binding: 3, resource: fog_volumes_buffer.as_entire_binding() },
            ],
        });
        let fog_apply = device.create_bind_group(&BindGroupDescriptor {
            label: Some("fog apply group"),
            layout: fog_apply,
            entries: &[
                BindGroupEntry { binding: 0, resource: tex(fog_volume_view) },
                BindGroupEntry { binding: 1, resource: BindingResource::Sampler(linear) },
                BindGroupEntry { binding: 2, resource: tex(&rt.depth) },
                BindGroupEntry { binding: 3, resource: tex(&rt.gi_applied) },
            ],
        });
        let ssr = device.create_bind_group(&BindGroupDescriptor {
            label: Some("ssr group"),
            layout: ssr,
            entries: &[
                BindGroupEntry { binding: 0, resource: tex(&rt.light_buffer) },
                BindGroupEntry { binding: 1, resource: tex(&rt.depth) },
                BindGroupEntry { binding: 2, resource: tex(&rt.gbuffer1) },
                BindGroupEntry { binding: 3, resource: tex(&rt.gbuffer2) },
                BindGroupEntry { binding: 4, resource: BindingResource::Sampler(linear) },
            ],
        });
        let gi_trace = Self::build_gi_trace_group(device, gi_trace, rt, gi_proxy, linear);
        let gi_apply = device.create_bind_group(&BindGroupDescriptor {
            label: Some("gi apply group"),
            layout: gi_apply,
            entries: &[
                BindGroupEntry { binding: 0, resource: tex(&rt.reflect) },
                BindGroupEntry { binding: 1, resource: tex(&rt.gi) },
                BindGroupEntry { binding: 2, resource: tex(&rt.gbuffer0) },
                BindGroupEntry { binding: 3, resource: tex(&rt.depth) },
                BindGroupEntry { binding: 4, resource: BindingResource::Sampler(linear) },
                BindGroupEntry { binding: 5, resource: tex(&rt.gbuffer1) },
                BindGroupEntry { binding: 6, resource: tex(&rt.ssao) },
                BindGroupEntry { binding: 7, resource: tex(&rt.gbuffer2) },
            ],
        });
        let cas = device.create_bind_group(&BindGroupDescriptor {
            label: Some("cas group"),
            layout: cas,
            entries: &[
                BindGroupEntry { binding: 0, resource: tex(&rt.intermediate) },
                BindGroupEntry { binding: 1, resource: BindingResource::Sampler(linear) },
            ],
        });
        let taa_a = device.create_bind_group(&BindGroupDescriptor {
            label: Some("taa group a→b"),
            layout: taa,
            entries: &[
                BindGroupEntry { binding: 0, resource: tex(&rt.fogged) },
                BindGroupEntry { binding: 1, resource: tex(&rt.taa_a) },
                BindGroupEntry { binding: 2, resource: BindingResource::Sampler(linear) },
                BindGroupEntry { binding: 3, resource: tex(&rt.depth) },
                BindGroupEntry { binding: 4, resource: tex(&rt.velocity) },
            ],
        });
        let taa_b = device.create_bind_group(&BindGroupDescriptor {
            label: Some("taa group b→a"),
            layout: taa,
            entries: &[
                BindGroupEntry { binding: 0, resource: tex(&rt.fogged) },
                BindGroupEntry { binding: 1, resource: tex(&rt.taa_b) },
                BindGroupEntry { binding: 2, resource: BindingResource::Sampler(linear) },
                BindGroupEntry { binding: 3, resource: tex(&rt.depth) },
                BindGroupEntry { binding: 4, resource: tex(&rt.velocity) },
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
            linear: &'a Sampler,
            exposure_state: &'a Buffer,
        ) -> Vec<BindGroupEntry<'a>> {
            vec![
                BindGroupEntry { binding: 0, resource: tex(view) },
                BindGroupEntry { binding: 1, resource: tex(depth) },
                BindGroupEntry { binding: 2, resource: tex(g0) },
                BindGroupEntry { binding: 3, resource: tex(g1) },
                BindGroupEntry { binding: 4, resource: tex(g2) },
                BindGroupEntry { binding: 5, resource: BindingResource::Sampler(linear) },
                BindGroupEntry { binding: 6, resource: tex(ssao) },
                BindGroupEntry { binding: 7, resource: tex(velocity) },
                BindGroupEntry { binding: 9, resource: tex(gi) },
                BindGroupEntry { binding: 12, resource: tex(gi_applied) },
                BindGroupEntry { binding: 8, resource: tex(mask) },
                BindGroupEntry { binding: 10, resource: tex(shadow_hist) },
                BindGroupEntry { binding: 11, resource: tex(pt_display) },
                BindGroupEntry { binding: 14, resource: tex(pt_display_pol) },
                BindGroupEntry { binding: 16, resource: tex(bloom) },
                BindGroupEntry { binding: 18, resource: tex(flares) },
                BindGroupEntry { binding: 17, resource: exposure_state.as_entire_binding() },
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
                &rt.bloom_u0,
                &rt.flares,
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
                &rt.bloom_u0,
                &rt.flares,
                linear,
                exposure_buffer,
            ),
        });
        // Bloom (Beautify): down — [0,1] выход TAA по паритету (как читает
        // композит), [2..5] предыдущие мипы; up — (более широкий слой, слой
        // своего размера) для up3..up0.
        let bloom_down_groups: [BindGroup; 6] = std::array::from_fn(|i| {
            let src = match i {
                0 => &rt.taa_b, // пари 0: композит читает B
                1 => &rt.taa_a,
                2 => &rt.bloom_d0,
                3 => &rt.bloom_d1,
                4 => &rt.bloom_d2,
                _ => &rt.bloom_d3,
            };
            device.create_bind_group(&BindGroupDescriptor {
                label: Some("bloom down"),
                layout: bloom,
                entries: &[
                    BindGroupEntry { binding: 0, resource: tex(src) },
                    BindGroupEntry { binding: 1, resource: tex(src) },
                    BindGroupEntry { binding: 2, resource: BindingResource::Sampler(linear) },
                ],
            })
        });
        let bloom_up_src = [&rt.bloom_d4, &rt.bloom_u3, &rt.bloom_u2, &rt.bloom_u1];
        let bloom_up_add = [&rt.bloom_d3, &rt.bloom_d2, &rt.bloom_d1, &rt.bloom_d0];
        let bloom_up_groups: [BindGroup; 4] = std::array::from_fn(|j| {
            device.create_bind_group(&BindGroupDescriptor {
                label: Some("bloom up"),
                layout: bloom,
                entries: &[
                    BindGroupEntry { binding: 0, resource: tex(&bloom_up_src[j]) },
                    BindGroupEntry { binding: 1, resource: tex(&bloom_up_add[j]) },
                    BindGroupEntry { binding: 2, resource: BindingResource::Sampler(linear) },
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
                    BindGroupEntry { binding: 0, resource: tex(&exposure_src[p]) },
                    BindGroupEntry { binding: 1, resource: BindingResource::Sampler(linear) },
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
                    BindGroupEntry { binding: 0, resource: tex(&dof_src[p]) },
                    BindGroupEntry { binding: 1, resource: tex(&rt.depth) },
                    BindGroupEntry { binding: 2, resource: BindingResource::Sampler(linear) },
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
                    BindGroupEntry { binding: 0, resource: tex(&flares_src[p]) },
                    BindGroupEntry { binding: 1, resource: tex(&rt.depth) },
                    BindGroupEntry { binding: 2, resource: BindingResource::Sampler(linear) },
                ],
            })
        });
        let blit = device.create_bind_group(&BindGroupDescriptor {
            label: Some("blit group"),
            layout: blit_layout,
            entries: &[
                BindGroupEntry { binding: 0, resource: tex(&rt.sharpened) },
                BindGroupEntry { binding: 1, resource: BindingResource::Sampler(linear) },
            ],
        });
        let easu = device.create_bind_group(&BindGroupDescriptor {
            label: Some("easu group"),
            layout: easu,
            entries: &[
                BindGroupEntry { binding: 0, resource: tex(&rt.sharpened) },
                BindGroupEntry { binding: 1, resource: BindingResource::Sampler(linear) },
            ],
        });
        let rcas = device.create_bind_group(&BindGroupDescriptor {
            label: Some("rcas group"),
            layout: rcas,
            entries: &[BindGroupEntry { binding: 0, resource: tex(&rt.upscaled) }],
        });
        let ssr_fallback_group = device.create_bind_group(&BindGroupDescriptor {
            label: Some("ssr fallback group"),
            layout: ssr_fallback,
            entries: &[
                BindGroupEntry { binding: 0, resource: tex(&rt.ssr_miss) },
                BindGroupEntry { binding: 1, resource: ssr_miss_buffer.as_entire_binding() },
                BindGroupEntry { binding: 2, resource: tex(&rt.light_buffer) },
                BindGroupEntry { binding: 3, resource: tex(&rt.depth) },
                BindGroupEntry { binding: 4, resource: tex(&rt.gbuffer1) },
                BindGroupEntry { binding: 5, resource: tex(&rt.gbuffer2) },
                BindGroupEntry { binding: 9, resource: gi_proxy.as_entire_binding() },
                BindGroupEntry { binding: 7, resource: BindingResource::TextureView(&rt.reflect) },
                BindGroupEntry { binding: 8, resource: BindingResource::Sampler(linear) },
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
                BindGroupEntry { binding: 0, resource: tex(&rt.pt_display) },
                BindGroupEntry { binding: 1, resource: tex(&rt.depth) },
                BindGroupEntry { binding: 2, resource: BindingResource::Sampler(linear) },
                BindGroupEntry { binding: 3, resource: tex(&rt.pt_display_pol_b) },
                BindGroupEntry { binding: 4, resource: tex(&rt.gbuffer2) },
            ],
        });
        // Стекло: список прозрачных — транзитный динамический оффсет (base).
        let glass = Self::build_glass_group(
            device,
            glass,
            instances_buffer,
            cull_buffer,
            &rt,
            linear,
        );
        let scene_color_copy = device.create_bind_group(&BindGroupDescriptor {
            label: Some("scene color copy group"),
            layout: blit_layout,
            entries: &[
                BindGroupEntry { binding: 0, resource: tex(&rt.fogged) },
                BindGroupEntry { binding: 1, resource: BindingResource::Sampler(linear) },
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
            ssao,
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
        }
    }

    /// Группа gi_trace (фаза 5: выделена — пересоздаётся при росте
    /// GI-прокси буфера).
    fn build_gi_trace_group(
        device: &Device,
        layout: &BindGroupLayout,
        rt: &RenderTargets,
        gi_proxy: &Buffer,
        linear: &Sampler,
    ) -> BindGroup {
        device.create_bind_group(&BindGroupDescriptor {
            label: Some("gi trace group"),
            layout,
            entries: &[
                BindGroupEntry { binding: 0, resource: BindingResource::TextureView(&rt.reflect) },
                BindGroupEntry { binding: 1, resource: BindingResource::TextureView(&rt.depth) },
                BindGroupEntry { binding: 2, resource: BindingResource::TextureView(&rt.gbuffer1) },
                BindGroupEntry { binding: 3, resource: BindingResource::Sampler(linear) },
                BindGroupEntry {
                    binding: 9,
                    resource: BindingResource::Buffer(gi_proxy.as_entire_buffer_binding()),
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

    /// Гарантирует вместимость cull-буфера и слотов теней (библиотека мешей
    /// растёт со сценой — кап снят). Пересоздаёт cull-буфер вместе с его
    /// группами; содержимое перезаписывается загрузкой текущего кадра.
    pub fn ensure_cull_capacity(&mut self, device: &Device, mesh_count: u64) {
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
        );
        self.cull_group = Self::build_cull_group(
            device,
            &self.bgl_cull_compute,
            &self.instances_buffer,
            &self.cull_buffer,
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
        self.shadow_mesh_ids =
            uniform_buffer(device, "shadow mesh ids", capacity * 256);
        self.shadow_vp_groups = self
            .shadow_vp_buffers
            .iter()
            .enumerate()
            .map(|(i, buffer)| {
                Self::build_shadow_vp_group(
                    device,
                    &self.bgl_shadow_vp,
                    buffer,
                    &self.shadow_mesh_ids,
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
    fn build_geometry_sg_group(
        device: &Device,
        layout: &BindGroupLayout,
        instances: &Buffer,
        cull: &Buffer,
        skin_palette: &Buffer,
        params: &Buffer,
        shadow_atlas_view: &TextureView,
        linear: &Sampler,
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
                BindGroupEntry { binding: 0, resource: instances.as_entire_binding() },
                BindGroupEntry {
                    binding: 1,
                    resource: BindingResource::Buffer(BufferBinding {
                        buffer: cull,
                        offset: 0,
                        size: BufferSize::new(MAX_INSTANCES as u64 * 4),
                    }),
                },
                BindGroupEntry { binding: 2, resource: BindingResource::TextureView(&rt.scene_color) },
                BindGroupEntry { binding: 3, resource: BindingResource::TextureView(&rt.depth) },
                BindGroupEntry { binding: 4, resource: BindingResource::Sampler(linear) },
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

    fn build_cull_group(
        device: &Device,
        layout: &BindGroupLayout,
        instances: &Buffer,
        cull: &Buffer,
    ) -> BindGroup {
        device.create_bind_group(&BindGroupDescriptor {
            label: Some("cull group"),
            layout,
            entries: &[
                BindGroupEntry { binding: 0, resource: instances.as_entire_binding() },
                BindGroupEntry { binding: 1, resource: cull.as_entire_binding() },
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
    ) -> BindGroup {
        device.create_bind_group(&BindGroupDescriptor {
            label: Some("frame group"),
            layout,
            entries: &[
                BindGroupEntry { binding: 0, resource: frame.as_entire_binding() },
                BindGroupEntry { binding: 1, resource: lights.as_entire_binding() },
                BindGroupEntry { binding: 2, resource: cluster.as_entire_binding() },
                BindGroupEntry { binding: 3, resource: BindingResource::TextureView(material_tex_view) },
                BindGroupEntry { binding: 4, resource: BindingResource::Sampler(material_sampler) },
                BindGroupEntry { binding: 5, resource: post_params.as_entire_binding() },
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
                BindGroupEntry { binding: 0, resource: instances.as_entire_binding() },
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
                BindGroupEntry { binding: 2, resource: BindingResource::TextureView(&rt.scene_color) },
                BindGroupEntry { binding: 3, resource: BindingResource::TextureView(&rt.depth) },
                BindGroupEntry { binding: 4, resource: BindingResource::Sampler(linear) },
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
                BindGroupEntry { binding: 0, resource: particle_buffer.as_entire_binding() },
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
                BindGroupEntry { binding: 2, resource: BindingResource::TextureView(&rt.depth) },
            ],
        })
    }

    fn build_shadow_vp_group(
        device: &Device,
        layout: &BindGroupLayout,
        vp: &Buffer,
        shadow_mesh_ids: &Buffer,
        index: usize,
    ) -> BindGroup {
        device.create_bind_group(&BindGroupDescriptor {
            label: Some(&format!("cascade vp group {index}")),
            layout,
            entries: &[
                BindGroupEntry { binding: 0, resource: vp.as_entire_binding() },
                BindGroupEntry {
                    binding: 1,
                    resource: BindingResource::Buffer(BufferBinding {
                        buffer: shadow_mesh_ids,
                        offset: 0,
                        size: BufferSize::new(16),
                    }),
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
                            offset: (slot * 256) as u64,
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
                            offset: (slot * 256) as u64,
                            size: BufferSize::new(16),
                        }),
                    },
                ],
            })
        };
        [
            make("pt post 0 (display→pol_a, шаг 4)", &rt.pt_display, &rt.pt_display_pol_a, 5),
            make("pt post 1 (pol_a→pol_b, шаг 8)", &rt.pt_display_pol_a, &rt.pt_display_pol_b, 6),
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
                    BindGroupEntry { binding: 0, resource: hist.as_entire_binding() },
                    BindGroupEntry { binding: 2, resource: BindingResource::TextureView(&rt.pt_display) },
                    BindGroupEntry { binding: 9, resource: gi_proxy.as_entire_binding() },
                    BindGroupEntry { binding: 3, resource: BindingResource::TextureView(&rt.depth) },
                    BindGroupEntry { binding: 4, resource: BindingResource::TextureView(&rt.gbuffer0) },
                    BindGroupEntry { binding: 5, resource: BindingResource::TextureView(&rt.gbuffer1) },
                    BindGroupEntry { binding: 6, resource: pt_sample.as_entire_binding() },
                    BindGroupEntry { binding: 7, resource: BindingResource::TextureView(&rt.velocity) },
                    BindGroupEntry { binding: 10, resource: out.as_entire_binding() },
                    BindGroupEntry {
                        binding: 11,
                        resource: BindingResource::TextureView(&rt.pt_depth_hist),
                    },
                    BindGroupEntry { binding: 12, resource: sq_in.as_entire_binding() },
                    BindGroupEntry { binding: 13, resource: sq_out.as_entire_binding() },
                    // Денойзнутый сэмпл (выход cs_filter, всегда filter_b).
                    BindGroupEntry { binding: 14, resource: pt_filter_b.as_entire_binding() },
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
    pub fn ensure_size(&mut self, device: &Device, internal: (u32, u32), full: (u32, u32)) {
        if self.rt.size != internal || self.rt.full_size != full {
            self.rt = RenderTargets::new(device, self.target_format, internal, full);
            self.rebuild_post_groups(device);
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
                &self.shadow_atlas_view,
                &self.fog_volume_view,
                &self.gi_proxy_buffer,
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
                RtLayouts {
                    light: &self.bgl_light,
                    sky: &self.bgl_sky,
                    composite: &self.bgl_composite,
                    blit: &self.bgl_blit,
                    ssao: &self.bgl_ssao,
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
                },
                (&self.linear_sampler, &self.comparison_sampler),
            );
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
    pub fn geometry(&self, mesh_index: usize) -> (&BindGroup, u32) {
        let offset = (cull_list_base(self.frame_mesh_count)
            + mesh_index as u64 * MAX_INSTANCES as u64)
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
        sampler: &Sampler,
        params: &Buffer,
    ) -> [BindGroup; 4] {
        // 0 = taa_b (чётный кадр — выход TAA композита), 1 = taa_a (нечётный),
        // 2 = post_a, 3 = post_b (ping-pong цепочки). b4 — страницы
        // параметров (SG8), offset выбирает draw пост-цепочки.
        [&rt.taa_b, &rt.taa_a, &rt.post_a, &rt.post_b].map(|src| {
            device.create_bind_group(&BindGroupDescriptor {
                label: Some("sg post group"),
                layout: bgl,
                entries: &[
                    BindGroupEntry { binding: 0, resource: BindingResource::TextureView(src) },
                    BindGroupEntry { binding: 1, resource: BindingResource::TextureView(&rt.depth) },
                    BindGroupEntry { binding: 2, resource: BindingResource::Sampler(sampler) },
                    BindGroupEntry { binding: 3, resource: BindingResource::TextureView(material_view) },
                    BindGroupEntry {
                        binding: 4,
                        resource: BindingResource::Buffer(BufferBinding {
                            buffer: params,
                            offset: 0,
                            size: BufferSize::new(SG_PARAMS_PAGE_BYTES),
                        }),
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
            &self.linear_sampler,
            &self.graph_params_buffer,
        );
        self.post_blit_group = device.create_bind_group(&BindGroupDescriptor {
            label: Some("sg post blit"),
            layout: &self.bgl_blit,
            entries: &[
                BindGroupEntry { binding: 0, resource: BindingResource::TextureView(&self.rt.post_a) },
                BindGroupEntry { binding: 1, resource: BindingResource::Sampler(&self.linear_sampler) },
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
    pub fn ensure_surface_variants(
        &mut self,
        device: &Device,
        graphs: &[(u64, &std::collections::BTreeMap<String, crate::shader_graph::SgParamValue>, &ShaderGraph)],
    ) {
        for (uid, statics, graph) in graphs {
            // Структура с текущими статами; ключ варианта — (uid, стат-хэш).
            let skey = crate::shader_graph::ShaderGraph::static_hash_of(statics);
            let hash = fnv1a(&graph.structure_key_with(statics));
            let cache_key = (*uid, skey);
            if self.variant_hashes.get(&cache_key) == Some(&hash) {
                continue;
            }
            let variant = self.compile_surface_variant(device, *uid, graph, statics);
            match self
                .surface_variants
                .iter()
                .position(|v| v.uid == *uid && v.static_key == skey)
            {
                Some(i) => self.surface_variants[i] = variant,
                None => self.surface_variants.push(variant),
            }
            self.variant_hashes.insert(cache_key, hash);
        }
    }

    fn compile_surface_variant(
        &self,
        device: &Device,
        uid: u64,
        graph: &ShaderGraph,
        statics: &std::collections::BTreeMap<String, crate::shader_graph::SgParamValue>,
    ) -> SurfaceVariant {
        use crate::shader_graph::{self, template_for};
        let static_key = crate::shader_graph::ShaderGraph::static_hash_of(statics);
        let label = format!("sg {uid}@{static_key:x}");
        let (template, _) = template_for(graph.kind);
        let src = match shader_graph::fragment_source_with(template, graph, statics) {
            Ok(s) => s,
            Err(e) => {
                return SurfaceVariant {
                    uid,
                    static_key,
                    kind: graph.kind,
                    error: Some(e.to_string()),
                    gbuffer: None,
                    gbuffer_skinned: None,
                    glass: None,
                    post: None,
                }
            }
        };
        if let Err(e) = shader_graph::validate_wgsl(&src) {
            return SurfaceVariant {
                uid,
                static_key,
                kind: graph.kind,
                error: Some(e),
                gbuffer: None,
                gbuffer_skinned: None,
                glass: None,
                post: None,
            };
        }
        let module = device.create_shader_module(ShaderModuleDescriptor {
            label: Some(&label),
            // #import раскрывается здесь же — wgpu не знает директиву движка
            // (validate_wgsl резолвит у себя, сюда приходит сырой шаблон).
            source: ShaderSource::Wgsl(resolve_imports(&src).into()),
        });
        // Класс графа выбирает пайплайн-семейство: Surface — gbuffer (MRT,
        // запись глубины), Glass — forward-дро по trans-спискам (цвет-replace,
        // глубина read-only).
        match graph.kind {
            SgKind::Surface => {
                let layout = device.create_pipeline_layout(&PipelineLayoutDescriptor {
                    label: Some(&label),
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
                            module: &module,
                            entry_point: Some(entry),
                            buffers: if skinned {
                                &skinned_buffers[..]
                            } else {
                                &static_buffers[..]
                            },
                            compilation_options: Default::default(),
                        },
                        fragment: Some(FragmentState {
                            module: &module,
                            entry_point: Some("fs_gbuffer"),
                            targets: &targets,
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
                    })
                };
                SurfaceVariant {
                    uid,
                    static_key,
                    kind: graph.kind,
                    error: None,
                    gbuffer: Some(make("vs_mesh", false)),
                    gbuffer_skinned: Some(make("vs_mesh_skinned", true)),
                    glass: None,
                    post: None,
                }
            }
            SgKind::Glass => {
                let layout = device.create_pipeline_layout(&PipelineLayoutDescriptor {
                    label: Some(&label),
                    bind_group_layouts: &[Some(&self.bgl_frame), Some(&self.bgl_glass_sg)],
                    immediate_size: 0,
                });
                let pipeline = device.create_render_pipeline(&RenderPipelineDescriptor {
                    label: Some(&format!("{label} glass")),
                    layout: Some(&layout),
                    vertex: VertexState {
                        module: &module,
                        entry_point: Some("vs_glass"),
                        buffers: &[Some(vertex_layout())],
                        compilation_options: Default::default(),
                    },
                    fragment: Some(FragmentState {
                        module: &module,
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
                SurfaceVariant {
                    uid,
                    static_key,
                    kind: graph.kind,
                    error: None,
                    gbuffer: None,
                    gbuffer_skinned: None,
                    glass: Some(pipeline),
                    post: None,
                }
            }
            SgKind::Post => {
                let layout = device.create_pipeline_layout(&PipelineLayoutDescriptor {
                    label: Some(&label),
                    bind_group_layouts: &[Some(&self.bgl_frame), Some(&self.bgl_sg_post)],
                    immediate_size: 0,
                });
                let targets = [Some(ColorTargetState {
                    format: gbuffer_spec::LIGHT_BUFFER_FORMAT,
                    blend: None,
                    write_mask: ColorWrites::ALL,
                })];
                let pipeline = device.create_render_pipeline(&RenderPipelineDescriptor {
                    label: Some(&format!("{label} post")),
                    layout: Some(&layout),
                    vertex: VertexState {
                        module: &module,
                        entry_point: Some("vs_fullscreen"),
                        buffers: &[],
                        compilation_options: Default::default(),
                    },
                    fragment: Some(FragmentState {
                        module: &module,
                        entry_point: Some("fs_post"),
                        targets: &targets,
                        compilation_options: Default::default(),
                    }),
                    primitive: PrimitiveState::default(),
                    depth_stencil: None,
                    multisample: MultisampleState::default(),
                    multiview_mask: None,
                    cache: None,
                });
                SurfaceVariant {
                    uid,
                    static_key,
                    kind: graph.kind,
                    error: None,
                    gbuffer: None,
                    gbuffer_skinned: None,
                    glass: None,
                    post: Some(pipeline),
                }
            }
        }
    }

    /// Вариант по индексу (индексы стабильны в пределах кадра).
    pub fn surface_variant(&self, idx: usize) -> &SurfaceVariant {
        &self.surface_variants[idx]
    }

    /// Дро-бакеты граф-инстансов текущего кадра (заполняет stage.prepare).
    pub fn graph_draws(&self) -> &[GraphDraw] {
        &self.graph_draws
    }

    /// Дро-бакеты прозрачных граф-инстансов (стекло, SG3).
    pub fn glass_graph_draws(&self) -> &[GraphDraw] {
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
                Some(skin) => asset.cpu.build_skinned(skin, device, &format!("mesh {}", asset.name)),
                None => asset.cpu.build(device, &format!("mesh {}", asset.name)),
            };
            self.meshes.insert(id, gpu);
            self.mesh_gens.insert(id, asset.generation);
        }
    }

    /// GPU-буферы меша (к моменту пассов `ensure_meshes` уже отработал).
    pub fn mesh(&self, id: MeshId) -> &GpuMesh {
        &self.meshes[&id]
    }

    /// Ленивая заливка слоёв текстурного массива из библиотеки снапшота
    /// (этап 7b): слой = индекс записи (0 — белый, заливается как прочие).
    /// Рост библиотеки сверх ёмкости пересоздаёт массив (кап снят, верх —
    /// лимит устройства на texture array). Реимпорт (этап 15c):
    /// выросло поколение слоя — слой перезаливается.
    pub fn ensure_textures(
        &mut self,
        device: &Device,
        queue: &Queue,
        library: &crate::textures::TextureLibrary,
    ) {
        if library.len() as u32 > self.material_tex_layers {
            let max_layers = device.limits().max_texture_array_layers;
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
                mip_level_count: 1,
                sample_count: 1,
                dimension: TextureDimension::D2,
                format: TextureFormat::Rgba8UnormSrgb,
                usage: TextureUsages::TEXTURE_BINDING | TextureUsages::COPY_DST,
                view_formats: &[],
            });
            let view = self.material_tex.create_view(&TextureViewDescriptor {
                label: Some("material textures view"),
                dimension: Some(TextureViewDimension::D2Array),
                ..Default::default()
            });
            self.material_tex_view = view.clone();
            // Массив новый — заливать все слои заново.
            self.textures_uploaded = 0;
            self.texture_gens.clear();
            self.material_tex_layers = capacity;
            self.frame_group = Self::build_frame_group(
                device,
                &self.bgl_frame,
                &self.frame_buffer,
                &self.lights_buffer,
                &self.cluster_buffer,
                &view,
                &self.material_sampler,
                &self.post_params_buffer,
            );
            // Пост-графы биндят тот же массив (SG4) — группы пересобираются.
            self.rebuild_post_groups(device);
        }
        let capacity = self.material_tex_layers as usize;
        let count = library.len().min(capacity);
        for i in 0..count {
            let gen = library.generation(i);
            let uploaded = self.texture_gens.get(i).copied();
            // Новый слой (выше textures_uploaded) или реимпортированный
            // (поколение выросло) — заливаем.
            let is_new = i >= self.textures_uploaded;
            if !is_new && uploaded == Some(gen) {
                continue;
            }
            let rgba = &library.asset(i).rgba;
            queue.write_texture(
                wgpu::TexelCopyTextureInfo {
                    texture: &self.material_tex,
                    mip_level: 0,
                    origin: wgpu::Origin3d { x: 0, y: 0, z: i as u32 },
                    aspect: wgpu::TextureAspect::All,
                },
                rgba,
                wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(crate::textures::TEXTURE_SIZE * 4),
                    rows_per_image: Some(crate::textures::TEXTURE_SIZE),
                },
                Extent3d {
                    width: crate::textures::TEXTURE_SIZE,
                    height: crate::textures::TEXTURE_SIZE,
                    depth_or_array_layers: 1,
                },
            );
            match self.texture_gens.get_mut(i) {
                Some(slot) => *slot = gen,
                None => self.texture_gens.insert(i, gen),
            }
        }
        self.textures_uploaded = self.textures_uploaded.max(count);
        }

    /// Группа compute-куллинга (чтение инстансов, запись cull-буфера).
    pub fn cull_group(&self) -> &BindGroup {
        &self.cull_group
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
    pub fn indirect_args_offset(&self, mesh_index: usize, region: CullRegion) -> u64 {
        let base = match region {
            CullRegion::Opaque => CULL_ARGS_BASE,
            CullRegion::Transparent => cull_trans_args_base(self.frame_mesh_count),
        };
        (base + mesh_index as u64 * CULL_ARGS_STRIDE) * 4
    }

    /// Список прозрачных меша: динамический offset биндинга (байты).
    pub fn trans_geometry_offset(&self, mesh_index: usize) -> u32 {
        ((cull_trans_list_base(self.frame_mesh_count)
            + mesh_index as u64 * MAX_INSTANCES as u64)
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
        (&self.shadow_vp_groups[cascade], &self.shadow_vp_buffers[cascade])
    }

    /// Буфер id мешей для динамического оффсета теневого пасса.
    pub fn shadow_mesh_ids(&self) -> &Buffer {
        &self.shadow_mesh_ids
    }

    pub fn decal(&self, index: usize) -> &BindGroup {
        &self.decal_groups[index]
    }

    pub fn decal_buffer(&self, index: usize) -> &Buffer {
        &self.decal_buffers[index]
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

    pub fn ssao_group(&self) -> &BindGroup {
        &self.groups.ssao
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

    /// DoF: группа по паритету (источник — выход TAA + глубина).
    pub fn dof_group(&self, parity: u32) -> &BindGroup {
        &self.groups.dof[parity as usize]
    }

    /// Lens flares: группа по паритету.
    pub fn flares_group(&self, parity: u32) -> &BindGroup {
        &self.groups.flares[parity as usize]
    }

    /// Bloom (Beautify): down — [0,1] выход TAA по паритету, [2..5] мипы.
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
