//! SG21a: рантайм свободных графов — BGL из ресурсной таблицы.
//!
//! Чистые записи [`bgl_entries`] (без Device, в духе bgl_specs) — единственный
//! источник формы лейаутов; [`SgBglCache`] строит и кэширует готовые
//! `BindGroupLayout` по хэшу таблицы: правка ресурсов графа = новый лейаут,
//! повторный запрос того же графа хэш не пересоздаёт.

use std::collections::{BTreeMap, HashMap};

use wgpu::{
    BindGroupLayout, BindGroupLayoutEntry, BindingType, BufferBindingType, BufferSize, Device,
    SamplerBindingType, ShaderStages, TextureSampleType, TextureViewDimension,
};

use crate::hash::fnv1a;
use crate::probe::PROBE_TABLE_BYTES;
use crate::resources::{FRAME_UNIFORM_SIZE, LIGHTS_UNIFORM_SIZE, POST_PARAMS_SIZE};
use crate::shader_graph::{SgResource, SgResourceClass};
use crate::snapshot::MAX_POINT_LIGHTS;

/// Кэп граф-собственного буфера (SG21d, план): структуры данных графа —
/// маленькие (настройки/счётчики); большие данные — движковые ресурсы.
pub const GRAPH_OWNED_BUFFER_CAP: u64 = 4096;

/// Тип огней в реестре — литеральная строка; рассинхрон с константой
/// ёмкости буфера ловим на компиляции.
const _: () = assert!(MAX_POINT_LIGHTS == 32);

/// Записи BGL по группам: `@group` → входы по возрастанию binding.
pub fn bgl_entries(
    resources: &[SgResource],
    stages: ShaderStages,
) -> BTreeMap<u32, Vec<BindGroupLayoutEntry>> {
    let mut groups: BTreeMap<u32, Vec<BindGroupLayoutEntry>> = BTreeMap::new();
    for r in resources {
        groups.entry(r.group).or_default().push(entry_of(r, stages));
    }
    for entries in groups.values_mut() {
        entries.sort_by_key(|e| e.binding);
    }
    groups
}

/// Готовые лейауты всех групп таблицы (каждая — с собственным кэш-ключом).
pub struct SgBglCache {
    map: HashMap<u64, BindGroupLayout>,
}

impl SgBglCache {
    pub fn new() -> Self {
        Self {
            map: HashMap::new(),
        }
    }

    /// Число закэшированных лейаутов (для смоков/диагностики).
    pub fn len(&self) -> usize {
        self.map.len()
    }

    pub fn is_empty(&self) -> bool {
        self.map.is_empty()
    }

    /// Ключ кэша: видимость + канонический текст таблицы (группа, биндинг,
    /// класс, тип, размер). Кэш живёт в рамках Device-сессии рендерера —
    /// устойчивость между версиями wgpu не требуется.
    pub fn key(resources: &[SgResource], stages: ShaderStages) -> u64 {
        let mut text = format!("{stages:?}\n");
        for r in resources {
            text.push_str(&format!(
                "{}|{}|{:?}|{}|{}|{}\n",
                r.group,
                r.binding,
                r.class,
                r.ty,
                r.min_size,
                r.texture.starts_with("load:")
            ));
        }
        fnv1a(text.as_bytes())
    }

    /// Лейауты групп с кэшем: группа строится при первом запросе.
    pub fn bgl_map(
        &mut self,
        device: &Device,
        resources: &[SgResource],
        stages: ShaderStages,
    ) -> BTreeMap<u32, BindGroupLayout> {
        bgl_entries(resources, stages)
            .into_iter()
            .map(|(group, entries)| {
                let key = Self::key(
                    &resources
                        .iter()
                        .filter(|r| r.group == group)
                        .cloned()
                        .collect::<Vec<_>>(),
                    stages,
                );
                let bgl = self.map.entry(key).or_insert_with(|| {
                    device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                        label: Some(&format!("sg free graph group {group}")),
                        entries: &entries,
                    })
                });
                (group, bgl.clone())
            })
            .collect()
    }
}

impl Default for SgBglCache {
    fn default() -> Self {
        Self::new()
    }
}

// ─── Реестр движковых ресурсов (SG21b) ───────────────────────────────────

/// Производитель движкового ресурса: что именно движок кладёт в биндинг
/// свободного графа. Бинд-группы по плану собирает пасс (SG21c); реестр —
/// единственный источник соответствия «имя в шейдере → слот движка».
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SgResourceSource {
    /// uniform-буфер кадра (bgl_frame@0).
    FrameUniform,
    /// uniform-буфер точечных огней (bgl_frame@1).
    PointLights,
    /// Frame-only cloud shadow map (group 0 binding 3).
    CloudShadowMap,
    /// Frame-only projection metadata (group 0 binding 6, 16 bytes).
    CloudProjection,
    /// storage-список кластеров (bgl_frame@2), размер определяется в кадре.
    LightClusters,
    /// uniform пост-стека (bgl_frame@5, из common.wgsl).
    PostUniform,
    /// uniform-таблица запечённых проб APV (probes.wgsl @group(1)@10).
    ProbeTable,
    /// SH-коэффициенты проб APV, read-only storage (probes.wgsl @group(1)@11).
    ProbeSh,
    /// View кадра.
    RtView(RtView),
    /// Линейный сэмплер FrameResources.
    LinearSampler,
    /// Comparison-сэмплер точечных теней.
    PointComparisonSampler,
    /// Атлас теней солнца для атлас-марша зеркального кадра (shading.wgsl
    /// @group(1)@binding(15), Э4 плана снятия ограничений). Свободным
    /// свет-графам (основной кадр) биндится ОСНОВНОЙ атлас — зеркальный
    /// мини-атлас графам недоступен (зеркало свободными графами не шейдит).
    SunShadowAtlas,
    /// Буфер самой цели Storage/StorageRW цепочки SG15 (read-write view
    /// текущего шага; последний шаг пишет rt.ssao).
    SgChainOut,
    /// Граф-собственный буфер (SG21d): var<uniform>/<storage>, которого нет
    /// в реестре — пасс создаёт и наполняет его сам (кэп 4 КиБ).
    GraphOwned,
    /// Спекулярный IBL (план отражений, Этап 1): префильтрованная кубмапа
    /// окружения (shading.wgsl env_spec, group(1)@13).
    EnvSpecCube,
    /// Split-sum BRDF LUT (shading.wgsl brdf_lut, group(1)@14).
    EnvSpecBrdfLut,
    /// Пользовательский сэмплер (SG24e): чужого имени в реестре нет — пасс
    /// биндит свой линейный сэмплер.
    UserSampler,
    /// Пользовательский comparison-сэмплер (П.3b): пасс биндит движковый
    /// comparison_sampler (тот же, что у точечных теней).
    UserComparisonSampler,
    /// Пользовательская читаемая текстура (SG24e): назначение — поле
    /// `texture` ресурса (имя библиотеки текстур); без назначения пасс
    /// биндит белую 1×1 заглушку — граф запускается, «нет в реестре»
    /// больше не уводит его на error-путь.
    UserTexture,
    /// Пользовательская storage-цель записи (1b): неизвестная
    /// texture_storage_2d<fmt, write> — пасс создаёт текстуру сам
    /// (формат из decl, размер — внутренний кадр) и биндит её view.
    /// Только compute: фрагментному пассу storage-запись не подставляется.
    UserStorageTexture,
}

/// View, который движок подставит в биндинг.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RtView {
    /// rt.gbuffer0 (альбедо+AO).
    GAlbedoAo,
    /// rt.gbuffer1 (нормаль+шероховатость).
    GNormalRough,
    /// rt.gbuffer2 (металличность).
    GMetal,
    SssProfile,
    ContactLocal,
    ContactSun,
    LocalShadowMask,
    /// rt.depth (главная глубина).
    GDepth,
    /// Атлас каскадных теней.
    ShadowAtlas,
    /// Атлас точечных теней.
    PointAtlas,
    /// Накопленная видимость теней (shadow TAA, по паритету кадра).
    ShadowVis,
    /// Денойзенный AO/GTAO-выход.
    SsaoTex,
}

impl SgResourceSource {
    /// Класс ресурса, который движок кладёт в слот.
    pub fn class(&self) -> SgResourceClass {
        match self {
            SgResourceSource::FrameUniform
            | SgResourceSource::PointLights
            | SgResourceSource::CloudProjection
            | SgResourceSource::PostUniform => SgResourceClass::Uniform,
            SgResourceSource::ProbeSh => SgResourceClass::StorageRead,
            SgResourceSource::ProbeTable => SgResourceClass::Uniform,
            SgResourceSource::UserSampler => SgResourceClass::Sampler,
            SgResourceSource::UserComparisonSampler => SgResourceClass::ComparisonSampler,
            SgResourceSource::UserTexture => SgResourceClass::SampledTexture,
            SgResourceSource::EnvSpecCube
            | SgResourceSource::EnvSpecBrdfLut
            | SgResourceSource::CloudShadowMap => SgResourceClass::SampledTexture,
            SgResourceSource::UserStorageTexture => SgResourceClass::StorageTexture,
            SgResourceSource::LightClusters => SgResourceClass::StorageRead,
            SgResourceSource::RtView(v) => v.class(),
            SgResourceSource::LinearSampler => SgResourceClass::Sampler,
            SgResourceSource::PointComparisonSampler => SgResourceClass::ComparisonSampler,
            SgResourceSource::SunShadowAtlas => SgResourceClass::DepthTexture,
            SgResourceSource::SgChainOut => SgResourceClass::StorageTexture,
            SgResourceSource::GraphOwned => SgResourceClass::Uniform,
        }
    }

    /// Канонический WGSL-тип слота (для текстур/сэмплеров — сверка с
    /// типом графа; буферы сверяются ёмкостью).
    pub fn ty(&self) -> &'static str {
        match self {
            SgResourceSource::RtView(v) => v.ty(),
            SgResourceSource::FrameUniform => "Frame",
            SgResourceSource::PointLights => "array<PointLight, 32>",
            SgResourceSource::CloudProjection => "vec4f",
            SgResourceSource::CloudShadowMap => "texture_2d<f32>",
            SgResourceSource::LightClusters => "array<u32>",
            SgResourceSource::PostUniform => "PostParams",
            SgResourceSource::ProbeTable => "ProbeTable",
            SgResourceSource::ProbeSh => "array<f32>",
            SgResourceSource::LinearSampler => "sampler",
            SgResourceSource::PointComparisonSampler => "sampler_comparison",
            SgResourceSource::SunShadowAtlas => "texture_depth_2d",
            SgResourceSource::SgChainOut => "texture_storage_2d<rgba8unorm, write>",
            SgResourceSource::EnvSpecCube => "texture_cube<f32>",
            SgResourceSource::EnvSpecBrdfLut => "texture_2d<f32>",
            SgResourceSource::GraphOwned => "",
            // Пользовательские: тип сверяется выше явно (сэмплер/текстура
            // движка имеют фиксированную форму), из общей сверки исключены.
            SgResourceSource::UserSampler => "sampler",
            SgResourceSource::UserComparisonSampler => "sampler_comparison",
            SgResourceSource::UserTexture => "",
            SgResourceSource::UserStorageTexture => "",
        }
    }

    /// Ёмкость буфера в байтах; None — размер определяется в кадре
    /// (runtime-sized storage) либо это не буфер.
    pub fn buffer_capacity(&self) -> Option<u64> {
        match self {
            SgResourceSource::FrameUniform => Some(FRAME_UNIFORM_SIZE),
            SgResourceSource::PostUniform => Some(POST_PARAMS_SIZE),
            SgResourceSource::ProbeTable => Some(PROBE_TABLE_BYTES as u64),
            // SH-коэффициенты — runtime-sized storage: размер в кадре.
            SgResourceSource::PointLights => Some(LIGHTS_UNIFORM_SIZE),
            SgResourceSource::CloudProjection => Some(crate::resources::CLOUD_PROJECTION_BYTES),
            SgResourceSource::GraphOwned => Some(GRAPH_OWNED_BUFFER_CAP),
            _ => None,
        }
    }
}

impl RtView {
    pub fn class(&self) -> SgResourceClass {
        match self {
            RtView::GDepth | RtView::ShadowAtlas | RtView::PointAtlas => {
                SgResourceClass::DepthTexture
            }
            _ => SgResourceClass::SampledTexture,
        }
    }

    pub fn ty(&self) -> &'static str {
        match self {
            RtView::GAlbedoAo
            | RtView::GNormalRough
            | RtView::GMetal
            | RtView::ShadowVis
            | RtView::ContactSun
            | RtView::SsaoTex => "texture_2d<f32>",
            RtView::SssProfile | RtView::ContactLocal | RtView::LocalShadowMask => {
                "texture_2d<u32>"
            }
            RtView::GDepth | RtView::ShadowAtlas | RtView::PointAtlas => "texture_depth_2d",
        }
    }
}

/// Реестр: имя ресурса исходника → производитель. light.wgsl покрывается
/// целиком; пополнение — новая запись здесь (паритет-тест в bgl_specs
/// держит соответствие классов/типов со встроенными лейаутами).
pub fn engine_resource(name: &str) -> Option<SgResourceSource> {
    Some(match name {
        "frame" => SgResourceSource::FrameUniform,
        "point_lights" => SgResourceSource::PointLights,
        "cloud_shadow_map" => SgResourceSource::CloudShadowMap,
        "cloud_projection" => SgResourceSource::CloudProjection,
        "light_clusters" => SgResourceSource::LightClusters,
        // Пост-параметры и запечённые проб-вольюмы APV — таблица свободного
        // графа несёт и импортированные (#import) ресурсы; реестр даёт им
        // реальные слоты движка (иначе они ушли бы на пустые GraphOwned).
        "post" => SgResourceSource::PostUniform,
        "probe_table" => SgResourceSource::ProbeTable,
        "probe_sh" => SgResourceSource::ProbeSh,
        "g_albedo_ao" => SgResourceSource::RtView(RtView::GAlbedoAo),
        "g_normal_rough" => SgResourceSource::RtView(RtView::GNormalRough),
        "g_metal" => SgResourceSource::RtView(RtView::GMetal),
        "g_sss_profile" => SgResourceSource::RtView(RtView::SssProfile),
        "g_depth" => SgResourceSource::RtView(RtView::GDepth),
        "shadow_atlas" => SgResourceSource::RtView(RtView::ShadowAtlas),
        "point_atlas" => SgResourceSource::RtView(RtView::PointAtlas),
        "shadow_vis" => SgResourceSource::RtView(RtView::ShadowVis),
        "local_contact_mask" => SgResourceSource::RtView(RtView::ContactLocal),
        "local_shadow_mask" => SgResourceSource::RtView(RtView::LocalShadowMask),
        "sg_contact_sun" => SgResourceSource::RtView(RtView::ContactSun),
        "ssao_tex" => SgResourceSource::RtView(RtView::SsaoTex),
        // Спекулярный IBL (Этап 1 плана отражений): кубмапа префильтра и
        // BRDF LUT — общие биндинги свет-пасса (shading.wgsl @13/14).
        "env_spec" => SgResourceSource::EnvSpecCube,
        "brdf_lut" => SgResourceSource::EnvSpecBrdfLut,
        "linear_sampler" => SgResourceSource::LinearSampler,
        "point_cmp" => SgResourceSource::PointComparisonSampler,
        "sun_shadow_atlas" => SgResourceSource::SunShadowAtlas,
        // Цель записи свободного compute-графа в стеке SG15 (SG21d).
        "chain_out" => SgResourceSource::SgChainOut,
        _ => return None,
    })
}

/// Канонизация WGSL-имени типа для сравнения: пробелы выкидываются,
/// шортхэнды разворачиваются (vec2f → vec2<f32>).
fn canonical_ty(ty: &str) -> String {
    let t: String = ty.chars().filter(|c| !c.is_whitespace()).collect();
    match t.as_str() {
        "vec2f" => "vec2<f32>".into(),
        "vec3f" => "vec3<f32>".into(),
        "vec4f" => "vec4<f32>".into(),
        "vec2i" => "vec2<i32>".into(),
        "vec3i" => "vec3<i32>".into(),
        "vec4i" => "vec4<i32>".into(),
        "vec2u" => "vec2<u32>".into(),
        "vec3u" => "vec3<u32>".into(),
        "vec4u" => "vec4<u32>".into(),
        "vec2h" => "vec2<f16>".into(),
        "vec3h" => "vec3<f16>".into(),
        "vec4h" => "vec4<f16>".into(),
        "vec2b" | "vec2<bool>" => "vec2<bool>".into(),
        _ => t,
    }
}

/// Сверка ресурсной таблицы графа с реестром: на каждый ресурс — слот
/// движка с проверкой класса, типа (текстуры/сэмплеры) и ёмкости
/// (буферы). Ошибка — причина; потребитель (SG21c) уводит граф на
/// error-путь, тихо подменять биндинги нельзя.
pub fn resolve_resources(resources: &[SgResource]) -> Result<Vec<ResolvedResource>, String> {
    let mut out = Vec::new();
    for r in resources {
        let src = match engine_resource(&r.name) {
            Some(src) => src,
            // SG21d: неизвестный БУФЕР — собственность графа (пасс создаёт
            // и наполняет сам); текстуры/сэмплеры движок подставить не может.
            None if is_buffer_class(r.class) => {
                if r.group == 0 {
                    return Err(format!(
                        "ресурс {:?}: собственный буфер в группе 0 — она забрана движком (frame)",
                        r.name
                    ));
                }
                if r.min_size > GRAPH_OWNED_BUFFER_CAP {
                    return Err(format!(
                        "ресурс {:?}: собственный буфер {} Б > кэпа {} Б",
                        r.name, r.min_size, GRAPH_OWNED_BUFFER_CAP
                    ));
                }
                SgResourceSource::GraphOwned
            }
            // SG24e: неизвестные сэмплер и читаемая текстура — пользовательские
            // (сэмплер — линейный пасса, текстура — назначение в поле `texture`
            // или белая заглушка). Тип слота сверяется сразу: движок кладёт
            // строго filtering-sampler и 512² texture_2d<f32>, всё остальное —
            // честный отказ до naga (иначе ловится только на компиляции
            // пайплайна, розовым error-вариантом).
            None if r.class == SgResourceClass::Sampler => {
                if canonical_ty(&r.ty) != "sampler" {
                    return Err(format!(
                        "ресурс {:?}: пользовательский сэмплер — движок подставляет только sampler (filtering), заявлен {}",
                        r.name, r.ty
                    ));
                }
                SgResourceSource::UserSampler
            }
            None if r.class == SgResourceClass::ComparisonSampler => {
                // П.3b: compare-сэмплы (textureSampleCompare) под движковый
                // comparison_sampler.
                if canonical_ty(&r.ty) != "sampler_comparison" {
                    return Err(format!(
                        "ресурс {:?}: пользовательский comparison-сэмплер — заявлен {}",
                        r.name, r.ty
                    ));
                }
                SgResourceSource::UserComparisonSampler
            }
            None if matches!(
                r.class,
                SgResourceClass::SampledTexture | SgResourceClass::DepthTexture
            ) =>
            {
                let assignment = crate::graph_texture::GraphImageBinding::key(&r.texture);
                let binding = crate::graph_texture::GraphImageBinding::from_resource(r)
                    .ok_or_else(|| format!("unsupported sampled texture declaration: {}", r.ty))?;
                if binding.is_depth() != (r.class == SgResourceClass::DepthTexture) {
                    return Err(format!("{}: texture class does not match {}", r.name, r.ty));
                }
                if binding.needs_attachment() && !assignment.starts_with("target:") {
                    return Err(format!(
                        "{}: {} requires a real target:<material_uid>:<name> attachment",
                        r.name, r.ty
                    ));
                }
                if assignment.starts_with("target:") {
                    crate::graph_texture::parse_target_key(assignment)?;
                    if binding.dimension != wgpu::TextureViewDimension::D2 {
                        return Err(format!("{}: material targets are 2D", r.name));
                    }
                }
                SgResourceSource::UserTexture
            }
            // 1b: неизвестная storage-текстура — собственная цель записи:
            // пасс создаёт текстуру (формат из decl, внутренний размер).
            None if r.class == SgResourceClass::StorageTexture => {
                if r.group == 0 {
                    return Err(format!(
                        "ресурс {:?}: собственная storage-текстура в группе 0 — она забрана движком",
                        r.name
                    ));
                }
                let Some((_, access)) = parse_storage_texture(&r.ty) else {
                    return Err(format!(
                        "ресурс {:?}: формат storage-текстуры «{}» не поддержан \
                         (rgba8unorm, rgba16float, r32float, rgba32float, r32uint)",
                        r.name, r.ty
                    ));
                };
                if access != "write" {
                    return Err(format!(
                        "ресурс {:?}: режим доступа «{access}» — пользовательская цель \
                         подставляется только write (чтение своей записи — цепочкой шагов)",
                        r.name
                    ));
                }
                SgResourceSource::UserStorageTexture
            }
            None => {
                return Err(format!(
                    "ресурс {:?}: нет в реестре движка (bindable неизвестен)",
                    r.name
                ))
            }
        };
        // Private cloud state is available only in the actual frame layout.
        // Never let an authored group-1 resource borrow these names, or a
        // different frame binding reinterpret an unrelated uniform/texture.
        let private_binding = match src {
            SgResourceSource::CloudProjection => Some(crate::resources::CLOUD_PROJECTION_BINDING),
            SgResourceSource::CloudShadowMap => Some(3),
            _ => None,
        };
        if let Some(binding) = private_binding {
            if r.group != 0 || r.binding != binding || canonical_ty(src.ty()) != canonical_ty(&r.ty)
            {
                return Err(format!("resource {:?}: private frame binding requires group 0, binding {binding}, type {}",r.name,src.ty()));
            }
        }
        // Собственный буфер — класса графа (GraphOwned сам режим не несёт,
        // ёмкость уже проверена); движковые сверяются строго.
        if !matches!(
            src,
            SgResourceSource::GraphOwned | SgResourceSource::UserTexture
        ) && src.class() != r.class
        {
            return Err(format!(
                "ресурс {:?}: граф просит {:?}, движок даёт {:?}",
                r.name,
                r.class,
                src.class()
            ));
        }
        match src.buffer_capacity() {
            Some(cap) if cap < r.min_size => {
                return Err(format!(
                    "ресурс {:?}: буферу нужно {} Б, движок выделяет {} Б",
                    r.name, r.min_size, cap
                ));
            }
            _ => {}
        }
        // Пользовательские (SG24e): WGSL-тип диктует сам граф — слот не
        // сверяется (движок не знает, что кладёт).
        if src.buffer_capacity().is_none()
            && !matches!(
                src,
                SgResourceSource::UserTexture
                    | SgResourceSource::UserSampler
                    | SgResourceSource::UserComparisonSampler
                    | SgResourceSource::UserStorageTexture
            )
            && canonical_ty(src.ty()) != canonical_ty(&r.ty)
        {
            return Err(format!(
                "ресурс {:?}: тип {} ≠ движкового {}",
                r.name,
                r.ty,
                src.ty()
            ));
        }
        out.push(ResolvedResource {
            resource: r.clone(),
            source: src,
        });
    }
    Ok(out)
}

/// Буферные классы: их граф может владеть сам (SG21d).
fn is_buffer_class(class: SgResourceClass) -> bool {
    matches!(
        class,
        SgResourceClass::Uniform | SgResourceClass::StorageRead | SgResourceClass::StorageRw
    )
}

/// Число выходов @location свободного фрагментного графа (П.3d): пины
/// ноды FreeOutput. 0 — выходной ноды нет (compute).
pub fn free_output_count(graph: &crate::shader_graph::ShaderGraph) -> usize {
    graph
        .nodes
        .iter()
        .find_map(|n| match &n.kind {
            crate::shader_graph::SgNodeKind::FreeOutput { outputs } => Some(outputs.len()),
            _ => None,
        })
        .unwrap_or(0)
}

/// Ресурс графа вместе со слотом движка (порядок — порядок таблицы).
#[derive(Clone, Debug, PartialEq)]
pub struct ResolvedResource {
    pub resource: SgResource,
    pub source: SgResourceSource,
}

/// Запись одного ресурса (публична для превью compute-графа, П.2).
pub(crate) fn entry_of(r: &SgResource, stages: ShaderStages) -> BindGroupLayoutEntry {
    let ty = match r.class {
        SgResourceClass::Uniform => BindingType::Buffer {
            ty: BufferBindingType::Uniform,
            has_dynamic_offset: false,
            min_binding_size: buffer_size(r.min_size),
        },
        SgResourceClass::StorageRead => BindingType::Buffer {
            ty: BufferBindingType::Storage { read_only: true },
            has_dynamic_offset: false,
            min_binding_size: buffer_size(r.min_size),
        },
        SgResourceClass::StorageRw => BindingType::Buffer {
            ty: BufferBindingType::Storage { read_only: false },
            has_dynamic_offset: false,
            min_binding_size: buffer_size(r.min_size),
        },
        SgResourceClass::SampledTexture => BindingType::Texture {
            sample_type: if (r.ty.contains("multisampled") || r.texture.starts_with("load:"))
                && r.ty.contains("f32")
            {
                TextureSampleType::Float { filterable: false }
            } else {
                texture_sample_ty(&r.ty)
            },
            view_dimension: view_dimension(&r.ty),
            multisampled: r.ty.contains("multisampled"),
        },
        SgResourceClass::DepthTexture => BindingType::Texture {
            sample_type: TextureSampleType::Depth,
            view_dimension: view_dimension(&r.ty),
            multisampled: r.ty.contains("multisampled"),
        },
        SgResourceClass::StorageTexture => BindingType::StorageTexture {
            access: wgpu::StorageTextureAccess::WriteOnly,
            format: storage_format(&r.ty),
            view_dimension: view_dimension(&r.ty),
        },
        SgResourceClass::Sampler => BindingType::Sampler(SamplerBindingType::Filtering),
        SgResourceClass::ComparisonSampler => BindingType::Sampler(SamplerBindingType::Comparison),
    };
    BindGroupLayoutEntry {
        binding: r.binding,
        visibility: stages,
        ty,
        count: None,
    }
}

/// Размер буферного биндинга: 0 (старый ассет без поля) → минимально
/// допустимый; несовпадение с требованием шейдера поймает создание
/// пайплайна громкой ошибкой.
fn buffer_size(min_size: u64) -> Option<BufferSize> {
    BufferSize::new(min_size.max(4))
}

/// Тип сэмплирования из WGSL-имени текстуры («texture_2d<f32>» →
/// f32-filterable, «texture_2d<u32>» → Uint). Неизвестный скаляр —
/// Float/filterable.
fn texture_sample_ty(ty: &str) -> TextureSampleType {
    let scalar = ty
        .rsplit('<')
        .next()
        .unwrap_or(ty)
        .trim()
        .trim_end_matches('>')
        .trim();
    match scalar {
        "u32" => TextureSampleType::Uint,
        "i32" => TextureSampleType::Sint,
        _ => TextureSampleType::Float { filterable: true },
    }
}

/// Texture view dimension for the canonical WGSL type emitted from
/// Naga resource IR. Preserve 1D/3D/cube distinctions instead of silently
/// coercing all non-array types to D2.
pub(crate) fn view_dimension(ty: &str) -> TextureViewDimension {
    let ty = ty.trim();
    if ty.contains("cube_array") {
        TextureViewDimension::CubeArray
    } else if ty.contains("cube") {
        TextureViewDimension::Cube
    } else if ty.contains("_3d") {
        TextureViewDimension::D3
    } else if ty.contains("_1d") {
        TextureViewDimension::D1
    } else if ty.contains("_2d_array") {
        TextureViewDimension::D2Array
    } else {
        TextureViewDimension::D2
    }
}

/// Формат storage-текстуры из WGSL-имени («texture_storage_2d<rgba8unorm,
/// write>»). Неизвестный — rgba8unorm (несовпадение поймает биндинг).
fn storage_format(ty: &str) -> wgpu::TextureFormat {
    parse_storage_texture(ty)
        .map(|(f, _)| f)
        .unwrap_or(wgpu::TextureFormat::Rgba8Unorm)
}

/// Разбор decl storage-текстуры: формат И режим доступа. None — формат вне
/// списка (честный отказ резолва, не молчаливая подмена).
pub fn parse_storage_texture(ty: &str) -> Option<(wgpu::TextureFormat, &'static str)> {
    let inner = ty
        .split('<')
        .nth(1)
        .unwrap_or("")
        .split('>')
        .next()
        .unwrap_or("");
    let mut parts = inner.split(',');
    let fmt = parts.next().unwrap_or("").trim();
    // WGSL требует режим доступа явно; без него decl не валиден.
    let access = match parts.next()?.trim() {
        "write" => "write",
        "read_write" => "read_write",
        "read" => "read",
        _ => return None,
    };
    let format = match fmt {
        "rgba8unorm" => wgpu::TextureFormat::Rgba8Unorm,
        "rgba16float" => wgpu::TextureFormat::Rgba16Float,
        "r32float" => wgpu::TextureFormat::R32Float,
        "rgba32float" => wgpu::TextureFormat::Rgba32Float,
        "r32uint" => wgpu::TextureFormat::R32Uint,
        _ => return None,
    };
    Some((format, access))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn res(
        name: &str,
        class: SgResourceClass,
        ty: &str,
        group: u32,
        binding: u32,
        min: u64,
    ) -> SgResource {
        SgResource {
            name: name.into(),
            class,
            ty: ty.into(),
            group,
            binding,
            min_size: min,
            values: Vec::new(),
            texture: String::new(),
            imported: false,
        }
    }

    #[test]
    fn entries_group_and_sort_by_binding() {
        let table = vec![
            res(
                "b",
                SgResourceClass::SampledTexture,
                "texture_2d<f32>",
                1,
                2,
                0,
            ),
            res(
                "a",
                SgResourceClass::Uniform,
                "array<PointLight, 32>",
                0,
                1,
                2048,
            ),
            res("c", SgResourceClass::Sampler, "sampler", 1, 0, 0),
        ];
        let map = bgl_entries(&table, ShaderStages::FRAGMENT);
        assert_eq!(map.len(), 2);
        let g0 = &map[&0];
        assert_eq!(g0.len(), 1);
        assert_eq!(
            g0[0].ty,
            BindingType::Buffer {
                ty: BufferBindingType::Uniform,
                has_dynamic_offset: false,
                min_binding_size: BufferSize::new(2048),
            }
        );
        // Порядок биндингов внутри группы — по возрастанию.
        let g1 = &map[&1];
        assert_eq!([g1[0].binding, g1[1].binding], [0, 2]);
        assert_eq!(
            g1[0].ty,
            BindingType::Sampler(SamplerBindingType::Filtering)
        );
        assert_eq!(
            g1[1].ty,
            BindingType::Texture {
                sample_type: TextureSampleType::Float { filterable: true },
                view_dimension: TextureViewDimension::D2,
                multisampled: false,
            }
        );
    }

    #[test]
    fn storage_read_maps_read_only_with_element_size() {
        let table = vec![res(
            "clusters",
            SgResourceClass::StorageRead,
            "array<u32>",
            0,
            2,
            4,
        )];
        let map = bgl_entries(&table, ShaderStages::FRAGMENT);
        assert_eq!(
            map[&0][0].ty,
            BindingType::Buffer {
                ty: BufferBindingType::Storage { read_only: true },
                has_dynamic_offset: false,
                min_binding_size: BufferSize::new(4),
            }
        );
    }

    #[test]
    fn zero_min_size_clamps_to_minimum() {
        let table = vec![res("u", SgResourceClass::Uniform, "Frame", 0, 0, 0)];
        let map = bgl_entries(&table, ShaderStages::FRAGMENT);
        assert_eq!(
            map[&0][0].ty,
            BindingType::Buffer {
                ty: BufferBindingType::Uniform,
                has_dynamic_offset: false,
                min_binding_size: BufferSize::new(4),
            }
        );
    }

    #[test]
    #[ignore = "requires hardware GPU"]
    fn native_typed_image_views_gpu() {
        use wgpu::*;
        let adapter =
            pollster::block_on(Instance::default().request_adapter(&Default::default())).unwrap();
        assert_ne!(adapter.get_info().device_type, DeviceType::Cpu);
        let (device, queue) =
            pollster::block_on(adapter.request_device(&DeviceDescriptor::default())).unwrap();
        let mut cases = vec![
            (
                "texture_1d<f32>",
                TextureFormat::Rgba8Unorm,
                "textureLoad(t,0,0).x",
            ),
            (
                "texture_2d<f32>",
                TextureFormat::Rgba8Unorm,
                "textureLoad(t,vec2i(0),0).x",
            ),
            (
                "texture_2d_array<f32>",
                TextureFormat::Rgba8Unorm,
                "textureLoad(t,vec2i(0),1,0).x",
            ),
            (
                "texture_3d<f32>",
                TextureFormat::Rgba8Unorm,
                "textureLoad(t,vec3i(0),0).x",
            ),
            (
                "texture_cube<f32>",
                TextureFormat::Rgba8Unorm,
                "textureSampleLevel(t,s,vec3f(1,0,0),0).x",
            ),
            (
                "texture_cube_array<f32>",
                TextureFormat::Rgba8Unorm,
                "textureSampleLevel(t,s,vec3f(1,0,0),1,0).x",
            ),
            (
                "texture_2d<i32>",
                TextureFormat::Rgba8Sint,
                "textureLoad(t,vec2i(0),0).x",
            ),
            (
                "texture_2d<u32>",
                TextureFormat::Rgba8Uint,
                "textureLoad(t,vec2i(0),0).x",
            ),
            (
                "texture_multisampled_2d<f32>",
                TextureFormat::Rgba8Unorm,
                "textureLoad(t,vec2i(0),0).x",
            ),
            (
                "texture_depth_2d",
                TextureFormat::Depth32Float,
                "textureLoad(t,vec2i(0),0)",
            ),
            (
                "texture_depth_2d_array",
                TextureFormat::Depth32Float,
                "textureLoad(t,vec2i(0),1,0)",
            ),
            (
                "texture_depth_multisampled_2d",
                TextureFormat::Depth32Float,
                "textureLoad(t,vec2i(0),0)",
            ),
            (
                "texture_depth_cube",
                TextureFormat::Depth32Float,
                "textureSampleLevel(t,s,vec3f(1,0,0),0)",
            ),
            (
                "texture_depth_cube_array",
                TextureFormat::Depth32Float,
                "textureSampleLevel(t,s,vec3f(1,0,0),1,0)",
            ),
        ];
        for ty in [
            "texture_storage_2d<rgba8unorm, write>",
            "texture_storage_2d<rgba16float, write>",
            "texture_storage_2d<rgba32float, write>",
            "texture_storage_2d<r32float, write>",
            "texture_storage_2d<r32uint, write>",
        ] {
            cases.push((ty, parse_storage_texture(ty).unwrap().0, ""));
        }
        let output = device.create_buffer(&BufferDescriptor {
            label: None,
            size: 4,
            usage: BufferUsages::STORAGE | BufferUsages::COPY_SRC,
            mapped_at_creation: false,
        });
        let read = device.create_buffer(&BufferDescriptor {
            label: None,
            size: 256,
            usage: BufferUsages::COPY_DST | BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let sampler = device.create_sampler(&Default::default());
        for (ty, format, op) in cases {
            let storage = op.is_empty();
            let class = if storage {
                SgResourceClass::StorageTexture
            } else if ty.contains("depth") {
                SgResourceClass::DepthTexture
            } else {
                SgResourceClass::SampledTexture
            };
            let dim = view_dimension(ty);
            let dimension = match dim {
                TextureViewDimension::D1 => TextureDimension::D1,
                TextureViewDimension::D3 => TextureDimension::D3,
                _ => TextureDimension::D2,
            };
            let samples = if ty.contains("multisampled") { 4 } else { 1 };
            let mut usage = if storage {
                TextureUsages::STORAGE_BINDING | TextureUsages::COPY_SRC
            } else {
                TextureUsages::TEXTURE_BINDING
            };
            if samples > 1 {
                usage |= TextureUsages::RENDER_ATTACHMENT;
            }
            let texture = device.create_texture(&TextureDescriptor {
                label: Some(ty),
                size: Extent3d {
                    width: 4,
                    height: if dimension == TextureDimension::D1 {
                        1
                    } else {
                        4
                    },
                    depth_or_array_layers: match dim {
                        TextureViewDimension::Cube => 6,
                        TextureViewDimension::CubeArray => 12,
                        TextureViewDimension::D2Array | TextureViewDimension::D3 => 2,
                        _ => 1,
                    },
                },
                mip_level_count: 1,
                sample_count: samples,
                dimension,
                format,
                usage,
                view_formats: &[],
            });
            let view = texture.create_view(&TextureViewDescriptor {
                dimension: Some(dim),
                ..Default::default()
            });
            let bgl = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
                label: Some(ty),
                entries: &[
                    entry_of(&res("t", class, ty, 0, 0, 0), ShaderStages::COMPUTE),
                    BindGroupLayoutEntry {
                        binding: 1,
                        visibility: ShaderStages::COMPUTE,
                        ty: BindingType::Buffer {
                            ty: BufferBindingType::Storage { read_only: false },
                            has_dynamic_offset: false,
                            min_binding_size: None,
                        },
                        count: None,
                    },
                    BindGroupLayoutEntry {
                        binding: 2,
                        visibility: ShaderStages::COMPUTE,
                        ty: BindingType::Sampler(SamplerBindingType::NonFiltering),
                        count: None,
                    },
                ],
            });
            let bg = device.create_bind_group(&BindGroupDescriptor {
                label: Some(ty),
                layout: &bgl,
                entries: &[
                    BindGroupEntry {
                        binding: 0,
                        resource: BindingResource::TextureView(&view),
                    },
                    BindGroupEntry {
                        binding: 1,
                        resource: output.as_entire_binding(),
                    },
                    BindGroupEntry {
                        binding: 2,
                        resource: BindingResource::Sampler(&sampler),
                    },
                ],
            });
            let body = if storage {
                let vector = if format == TextureFormat::R32Uint {
                    "vec4u(1)"
                } else {
                    "vec4f(1)"
                };
                format!("textureStore(t,vec2i(0),{vector});")
            } else {
                let width = if dimension == TextureDimension::D1 {
                    "textureDimensions(t)"
                } else {
                    "textureDimensions(t).x"
                };
                format!("result={width}+u32({op});")
            };
            let source=format!("@group(0) @binding(0) var t:{ty}; @group(0) @binding(1) var<storage,read_write> result:u32; @group(0) @binding(2) var s:sampler; @compute @workgroup_size(1) fn main(){{{body}}}");
            let module = device.create_shader_module(ShaderModuleDescriptor {
                label: Some(ty),
                source: ShaderSource::Wgsl(source.into()),
            });
            let layout = device.create_pipeline_layout(&PipelineLayoutDescriptor {
                label: Some(ty),
                bind_group_layouts: &[Some(&bgl)],
                immediate_size: 0,
            });
            let pipeline = device.create_compute_pipeline(&ComputePipelineDescriptor {
                label: Some(ty),
                layout: Some(&layout),
                module: &module,
                entry_point: Some("main"),
                compilation_options: Default::default(),
                cache: None,
            });
            let mut enc = device.create_command_encoder(&Default::default());
            {
                let mut pass = enc.begin_compute_pass(&Default::default());
                pass.set_pipeline(&pipeline);
                pass.set_bind_group(0, &bg, &[]);
                pass.dispatch_workgroups(1, 1, 1);
            }
            if storage {
                enc.copy_texture_to_buffer(
                    texture.as_image_copy(),
                    TexelCopyBufferInfo {
                        buffer: &read,
                        layout: Default::default(),
                    },
                    Extent3d {
                        width: 1,
                        height: 1,
                        depth_or_array_layers: 1,
                    },
                );
            } else {
                enc.copy_buffer_to_buffer(&output, 0, &read, 0, 4);
            }
            queue.submit([enc.finish()]);
            let slice = read.slice(..);
            let (tx, rx) = std::sync::mpsc::channel();
            slice.map_async(MapMode::Read, move |r| tx.send(r).unwrap());
            device.poll(PollType::wait_indefinitely()).unwrap();
            rx.recv().unwrap().unwrap();
            let actual =
                u32::from_le_bytes(slice.get_mapped_range().unwrap()[..4].try_into().unwrap());
            let expected = if !storage {
                4
            } else {
                match format {
                    TextureFormat::Rgba8Unorm => u32::MAX,
                    TextureFormat::Rgba16Float => 0x3c003c00,
                    TextureFormat::R32Uint => 1,
                    _ => 1f32.to_bits(),
                }
            };
            assert_eq!(actual, expected, "{ty}");
            read.unmap();
        }
    }

    #[test]
    fn texture_name_parsing() {
        assert_eq!(
            texture_sample_ty("texture_2d< u32 >"),
            TextureSampleType::Uint
        );
        assert_eq!(
            view_dimension("texture_2d_array<f32>"),
            TextureViewDimension::D2Array
        );
        assert_eq!(
            view_dimension("texture_depth_cube"),
            TextureViewDimension::Cube
        );
        assert_eq!(view_dimension("texture_2d<f32>"), TextureViewDimension::D2);
        assert_eq!(view_dimension("texture_3d<f32>"), TextureViewDimension::D3);
        assert_eq!(
            view_dimension("texture_storage_3d<rgba16float, write>"),
            TextureViewDimension::D3
        );
        assert_eq!(view_dimension("texture_1d<f32>"), TextureViewDimension::D1);
        assert_eq!(
            view_dimension("texture_cube_array<f32>"),
            TextureViewDimension::CubeArray
        );
        assert_eq!(
            view_dimension("texture_multisampled_2d<f32>"),
            TextureViewDimension::D2,
        );
    }

    #[test]
    fn cache_key_reflects_table_changes() {
        let base = vec![
            res("u", SgResourceClass::Uniform, "Frame", 0, 0, 1024),
            res(
                "t",
                SgResourceClass::SampledTexture,
                "texture_2d<f32>",
                1,
                0,
                0,
            ),
        ];
        let k = SgBglCache::key(&base, ShaderStages::FRAGMENT);
        // Идентичная таблица — тот же ключ.
        assert_eq!(SgBglCache::key(&base, ShaderStages::FRAGMENT), k);
        // Смена размера или класса — другой ключ.
        let mut bigger = base.clone();
        bigger[0].min_size = 2048;
        assert_ne!(SgBglCache::key(&bigger, ShaderStages::FRAGMENT), k);
        let mut other_class = base.clone();
        other_class[1].class = SgResourceClass::DepthTexture;
        assert_ne!(SgBglCache::key(&other_class, ShaderStages::FRAGMENT), k);
        // Видимость — часть ключа (compute-вариант в SG21d).
        assert_ne!(SgBglCache::key(&base, ShaderStages::COMPUTE), k);
    }

    // ── Реестр движковых ресурсов (SG21b) ──

    #[test]
    fn light_wgsl_resources_fully_resolve() {
        let src = include_str!("../../../shaders/light.wgsl");
        let (graph, _fns) =
            crate::shader_graph_universal::wgsl_to_free_graph(src, "light").expect("импорт");
        let resolved =
            resolve_resources(&graph.resources).expect("все ресурсы light.wgsl покрыты реестром");
        assert_eq!(resolved.len(), graph.resources.len());
        let by_name = |n: &str| {
            resolved
                .iter()
                .find(|r| r.resource.name == n)
                .map(|r| r.source)
        };
        assert_eq!(by_name("point_lights"), Some(SgResourceSource::PointLights));
        assert_eq!(
            by_name("cloud_projection"),
            Some(SgResourceSource::CloudProjection)
        );
        assert_eq!(
            by_name("cloud_shadow_map"),
            Some(SgResourceSource::CloudShadowMap)
        );
        for name in ["cloud_projection", "cloud_shadow_map"] {
            let resource = graph.resources.iter().find(|r| r.name == name).unwrap();
            let original = resource.clone();
            for (group, binding) in [(1, original.binding), (0, original.binding + 1)] {
                let mut bad = original.clone();
                bad.group = group;
                bad.binding = binding;
                assert!(resolve_resources(&[bad]).is_err());
            }
            if name == "cloud_projection" {
                let mut bad = original.clone();
                bad.ty = "vec4u".into();
                assert!(resolve_resources(&[bad]).is_err());
                let mut bad = original.clone();
                bad.min_size = 32;
                assert!(resolve_resources(&[bad]).is_err());
                let mut bad = original.clone();
                bad.class = SgResourceClass::StorageRead;
                assert!(resolve_resources(&[bad]).is_err());
            }
        }
        assert_eq!(
            by_name("light_clusters"),
            Some(SgResourceSource::LightClusters)
        );
        assert_eq!(
            by_name("g_depth"),
            Some(SgResourceSource::RtView(RtView::GDepth))
        );
        assert_eq!(
            by_name("shadow_vis"),
            Some(SgResourceSource::RtView(RtView::ShadowVis))
        );
        assert_eq!(
            by_name("local_contact_mask"),
            Some(SgResourceSource::RtView(RtView::ContactLocal))
        );
        assert_eq!(
            by_name("point_cmp"),
            Some(SgResourceSource::PointComparisonSampler)
        );
        assert_eq!(
            by_name("linear_sampler"),
            Some(SgResourceSource::LinearSampler)
        );
    }

    #[test]
    fn unknown_and_mismatched_resources_are_rejected() {
        let one = |name: &str, class: SgResourceClass, ty: &str, min: u64| SgResource {
            name: name.into(),
            class,
            ty: ty.into(),
            group: 1,
            binding: 0,
            min_size: min,
            values: Vec::new(),
            texture: String::new(),
            imported: false,
        };
        // SG24e: неизвестная ЧИТАЕМАЯ текстура — пользовательский слот, граф
        // запускается; 1b: собственная storage-цель записи — тоже больше не
        // отказ (пасс создаёт текстуру сам; отказы группы 0/формата/dоступа —
        // в user_storage_target_validation).
        let unknown = vec![one(
            "my_custom_tex",
            SgResourceClass::StorageTexture,
            "texture_storage_2d<rgba8unorm, write>",
            0,
        )];
        let resolved = resolve_resources(&unknown).expect("storage-запись — user-цель");
        assert_eq!(resolved[0].source, SgResourceSource::UserStorageTexture);
        // Глубина, объявленная цветной текстурой, — несовпадение класса.
        let wrong_class = vec![one(
            "g_depth",
            SgResourceClass::SampledTexture,
            "texture_2d<f32>",
            0,
        )];
        assert!(resolve_resources(&wrong_class)
            .unwrap_err()
            .contains("граф просит"));
        // Цветная текстура с u32-сэмплом — несовпадение типа.
        let wrong_ty = vec![one(
            "g_albedo_ao",
            SgResourceClass::SampledTexture,
            "texture_2d<u32>",
            0,
        )];
        assert!(resolve_resources(&wrong_ty)
            .unwrap_err()
            .contains("≠ движкового"));
        // Огни сверх ёмкости движкового буфера.
        let too_big = vec![one(
            "point_lights",
            SgResourceClass::Uniform,
            "array<PointLight, 32>",
            4096,
        )];
        assert!(resolve_resources(&too_big)
            .unwrap_err()
            .contains("выделяет"));
    }

    #[test]
    fn smaller_light_array_is_allowed() {
        // Меньший массив читает начало того же движкового буфера.
        let r = vec![SgResource {
            name: "point_lights".into(),
            class: SgResourceClass::Uniform,
            ty: "array<PointLight, 16>".into(),
            group: 0,
            binding: 1,
            min_size: 1024,
            values: Vec::new(),
            texture: String::new(),
            imported: false,
        }];
        assert!(resolve_resources(&r).is_ok());
    }

    #[test]
    fn canonical_ty_expands_shorthands() {
        assert_eq!(canonical_ty("vec2f"), "vec2<f32>");
        assert_eq!(canonical_ty("texture_2d <f32>"), "texture_2d<f32>");
        assert_eq!(canonical_ty("sampler_comparison"), "sampler_comparison");
    }

    /// П.3d: число целей свободного графа — пины FreeOutput; без ноды (compute) — 0.
    #[test]
    fn free_output_count_is_pin_count() {
        use crate::shader_graph::{SgFnPin, SgNode, SgNodeKind};
        let mut g = crate::shader_graph::ShaderGraph::code_shell(crate::shader_graph::SgKind::Free);
        assert_eq!(free_output_count(&g), 0);
        g.nodes.push(SgNode::new(
            1,
            [0.0, 0.0],
            SgNodeKind::FreeOutput {
                outputs: vec![
                    SgFnPin {
                        name: "color".into(),
                        ty: "vec4f".into(),
                        default: String::new(),
                    },
                    SgFnPin {
                        name: "aux".into(),
                        ty: "vec4f".into(),
                        default: String::new(),
                    },
                ],
            },
        ));
        assert_eq!(free_output_count(&g), 2);
    }

    /// SG24e: неизвестные сэмплер и читаемая текстура — пользовательские
    /// слоты (запускают граф без реестра движка), тип не сверяется;
    /// прочие неизвестные классы — честный отказ.
    #[test]
    fn sg24e_user_texture_sampler_slots() {
        let tex = SgResource {
            name: "my_tex".into(),
            class: SgResourceClass::SampledTexture,
            ty: "texture_2d<f32>".into(),
            group: 1,
            binding: 0,
            min_size: 0,
            values: Vec::new(),
            texture: String::new(),
            imported: false,
        };
        let r = resolve_resources(std::slice::from_ref(&tex)).expect("текстура — user-слот");
        assert_eq!(r[0].source, SgResourceSource::UserTexture);

        let smp = SgResource {
            name: "my_sampler".into(),
            class: SgResourceClass::Sampler,
            ty: "sampler".into(),
            group: 1,
            binding: 1,
            min_size: 0,
            values: Vec::new(),
            texture: String::new(),
            imported: false,
        };
        let r = resolve_resources(std::slice::from_ref(&smp)).expect("сэмплер — user-слот");
        assert_eq!(r[0].source, SgResourceSource::UserSampler);

        // Сверка типов пользовательских слотов (раньше ловил только naga):
        // comparison-сэмплер в классе Sampler и не-f32 текстура — отказ.
        let cmp = SgResource {
            ty: "sampler_comparison".into(),
            ..smp.clone()
        };
        assert!(resolve_resources(std::slice::from_ref(&cmp))
            .unwrap_err()
            .contains("только sampler"));
        let u32tex = SgResource {
            ty: "texture_2d<u32>".into(),
            ..tex.clone()
        };
        assert_eq!(
            resolve_resources(std::slice::from_ref(&u32tex)).unwrap()[0].source,
            SgResourceSource::UserTexture
        );

        // Чужая storage-texture записью (1b) — собственная цель пасса.
        let storage = SgResource {
            name: "my_target".into(),
            class: SgResourceClass::StorageTexture,
            ty: "texture_storage_2d<rgba8unorm, write>".into(),
            group: 1,
            binding: 2,
            min_size: 0,
            values: Vec::new(),
            texture: String::new(),
            imported: false,
        };
        let r = resolve_resources(std::slice::from_ref(&storage)).expect("storage — user-цель");
        assert_eq!(r[0].source, SgResourceSource::UserStorageTexture);
    }

    /// 1b: пользовательская storage-цель — группа 0 отказ, формат вне
    /// списка отказ, режим доступа кроме write отказ; chain_out остаётся
    /// движковым слотом.
    #[test]
    fn user_storage_target_validation() {
        let one = |name: &str, ty: &str, group: u32| SgResource {
            name: name.into(),
            class: SgResourceClass::StorageTexture,
            ty: ty.into(),
            group,
            binding: 0,
            min_size: 0,
            values: Vec::new(),
            texture: String::new(),
            imported: false,
        };
        // Группа 0 забрана движком.
        let g0 = one("my_target", "texture_storage_2d<rgba8unorm, write>", 0);
        assert!(resolve_resources(std::slice::from_ref(&g0))
            .unwrap_err()
            .contains("группе 0"));
        // Неизвестный формат — отказ с перечнем.
        let bad_fmt = one("my_target", "texture_storage_2d<rg11bfloat, write>", 1);
        assert!(resolve_resources(std::slice::from_ref(&bad_fmt))
            .unwrap_err()
            .contains("не поддержан"));
        // read_write — честный отказ (v1 — только запись).
        let rw = one("my_target", "texture_storage_2d<r32float, read_write>", 1);
        assert!(resolve_resources(std::slice::from_ref(&rw))
            .unwrap_err()
            .contains("только write"));
        // Каждому формату из списка — своя цель (размер/биндинг резолву не важны).
        let fmts = [
            "texture_storage_2d<rgba8unorm, write>",
            "texture_storage_2d<rgba16float, write>",
            "texture_storage_2d<r32float, write>",
            "texture_storage_2d<rgba32float, write>",
            "texture_storage_2d<r32uint, write>",
        ];
        for ty in fmts {
            let r = one("my_target", ty, 1);
            let resolved = resolve_resources(std::slice::from_ref(&r)).expect(ty);
            assert_eq!(
                resolved[0].source,
                SgResourceSource::UserStorageTexture,
                "{ty}"
            );
        }
        // chain_out не стал пользовательским — по-прежнему движковый слот.
        let chain = one("chain_out", "texture_storage_2d<rgba8unorm, write>", 1);
        let resolved = resolve_resources(std::slice::from_ref(&chain)).expect("chain_out");
        assert_eq!(
            resolved[0].source,
            SgResourceSource::SgChainOut,
            "движковое имя не перехватывается"
        );
    }
}
