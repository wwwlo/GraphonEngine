//! Типы кадра: FrameResources и его поле-структуры, пассы SgFreeLightPass/SgFreeComputePass (этап R2: механический вынос из resources.rs без изменения логики).
use super::*;

/// Бинд-группы, зависящие от таргетов (пересоздаются вместе с ними).
pub(crate) struct RtGroups {
    pub(crate) light_a: BindGroup,
    pub(crate) light_b: BindGroup,
    /// Световой набор forward-пасса (по паритету shadow_vis).
    pub(crate) fwd_fill: [BindGroup; 2],
    pub(crate) fwd_receiver: [[BindGroup; 2]; 2],
    pub(crate) fwd_late_receiver: [[BindGroup; 2]; 2],
    pub(crate) sky: BindGroup,
    /// GTAO: main (raw → ao_raw) и денойз ×2 (ao_raw→ao_hist→ssao).
    pub(crate) gtao_main: BindGroup,
    pub(crate) gtao_denoise_a: BindGroup,
    pub(crate) gtao_denoise_b: BindGroup,
    /// SAO (второй AO): расчёт → блюр V → блюр H (a→b→sao).
    pub(crate) sao_main: BindGroup,
    pub(crate) sao_blur_v: BindGroup,
    pub(crate) sao_blur_h: BindGroup,
    /// Стек compute-графов (SG15): [чёт, нечет] пинг-понг + [чёт, нечет]
    /// с записью в ssao (последний граф стека).
    pub(crate) sg_compute: [BindGroup; 4],
    pub(crate) ssr: BindGroup,
    /// Темпоральный накопитель SSR (Этап 3 плана «аналог HDRP»): история
    /// в A (выход в B) / история в B (выход в A) — паритет кадра, как taa.
    pub(crate) ssr_acc_a: BindGroup,
    pub(crate) ssr_acc_b: BindGroup,
    /// GI trace читает НАКОПЛЕННЫЙ SSR (выход накопителя этого кадра):
    /// [паритет 0 (читает B), паритет 1 (читает A)].
    pub(crate) gi_trace_a: BindGroup,
    pub(crate) gi_trace_b: BindGroup,
    /// GI apply — аналогично gi_trace_a/b.
    pub(crate) gi_apply_a: BindGroup,
    pub(crate) gi_apply_b: BindGroup,
    /// Поздний custom-indirect проход (стадия custom_indirect): группа 3
    /// late-пайплайна. b0 = rt.gi, b1 = ssr_delta выхода текущего кадра
    /// [паритет 0 → B, паритет 1 → A], b2 = rt.depth.
    pub(crate) sg_screen_indirect_a: BindGroup,
    pub(crate) sg_screen_indirect_b: BindGroup,
    pub(crate) cas: BindGroup,
    /// CAS поверх выхода SMAA (читает rt.smaa_output вместо intermediate) —
    /// второй вариант группы; пасс выбирает по snapshot (SMAA вкл/выкл).
    pub(crate) cas_smaa: BindGroup,
    /// Рассеяние тумана (compute → объём): [out=A/hist=B, out=B/hist=A]
    /// — паритет кадра, как у shadow_taa.
    pub(crate) fog_scatter: [BindGroup; 2],
    /// Интеграция тумана (LightBuffer → fogged): [том A, том B] — читает
    /// том, записанный scatter'ом этого кадра.
    pub(crate) fog_apply: [BindGroup; 2],
    /// TAA с историей в A (выход в B); текущий кадр читает fogged.
    pub(crate) taa_a: BindGroup,
    /// TAA с историей в B (выход в A).
    pub(crate) taa_b: BindGroup,
    pub(crate) taa_pre: [BindGroup; 2],
    /// Display conversion: temporal/shadow parity × resolved/scratch A/scratch B.
    pub(crate) composite: [[BindGroup; 3]; 2],
    pub(crate) blit: BindGroup,
    pub(crate) blit_fallback: BindGroup,
    pub(crate) easu_fallback: BindGroup,
    /// FSR EASU: читает sharpened (фаза 5).
    pub(crate) easu: BindGroup,
    /// FSR RCAS: читает upscaled (фаза 5).
    pub(crate) rcas: BindGroup,
    /// Теневой марч Tiny Glade (фаза 5b): чтение атласа.
    pub(crate) shadow_march: BindGroup,
    /// Теневой TAA: история в A → выход B.
    pub(crate) shadow_taa_a: BindGroup,
    /// Теневой TAA: история в B → выход A.
    pub(crate) shadow_taa_b: BindGroup,
    /// Blur поля видимости: H читает vis (пишет tmp), V читает tmp (пишет vis).
    pub(crate) shadow_blur_h: BindGroup,
    pub(crate) shadow_blur_v: BindGroup,
    /// SSR-фолбэк (фаза 5c): маска/список/сцена/прокси/reflect-storage.
    pub(crate) ssr_fallback: BindGroup,
    /// Path tracer (фаза 5d/5g): два паритета — 0: история A → пишем B,
    /// 1: история B → пишем A (как taa_a/taa_b).
    pub(crate) pt_a: BindGroup,
    pub(crate) pt_b: BindGroup,
    /// Денойз à-trous по паритету (SVGF-σ из истории): [iter0..iter3,
    /// identity] × {паритет 0, паритет 1}.
    pub(crate) pt_filter: [[BindGroup; 5]; 2],
    /// Пост-полировка: [pt_display→pol_a (шаг 4), pol_a→pol_b (шаг 8)].
    pub(crate) pt_post: [BindGroup; 2],
    /// Непрямое освещение (фаза 5e): накопленное + глубина + сэмплер.
    pub(crate) indirect_apply: BindGroup,
    /// Forward-пасс стекла: инстансы + trans-список + копия сцены + глубина.
    pub(crate) glass: BindGroup,
    /// Копия fogged → scene_color (исходник сэмплирования стекла, bgl_blit).
    pub(crate) scene_color_copy: BindGroup,
    /// Мип-цепочки для mip_blit (размытие проб стекла по roughness): [l]
    /// читает уровень l, пишет уровень l+1 (bgl_blit: src + linear).
    pub(crate) scene_color_mips: Vec<BindGroup>,
    pub(crate) gi_applied_mips: Vec<BindGroup>,
    /// Частицы (этап 17): буфер записей + uniform системы + глубина.
    pub(crate) particles: BindGroup,
    /// Mesh blend: копия prepass-глубины без fade-инстансов (bgl_fade).
    pub(crate) fade: BindGroup,
    /// First four bindings select the HDR source; the remaining entries read the pyramid.
    pub(crate) bloom_down: [BindGroup; BLOOM_DOWN_GROUPS],
    pub(crate) bloom_up: [BindGroup; BLOOM_UP_LEVELS],
    /// Four HDR source views: two temporal parities and two scratch surfaces.
    pub(crate) exposure: [BindGroup; 4],
    /// Same four source views, paired with merged depth.
    pub(crate) dof: [BindGroup; 4],
    /// Same four source views for glare and lens ghosts.
    pub(crate) flares: [BindGroup; 4],
    /// Пирамида глубины (этап 34b): сид g_depth → уровень 0.
    pub(crate) depth_pyramid_seed: BindGroup,
    /// Даунсемпл: [i] читает уровень i-1, пишет уровень i.
    pub(crate) depth_pyramid_down: Vec<BindGroup>,
    /// Декали (50a): storage-массив + копии GBuffer0/1/2.
    pub(crate) decal: BindGroup,
}

/// Лейауты для пересборки rt-групп.
pub(crate) struct RtLayouts<'a> {
    pub(crate) light: &'a BindGroupLayout,
    pub(crate) fwd_light: &'a BindGroupLayout,
    pub(crate) fwd_late_light: &'a BindGroupLayout,
    pub(crate) sky: &'a BindGroupLayout,
    pub(crate) composite: &'a BindGroupLayout,
    pub(crate) blit: &'a BindGroupLayout,
    pub(crate) gtao_main: &'a BindGroupLayout,
    pub(crate) gtao_denoise: &'a BindGroupLayout,
    pub(crate) sao: &'a BindGroupLayout,
    pub(crate) sao_blur: &'a BindGroupLayout,
    pub(crate) sg_compute: &'a BindGroupLayout,
    pub(crate) taa: &'a BindGroupLayout,
    pub(crate) fog_scatter: &'a BindGroupLayout,
    pub(crate) fog_apply: &'a BindGroupLayout,
    pub(crate) ssr: &'a BindGroupLayout,
    pub(crate) ssr_acc: &'a BindGroupLayout,
    pub(crate) gi_trace: &'a BindGroupLayout,
    pub(crate) gi_apply: &'a BindGroupLayout,
    pub(crate) sg_screen_indirect: &'a BindGroupLayout,
    pub(crate) cas: &'a BindGroupLayout,
    pub(crate) easu: &'a BindGroupLayout,
    pub(crate) rcas: &'a BindGroupLayout,
    pub(crate) march: &'a BindGroupLayout,
    pub(crate) shadow_taa: &'a BindGroupLayout,
    pub(crate) shadow_blur: &'a BindGroupLayout,
    pub(crate) ssr_fallback: &'a BindGroupLayout,
    pub(crate) pt: &'a BindGroupLayout,
    pub(crate) pt_filter: &'a BindGroupLayout,
    pub(crate) pt_post: &'a BindGroupLayout,
    pub(crate) indirect_apply: &'a BindGroupLayout,
    pub(crate) glass: &'a BindGroupLayout,
    pub(crate) particles: &'a BindGroupLayout,
    pub(crate) fade: &'a BindGroupLayout,
    pub(crate) bloom: &'a BindGroupLayout,
    pub(crate) exposure: &'a BindGroupLayout,
    pub(crate) dof: &'a BindGroupLayout,
    pub(crate) flares: &'a BindGroupLayout,
    pub(crate) depth_pyramid_seed: &'a BindGroupLayout,
    pub(crate) depth_pyramid_down: &'a BindGroupLayout,
    pub(crate) decal: &'a BindGroupLayout,
}

/// Скомпилированный surface-вариант шейдер-графа (SG2). Ошибка валидации
/// не роняет кадр: вариант рисуется дефолтным gbuffer-пайплайном, текст —
/// в панель редактора.
/// Forward-пайплайны surface-варианта (только непрозрачный forward,
/// пасс forward_lit, 2026-11-11): fill (masked-заливка gbuffer:
/// depth/velocity/mask) и lit (shading поверх gi_applied), статичный +
/// скин. None у варианта — дро падает на дефолтные forward-пайплайны кадра
/// (объект остаётся видим).
pub(crate) struct SurfaceForwardPipes {
    pub(crate) early_depth: Option<(RenderPipeline, RenderPipeline)>,
    pub(crate) fill: RenderPipeline,
    pub(crate) fill_skinned: RenderPipeline,
    pub(crate) prelit_fill: Option<(RenderPipeline, RenderPipeline)>,
    pub(crate) lit: RenderPipeline,
    pub(crate) lit_skinned: RenderPipeline,
    /// Static generated Surface variant using the exact Fill vertex entry.
    pub(crate) lit_fill_depth: Option<RenderPipeline>,
    pub(crate) late: Option<SurfaceLatePipes>,
    pub(crate) late_sss: Option<SurfaceLatePipes>,
}

/// Planar-зеркальные копии lit-пайплайнов surface-варианта (доработка
/// отражений, Этап 8): те же модули fs_forward, cull перевернут
/// (зеркальная камера несобственная, обмотка треугольников flip), таргет —
/// Rgba16Float зеркала 960×540, глубина с записью (в зеркале нет
/// fill-заливки глубины, окклюзия — собственная зеркальная).
pub(crate) struct SurfacePlanarPipes {
    pub(crate) lit: RenderPipeline,
    pub(crate) lit_skinned: RenderPipeline,
}

/// Поздний custom-indirect проход (стадия custom_indirect): отдельный
/// fs_gbuffer_late того же модуля с настоящими экранными GI/SSR (группа 3).
/// Единственный таргет — gi_applied (replace), глубина read-only LessEqual.
/// Собирается жадно вместе с вариантом, но только для графов с экранными
/// нодами (редкие); None — поздний проход такой граф не рисует (остаётся
/// ранний direct-only цвет).
pub(crate) struct SurfaceLatePipes {
    pub(crate) pipe: RenderPipeline,
    pub(crate) pipe_skinned: RenderPipeline,
}

pub(crate) struct ParticleVariant {
    pub uid: u64,
    pub static_key: u64,
    pub pipeline: Option<RenderPipeline>,
    pub depth_pipeline: Option<RenderPipeline>,
    pub merged_depth_pipeline: Option<RenderPipeline>,
    pub motion_pipeline: Option<RenderPipeline>,
    pub depth_motion_pipeline: Option<RenderPipeline>,
    pub hashed_pipeline: Option<RenderPipeline>,
    pub distortion_pipeline: Option<RenderPipeline>,
    /// Теневой depth-only пайплайн particle caster'ов (CSM, шаблон
    /// particles_shadow.wgsl, группа 0 — bgl_shadow_sg_vp). None — ошибка
    /// кодогена/валидации тени; пасс рисует built-in пайплайном, color
    /// pipeline варианта при этом остаётся живым.
    pub shadow: Option<RenderPipeline>,
    /// То же для граней точечных источников (линейная дистанция/радиус).
    pub point_shadow: Option<RenderPipeline>,
    /// Редуцированная shadow-alpha цепочка реально читает DepthFade.
    /// Нужна планировщику кадра: main-camera depth должна быть готова
    /// до CSM/point-shadow, иначе g1b2 содержал бы глубину прошлого кадра.
    pub(crate) shadow_uses_depth_fade: bool,
}

/// Скомпилированный вариант прохода многопроходного материала. Ключ кэша —
/// (shader uid, стат-ключ, хэш layout); layout хранится рядом, потому что
/// attachment'ы/чтения зависят от него.
pub(crate) struct MaterialPassVariant {
    pub shader: u64,
    pub material_uid: u64,
    pub pass_name: String,
    /// Позиция в текущем pass-list; обновляется даже для тёплого кэша.
    pub order: usize,
    pub after: Vec<String>,
    pub phase: crate::material_pass::PassPhase,
    pub layout: crate::material_pass::MaterialPassLayout,
    pub pipeline: Option<wgpu::RenderPipeline>,
    pub pipeline_skinned: Option<wgpu::RenderPipeline>,
    /// BGL группы 2 для чтения целей; None — у прохода нет reads.
    pub read_bgl: Option<wgpu::BindGroupLayout>,
    pub error: Option<String>,
}

/// Один draw-бакет MaterialPass: геометрия как у GraphDraw, но вариант —
/// MaterialPassVariant, а не surface-вариант.
#[derive(Clone, Copy, Debug)]
pub(crate) struct MaterialPassDraw {
    pub variant: usize,
    pub mesh: u32,
    pub byte_offset: u32,
    pub params_offset: u32,
    pub count: u32,
    pub first_index: u32,
    pub index_count: u32,
    pub lod: u8,
    pub depth: f32,
    /// Two-Phase compacted camera slot for geometry execution. Fullscreen
    /// passes intentionally keep None and execute by their own conditions.
    pub camera_slot: Option<u32>,
}

/// Material-local render target: текстура + view + метаданные для пересоздания.
pub(crate) struct MaterialTarget {
    /// A valid pre-light writer stores this attachment before Free Graph consumers.
    pub free_readable: bool,
    /// Держит текстуру живой; view используется рендером.
    #[allow(dead_code)]
    pub texture: wgpu::Texture,
    pub view: wgpu::TextureView,
    pub format: wgpu::TextureFormat,
    pub size: (u32, u32),
    pub last_used: u64,
}

pub(crate) struct GlassOitPipeline {
    pub pipeline: RenderPipeline,
    pub independent_of_hdr: bool,
}

pub(crate) struct SurfaceVariant {
    pub uid: u64,
    /// Хэш набора статических значений (SG11b): 0 — дефолты.
    pub static_key: u64,
    pub error: Option<String>,
    pub gbuffer: Option<RenderPipeline>,
    pub gbuffer_skinned: Option<RenderPipeline>,
    pub early_depth: Option<(RenderPipeline, RenderPipeline)>,
    /// Теневые depth-only пайплайны с фрагментом графа (редуцированным до
    /// «Альфы», шаблон sg_shadow.wgsl); None — класс без теневой стадии
    /// (Glass/Post/…) либо дефолтное тело недоступно.
    pub shadow: Option<RenderPipeline>,
    pub shadow_skinned: Option<RenderPipeline>,
    /// Теневые пайплайны граней точечных (глубина — линейная дистанция).
    pub shadow_point: Option<RenderPipeline>,
    pub shadow_point_skinned: Option<RenderPipeline>,
    /// Forward-пайплайн стекла (SG3; только у Glass-графов).
    pub glass: Option<RenderPipeline>,
    /// Opt-in forward color depth write, distinct from TransparentDepth.
    pub glass_zwrite: bool,
    /// Weighted blended OIT pipeline for Alpha/Additive glass graphs.
    /// Replace/refraction variants keep this None and use globally sorted draws.
    pub glass_oit: Option<GlassOitPipeline>,
    /// Native per-pixel gather/replay. None for raw WGSL, unsupported devices or compile failure.
    pub hybrid: Option<super::hybrid_material::HybridMaterial>,
    /// Glass material motion pass; fragment discard and alpha match glass color.
    pub glass_motion: Option<RenderPipeline>,
    pub glass_deform_motion: Option<RenderPipeline>,
    pub glass_deform_motion_reset: Option<RenderPipeline>,
    /// Depth-only Shader Graph glass pipeline: same vertex displacement,
    /// writes rt.depth_transparent, never opaque or composite depth.
    /// None — класс без стекольной стадии (собирается только у Glass).
    pub glass_depth: Option<RenderPipeline>,
    /// Glass graphs with Alpha/Additive are rendered in the ordinary
    /// transparency phase. Replace graphs use the refractive phase.
    pub glass_blended: bool,
    /// Authored tie-break for coincident transparent sections of one mesh.
    pub glass_sort_priority: i16,
    /// Forward-путь непрозрачного материала (render_path=Forward): собран
    /// из MESH_FORWARD_WGSL с блоком графа (графовые ресурсы — группа 2).
    /// Сборка ЛЕНИВАЯ (Э5 v2): не здесь, а в encode по списку forward-
    /// бакетов кадра (`FrameResources::ensure_forward_pipes`) — вариант не
    /// видит флага рендер-пути материала, и жадная сборка для каждого
    /// surface-варианта заметна при десятках SG-графов в сцене.
    pub forward: Option<SurfaceForwardPipes>,
    /// Маркер ленивой сборки (Э5 v2): ensure_forward_pipes уже
    /// предпринимал попытку (даже неудачную — forward остался None, дро
    /// падает на дефолтные forward-пайплайны кадра). Без маркера битый
    /// граф пересобирался бы каждый кадр. Сброс — пересозданием варианта
    /// (правка графа/статиков перекомпилирует вариант, маркер встаёт
    /// заново вместе с forward: None).
    pub forward_attempted: bool,
    /// Planar-зеркальные lit-пайплайны (доработка отражений, Этап 8):
    /// ленивая сборка в ensure_planar_pipes по бакетам зеркала
    /// (graph_draws + forward_graph_draws), только при включённом planar.
    /// None — дро в зеркале падает на дефолтный planar-вариант кадра
    /// (паритет фолбэков main-путей: битый/raw-вариант виден дефолтным
    /// материалом, а не исчезает из отражения).
    pub planar: Option<SurfacePlanarPipes>,
    /// Маркер ленивой сборки зеркальных пайплайнов (как forward_attempted).
    pub planar_attempted: bool,
    /// Поздний custom-indirect проход: Some только у deferred surface-графов
    /// с экранными GI/SSR-нодами (graph_uses_screen_indirect).
    pub late: Option<SurfaceLatePipes>,
    /// Fullscreen-пайплайн пост-эффекта (SG4; Post-графы).
    // The dependency bit is reflected once from the reachable fragment IR:
    // library reimports must invalidate temporal color only for a material reader.
    pub post: Option<(RenderPipeline, bool)>,
    /// Fullscreen-пайплайн бейка неба (класс Sky): радианс → equirect.
    pub sky_bake: Option<(RenderPipeline, crate::passes::sky::SkyDependencies)>,
    /// Compute-пайплайн стека сцены (SG15; Compute-графы).
    pub compute: Option<ComputePipeline>,
}

/// Один дро граф-инстансов (SG2) или секций меша (41c): CPU-список в слоте
/// хвоста cull-буфера.
#[derive(Clone, Copy, Debug)]
pub(crate) struct GraphDraw {
    /// All source members are guaranteed to discard in the engine depth-only
    /// shader, independent of LOD, coverage, or the camera visibility subset.
    pub depth_faded: bool,
    /// A camera-independent LOD0 list draws this stock mesh into probes.
    pub probe_base: bool,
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
    /// Уровень дро (49e): 0 — тесселированный слот (тесс-меши) / LOD0.
    pub lod: u8,
    /// Transparent: farthest view-space depth of this draw chunk, used for
    /// approximate back-to-front bucket sorting. Other paths preserve their
    /// distance-squared key. Multi-bucket overlap still requires global sort
    /// or OIT; a chunk key alone does not guarantee per-fragment layering.
    pub depth: f32,
    pub glass_depth: bool,
}

/// Секционный дро с дефолтным PBR-пайплайном (41c): не индекс
/// surface_variants.
pub(crate) const DEFAULT_PIPELINE_VARIANT: usize = usize::MAX;

// These are PSO identifiers, not indices into the SG variant array. The
// same key is used by the persistent camera and shadow memberships.
pub(crate) fn stock_pbr_variant(i: &crate::snapshot::InstanceSnapshot) -> usize {
    use crate::shader_graph::SgCull;
    if !i.uses_sided_pbr() {
        return DEFAULT_PIPELINE_VARIANT;
    }
    let determinant = glam::Mat3::from_mat4(i.model).determinant();
    if !determinant.is_finite() || determinant == 0.0 {
        return DEFAULT_PIPELINE_VARIANT;
    }
    let mode = match i.material.cull {
        SgCull::Back => 1,
        SgCull::Front => 2,
        SgCull::Off => return DEFAULT_PIPELINE_VARIANT,
    };
    DEFAULT_PIPELINE_VARIANT - mode - 2 * usize::from(determinant < 0.0)
}

pub(crate) fn stock_pbr_cull(variant: usize) -> Option<crate::shader_graph::SgCull> {
    use crate::shader_graph::SgCull;
    match DEFAULT_PIPELINE_VARIANT - variant {
        0 => Some(SgCull::Off),
        1 | 3 => Some(SgCull::Back),
        2 | 4 => Some(SgCull::Front),
        _ => None,
    }
}

pub(crate) fn stock_pbr_mirrored(variant: usize) -> bool {
    matches!(DEFAULT_PIPELINE_VARIANT - variant, 3 | 4)
}

impl GraphDraw {
    pub(crate) fn pbr_cull(&self) -> Option<crate::shader_graph::SgCull> {
        stock_pbr_cull(self.variant)
    }

    pub(crate) fn pbr_mirrored(&self) -> bool {
        stock_pbr_mirrored(self.variant)
    }
}
/// Весь индексный буфер меша — обычный SG-бакет без секций.
pub(crate) const WHOLE_MESH_SECTION: u32 = u32::MAX;

/// Рантайм свободного light-графа (SG21c): пайплайн + бинд-группы 1 по
/// паритету (shadow_vis читает историю shadow TAA своего паритета).
pub struct SgFreeLightPass {
    /// Хэш кодогена: правки графа перекомпилируют пасс.
    pub(crate) hash: u64,
    /// Хэш значений собственных буферов (SG21d): смена = upload без
    /// перекомпиляции пайплайна.
    pub(crate) values_hash: u64,
    pub pipeline: RenderPipeline,
    /// Preserve layout identity across bind-group-only hot reloads.
    pub(crate) group1_layout: BindGroupLayout,
    pub(crate) groups: [BindGroup; 2],
    /// Граф-собственные буферы (SG21d) — держатель живости биндингов.
    #[allow(dead_code)]
    pub(crate) owned: Vec<Buffer>,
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
    pub(crate) hash: u64,
    pub(crate) values_hash: u64,
    pub pipeline: ComputePipeline,
    /// Reuse this layout alongside the unchanged compute pipeline on
    /// texture reimports and physical pool reallocations.
    pub(crate) group1_layout: BindGroupLayout,
    pub workgroup: [u32; 3],
    pub group1: BindGroup,
    /// Граф-собственные буферы (имя → буфер) — живость биндингов + upload.
    pub(crate) owned: Vec<(String, Buffer)>,
    /// Пользовательские storage-цели записи (1b) — живость view'ов.
    #[allow(dead_code)]
    pub(crate) owned_tex: Vec<(String, Texture, TextureView)>,
}

/// GPU-состояние тесселяции одного меша (вариант «меш целиком»: слот LOD0
/// записи заменяется этими буферами, запечённые LOD уходят в слоты 1..,
/// грубейший уровень отбрасывается). Буферы результата — тот же формат
/// [f32;16]/u32, рисует существующий indirect-путь без новых пайплайнов.
/// План кадра (prepare) ставит `pending`; стадия tessellate заполняет буферы
/// один раз (Static) или каждый кадр (Dynamic).
pub(crate) struct TessGpuState {
    /// Настройки последнего заполнения (смена → пересоздание буферов).
    pub settings: crate::tess::TessSettings,
    /// Поколение исходного меша при последнем заполнении: реимпорт меняет
    /// геометрию — буферы пересоздаются, группа пересобирается.
    pub mesh_generation: u64,
    /// Число треугольников исходного LOD0 — база всех счётчиков.
    pub tris: u64,
    /// Фактор, реально применённый при последнем заполнении (после клампа
    /// под MAX_TESS_VERTS) — косвенно версионирует содержимое буферов.
    pub factor: u32,
    pub vert_count: u64,
    pub index_count: u64,
    pub vertex_buffer: Buffer,
    pub index_buffer: Buffer,
    /// Стадия 2 цепной тесселяции (factor2 = 0 — выключена в настройках).
    /// Заполняется вторым диспатчем cs_tessellate поверх выхода стадии 1.
    pub factor2: u32,
    pub vert2_count: u64,
    pub index2_count: u64,
    pub vertex_buffer2: Option<Buffer>,
    pub index_buffer2: Option<Buffer>,
    /// Проксимити-решение кадра (prepare): стадия 2 живёт и рисуется.
    /// Гистерезис хранится прошлым значением этого флага.
    pub stage2_active: bool,
    /// Единый масштаб диапазонов/счётчиков дро: квадрат эффективного
    /// фактора (factor·(stage2_active ? factor2 : 1))². Обновляется в
    /// prepare — пассы и encode только читают.
    pub effective_n2: u64,
    /// Бинд-группа стадии 2 (src = буферы стадии 1, dst = свои).
    pub group2: Option<BindGroup>,
    /// Бинд-группа cs_tessellate этого меша; пересобирается при смене
    /// view data-массива карт (рост библиотеки текстур).
    pub group: Option<BindGroup>,
    /// Версия привязок физических пулов на момент сборки группы.
    pub group_data_tex_version: u64,
    /// Заполнить буферы в стадии tessellate текущего кадра.
    pub pending: bool,
}

pub struct FrameResources {
    // Лейауты (публичные используются тестами/расширениями).
    pub bgl_frame: BindGroupLayout,
    #[allow(dead_code)]
    pub(crate) bgl_geometry: BindGroupLayout,
    #[allow(dead_code)]
    pub(crate) bgl_geometry_sg: BindGroupLayout,
    #[allow(dead_code)]
    pub(crate) bgl_cull_compute: BindGroupLayout,
    pub(crate) bgl_shadow_vp: BindGroupLayout,
    pub(crate) bgl_shadow_sg_vp: BindGroupLayout,
    pub(crate) bgl_shadow_sg_geom: BindGroupLayout,
    pub(crate) bgl_shadow_cull: BindGroupLayout,
    #[allow(dead_code)]
    pub(crate) bgl_light: BindGroupLayout,
    pub(crate) bgl_forward_light: BindGroupLayout,
    pub(crate) bgl_forward_late_light: BindGroupLayout,
    /// Режим кодирования нормалей GBuffer1 (выбор редактора, константа для
    /// игры). Меняется через `ensure_gbuffer_normals_mode` — ребилд таргетов,
    /// gbuffer-семейства пайплайнов и SG-кешей (образец ensure_shadow_atlas).
    pub(crate) normals_mode: crate::passes::gbuffer::NormalsMode,
    /// Поколение пересоздания RenderTargets по размеру (resize/смена scale).
    /// Инкрементируется в `ensure_size`; рендерер сравнивает его и сбрасывает
    /// историю кадра, даже если таргеты пересоздал `overlay_view` до encode.
    pub(crate) rt_size_generation: u64,
    /// Поколение пересоздания shared-таргетов (resize и смена normal-режима).
    /// Native async compute инициализирует shared-набор заново при смене.
    pub(crate) rt_shared_generation: u64,
    pub(crate) advanced_post: crate::advanced_post::AdvancedPost,
    pub(crate) local_graph_mix: Option<crate::passes::post::LocalGraphMix>,
    pub(crate) bgl_sky: BindGroupLayout,
    /// Бейк спекулярного IBL (env_spec_bake.wgsl): источник неба + мипы
    /// кубмапы storage + BRDF LUT storage. Хранится в FrameResources, т.к.
    /// группа пересобирается в ensure_sky_env (как sky-группа).
    pub(crate) bgl_env_spec: BindGroupLayout,
    pub(crate) bgl_composite: BindGroupLayout,
    pub(crate) bgl_bloom: BindGroupLayout,
    pub(crate) bgl_exposure: BindGroupLayout,
    pub(crate) bgl_depth_pyramid_seed: BindGroupLayout,
    pub(crate) bgl_depth_pyramid_down: BindGroupLayout,
    pub(crate) bgl_dof: BindGroupLayout,
    pub(crate) bgl_flares: BindGroupLayout,
    pub(crate) bgl_blit: BindGroupLayout,
    pub(crate) bgl_ui: BindGroupLayout,
    #[allow(dead_code)]
    pub(crate) bgl_sg_post: BindGroupLayout,
    pub(crate) bgl_gtao_main: BindGroupLayout,
    pub(crate) bgl_gtao_denoise: BindGroupLayout,
    pub(crate) bgl_frame_compute: BindGroupLayout,
    pub(crate) bgl_sg_compute: BindGroupLayout,
    pub(crate) bgl_taa: BindGroupLayout,
    pub(crate) bgl_sao: BindGroupLayout,
    pub(crate) bgl_sao_blur: BindGroupLayout,
    pub(crate) bgl_decal: BindGroupLayout, // используется decal_pipeline + группы декалей
    #[allow(dead_code)]
    pub(crate) bgl_fog_scatter: BindGroupLayout,
    pub(crate) bgl_fog_apply: BindGroupLayout,
    pub(crate) bgl_ssr: BindGroupLayout,
    pub(crate) bgl_ssr_acc: BindGroupLayout,
    pub(crate) bgl_gi_trace: BindGroupLayout,
    pub(crate) bgl_gi_apply: BindGroupLayout,
    pub(crate) bgl_sg_screen_indirect: BindGroupLayout,
    pub(crate) bgl_sg_forward_vgsf: BindGroupLayout,
    pub(crate) bgl_cas: BindGroupLayout,
    pub(crate) bgl_dlaa: BindGroupLayout,
    pub(crate) bgl_smaa_weights: BindGroupLayout,
    pub(crate) bgl_smaa_blend: BindGroupLayout,
    pub(crate) bgl_easu: BindGroupLayout,
    pub(crate) bgl_rcas: BindGroupLayout,
    pub(crate) bgl_shadow_march: BindGroupLayout,
    pub(crate) bgl_shadow_taa: BindGroupLayout,
    pub(crate) bgl_shadow_blur: BindGroupLayout,
    pub(crate) bgl_ssr_fallback: BindGroupLayout,
    pub(crate) bgl_pt: BindGroupLayout,
    pub(crate) bgl_pt_filter: BindGroupLayout,
    pub(crate) bgl_pt_post: BindGroupLayout,
    #[allow(dead_code)]
    pub(crate) bgl_indirect_apply: BindGroupLayout,
    #[allow(dead_code)]
    pub(crate) bgl_glass: BindGroupLayout,
    #[allow(dead_code)]
    pub(crate) bgl_glass_sg: BindGroupLayout,
    #[allow(dead_code)]
    pub(crate) bgl_particles: BindGroupLayout,
    #[allow(dead_code)]
    pub(crate) bgl_fade: BindGroupLayout,
    pub(crate) bgl_tessellate: BindGroupLayout,

    pub shadow_pipeline: PbrCullPipeline,
    pub gbuffer_pipeline: PbrCullPipeline,
    /// Скин-варианты (этап 13c): вторая vertex-запись + палитра joint-матриц.
    pub shadow_skinned_pipeline: PbrCullPipeline,
    pub gbuffer_skinned_pipeline: PbrCullPipeline,
    /// Z-prepass (depth_prepass): depth-only силуэт gbuffer (fs_prepass).
    pub prepass_pipeline: PbrCullPipeline,
    pub prepass_skinned_pipeline: PbrCullPipeline,
    pub(crate) occlusion_prepass_pipeline: PbrCullPipeline,
    pub(crate) occlusion_prepass_skinned_pipeline: PbrCullPipeline,
    /// Masked-заливка непрозрачного forward: depth/velocity/mask только.
    pub gbuffer_fill_pipeline: PbrCullPipeline,
    pub gbuffer_fill_skinned_pipeline: PbrCullPipeline,
    /// Forward-пасс (forward_lit): shading поверх gi_applied.
    pub forward_lit_pipeline: PbrCullPipeline,
    pub forward_lit_skinned_pipeline: PbrCullPipeline,
    /// Planar reflections (Этап 5): зеркальные пайплайны (cull флипнут).
    pub planar_lit_pipeline: PbrCullPipeline,
    pub planar_lit_skinned_pipeline: PbrCullPipeline,
    /// Material override (этап 34c): та же геометрия, атрибут в LightBuffer.
    pub debug_override_pipeline: PbrCullPipeline,
    pub debug_override_skinned_pipeline: PbrCullPipeline,
    /// Wireframe (этап 34d): LineList по edge-индексам, read-only глубина.
    pub debug_wireframe_pipeline: RenderPipeline,
    pub debug_wireframe_skinned_pipeline: RenderPipeline,
    /// Overdraw-хитмапы (этап 34e): аддитивный счёт слоёв в LightBuffer.
    pub debug_overdraw_pipeline: PbrCullPipeline,
    pub debug_overdraw_skinned_pipeline: PbrCullPipeline,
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
    pub(crate) grid_vertex_capacity: u64,
    /// Вспышка полигонов поверхности (клик в «Поверхностях» инспектора):
    /// аддитивный TriangleList в fogged, read-only глубина.
    pub surface_flash_pipeline: RenderPipeline,
    /// Треугольники поверхности (pos), заливаются один раз на вспышку.
    pub surface_flash_vertex_buffer: Buffer,
    /// Число вершин вспышки (0 — пасс не рисует).
    pub surface_flash_vertex_count: u32,
    /// Ёмкость `surface_flash_vertex_buffer` в f32; растёт при необходимости.
    pub(crate) surface_flash_vertex_capacity: u64,
    /// Uniform вспышки (mat4 модели + vec4 цвета), пишется каждый кадр.
    pub surface_flash_uniform_buffer: Buffer,
    pub surface_flash_group: BindGroup,
    /// Адрес последнего залитого Arc<Vec<f32>> — та же вспышка не
    /// перезаливается (матрица/цвет едут в uniform).
    pub(crate) surface_flash_verts_uploaded: usize,
    pub light_pipeline: RenderPipeline,
    pub(crate) prelit_light_pipeline: super::frame_init::PrelitLightPipeline,
    pub(crate) sss_diffusion: super::SssDiffusion,
    pub(crate) contact_shadows: super::ContactShadows,
    /// Универсальный пасс (SG21c): свободный граф-замена deferred light.
    /// None — встроенный (нет графа, реестр не сошёлся, компиляция упала).
    pub sg_free_light: Option<SgFreeLightPass>,
    /// Внутренний размер, под который собраны бинд-группы sg_free_light:
    /// ресайз пересоздаёт rt-текстуры — кэш с видами старых подлежит
    /// перестройке (штамп сравнивается в fast-path).
    pub(crate) sg_free_light_size: (u32, u32),
    /// Свободные compute-графы (SG21d): стек SG15-стиля, по шагу на граф.
    pub sg_free_compute: Vec<SgFreeComputePass>,
    /// Размер бинд-групп стека free compute (те же rt-виды + пользовательские
    /// storage-цели 1b) — см. sg_free_light_size.
    pub(crate) sg_free_compute_size: (u32, u32),
    pub sky_pipeline: RenderPipeline,
    pub(crate) probe_sky_pipeline: RenderPipeline,
    /// Бейк спекулярного IBL: префильтр кубмапы + BRDF LUT (пасс env_spec).
    pub env_spec_pipeline: ComputePipeline,
    pub env_spec_brdf_pipeline: ComputePipeline,
    pub composite_pipeline: RenderPipeline,
    pub blit_pipeline: RenderPipeline,
    /// Игровой UI (Этап 1, docs/ui.md): квады из атласа (глифы/заливки).
    pub ui_pipeline: RenderPipeline,
    /// GTAO (XeGTAO-подобный): интеграл + денойз ×2 (compute, full-res).
    pub gtao_main_pipeline: RayPipeline<ComputePipeline>,
    pub gtao_denoise_pipeline: ComputePipeline,
    pub gtao_denoise_final_pipeline: ComputePipeline,
    /// SAO (второй AO, порт GShade AO_SAO): расчёт + блюр V/H.
    pub sao_pipeline: RenderPipeline,
    pub sao_blur_v_pipeline: RenderPipeline,
    pub sao_blur_h_pipeline: RenderPipeline,
    pub taa_pipeline: RenderPipeline,
    pub bloom_down0_pipeline: RenderPipeline,
    pub bloom_down_pipeline: RenderPipeline,
    pub bloom_up_pipeline: RenderPipeline,
    pub exposure_pipeline: ComputePipeline,
    /// Пирамида глубины (этап 34b): сид и max-даунсемпл.
    pub depth_pyramid_seed_pipeline: ComputePipeline,
    pub depth_pyramid_down_pipeline: ComputePipeline,
    pub dof_pipeline: RenderPipeline,
    /// DLAA: edge (intermediate → dlaa, Rgba8Unorm) и fuse (dlaa →
    /// intermediate, формат свопчейна).
    pub dlaa_edge_pipeline: RenderPipeline,
    pub dlaa_fuse_pipeline: RenderPipeline,
    /// SMAA 1x (порт SMAA.h v2.8): edge (intermediate → smaa_edges,
    /// Rgba8Unorm, тот же bgl_dlaa), weights (smaa_edges → smaa_weights,
    /// bgl_smaa_weights), blend (intermediate+smaa_weights → smaa_output,
    /// формат свопчейна).
    pub smaa_edge_pipeline: RenderPipeline,
    pub smaa_weights_pipeline: RenderPipeline,
    pub smaa_blend_pipeline: RenderPipeline,
    pub flares_pipeline: RenderPipeline,
    pub decal_pipeline: RenderPipeline,
    pub(crate) decal_graph_pipeline: Option<RenderPipeline>,
    pub(crate) decal_graph_key: Vec<(u64, u64)>,
    pub fog_scatter_pipeline: wgpu::ComputePipeline,
    pub fog_apply_pipeline: RenderPipeline,
    pub ssr_pipeline: RenderPipeline,
    pub ssr_acc_pipeline: RenderPipeline,
    pub(crate) gi_world_trace_pipeline: RayPipeline<RenderPipeline>,
    pub gi_trace_pipeline: RayPipeline<RenderPipeline>,
    pub(crate) gi_directional_trace_pipeline: RayPipeline<RenderPipeline>,
    pub gi_apply_pipeline: RenderPipeline,
    pub cas_pipeline: RenderPipeline,
    /// Куллинг фазы 5: обнуление счётчиков и фрустум-компакция.
    pub cull_pipeline: wgpu::ComputePipeline,
    pub(crate) cull_late_pipeline: ComputePipeline,
    pub(crate) graph_early_pipeline: ComputePipeline,
    pub(crate) graph_final_pipeline: ComputePipeline,
    pub(crate) late_dispatch_buffer: Buffer,
    pub(crate) frame_has_sided_pbr: bool,
    pub(crate) frame_disable_sided_pbr: bool,
    pub(crate) frame_two_phase: bool,
    /// Shared by preparation and encoding; never reuse an atlas from an earlier frame.
    pub(crate) frame_planar_shadow_cascades: usize,
    pub(crate) planar_updates: crate::stage::planar_updates::PlanarUpdateScheduler,
    pub(crate) planar_resident_sizes: crate::stage::planar_updates::Sizes,
    pub(crate) planar_frame_params: crate::stage::planar_updates::Params,
    pub(crate) planar_resolved: crate::snapshot::PlanarSlotMap,
    pub(crate) planar_frame_sizes: [Option<(u32,u32)>; crate::snapshot::MAX_PLANAR_CAPTURES],
    pub(crate) planar_slot_upload: [Option<Buffer>; crate::snapshot::MAX_PLANAR_CAPTURES],
    pub(crate) planar_slot_shadows: [usize; crate::snapshot::MAX_PLANAR_CAPTURES],
    pub(crate) planar_slot_glass: [Vec<GraphDraw>; crate::snapshot::MAX_PLANAR_CAPTURES],
    pub(crate) planar_capture_scheduled: bool,
    pub(crate) planar_clear_clusters: bool,
    pub(crate) frame_history_hiz_scheduled: bool,
    /// Restart-only rollout flag. Leave the extra PSO unbuilt by default.
    pub(crate) forward_exact_depth_enabled: bool,
    pub(crate) forward_fill_reuse_enabled: bool,
    pub(crate) frame_forward_fill_reuse: bool,
    pub(crate) frame_forward_depth_matched: bool,
    pub(crate) frame_forward_sss_valid: bool,
    /// Отсев кастеров теней (38c): компакция в per-(объём, меш) списки.
    pub shadow_cull_pipeline: wgpu::ComputePipeline,
    /// FSR 1.0 (фаза 5): апскейл EASU и шарпенинг RCAS.
    pub easu_pipeline: RenderPipeline,
    pub rcas_pipeline: RenderPipeline,
    /// SSAA resolve (render_scale > 1): bilinear-даунсэмпл перед RCAS.
    pub downsample_pipeline: RenderPipeline,
    /// Мягкие тени Tiny Glade (фаза 5b): марч и накопление.
    pub shadow_march_pipeline: RenderPipeline,
    pub shadow_taa_pipeline: RenderPipeline,
    pub shadow_blur_pipeline_h: RenderPipeline,
    pub shadow_blur_pipeline_v: RenderPipeline,
    /// SSR-фолбэк (фаза 5c): компакция промахов + BVH-трасса.
    pub ssr_fallback_pipeline: RayPipeline<ComputePipeline>,
    /// Path tracer (фаза 5d): прогрессивное накопление сэмплов.
    pub pt_trace_pipeline: RayPipeline<ComputePipeline>,
    pub(crate) wavefront: crate::raytracing::wavefront::WavefrontRuntime,
    pub(crate) webray_profile: crate::raytracing::webray_profile::Runtime,
    pub pt_resolve_pipeline: wgpu::ComputePipeline,
    pub pt_filter_pipeline: wgpu::ComputePipeline,
    pub pt_post_pipeline: wgpu::ComputePipeline,
    /// Непрямое освещение (фаза 5e): аддитивное применение к LightBuffer.
    pub indirect_apply_pipeline: RenderPipeline,
    pub glass_pipeline: RenderPipeline,
    pub(crate) planar_glass_pipeline: RenderPipeline,
    pub glass_motion_pipeline: RenderPipeline,
    pub glass_deform_motion_pipeline: RenderPipeline,
    pub glass_deform_motion_reset_pipeline: RenderPipeline,
    pub glass_depth_pipeline: RenderPipeline,
    pub scene_color_copy_pipeline: RenderPipeline,
    /// Даунсэмпл мип-цепочек scene_color/gi_applied (размытие проб стекла).
    pub mip_blit_pipeline: RenderPipeline,
    pub planar_mip_blit_pipeline: RenderPipeline,
    /// Частицы: premultiplied color, opt-in depth/motion и hot-air pass.
    pub particle_pipeline: RenderPipeline,
    pub particle_depth_pipeline: RenderPipeline,
    pub particle_merged_depth_pipeline: RenderPipeline,
    pub particle_motion_pipeline: RenderPipeline,
    pub particle_depth_motion_pipeline: RenderPipeline,
    pub particle_hashed_pipeline: RenderPipeline,
    pub particle_distortion_pipeline: RenderPipeline,
    /// Частицы в тенях: built-in alpha-only caster'ы (CSM и грани точечных).
    pub(crate) particle_shadow_pipeline: RenderPipeline,
    pub(crate) particle_shadow_point_pipeline: RenderPipeline,
    /// Тесселяция (compute): подразделение + выдавливание по текстуре высот.
    pub tessellate_pipeline: wgpu::ComputePipeline,

    pub frame_buffer: Buffer,
    pub lights_buffer: Buffer,
    pub post_params_buffer: Buffer,
    pub fog_volumes_buffer: Buffer,
    /// Ленты тумана + параметры шума (FogParams, fog_scatter).
    pub fog_params_buffer: Buffer,
    /// Текстура шума тумана (R8Unorm, тайлинг Repeat): view меняется при
    /// смене ассета (ensure_fog_textures пересобирает fog scatter group).
    pub(crate) fog_noise_tex: Texture,
    pub(crate) fog_noise_view: TextureView,
    /// View 1×1 белого плейсхолдера — состояние «шума нет».
    pub(crate) fog_noise_placeholder_view: TextureView,
    pub(crate) fog_noise_key: u64,
    /// Native 3D local density fields; not part of global texture streaming.
    pub(crate) fog_fields: super::fog_media::Fields,
    pub exposure_buffer: Buffer,
    pub cluster_buffer: Buffer,
    /// Per-view light lists. Light records remain shared in world space.
    pub(crate) planar_cluster_buffer: Buffer,
    pub(crate) planar_clusters_had_lights: bool,
    pub gi_proxy_buffer: Buffer,
    pub(crate) native_rt: Option<crate::raytracing::hardware::LiveHardwareScene>,
    /// Вместимость gi_proxy_buffer (байт); растёт по требованию.
    pub(crate) gi_proxy_capacity: u64,
    /// True only when the currently bound GPU arena contains validated terrain records.
    pub(crate) terrain_sdf_published: bool,
    pub(crate) ssrtgi_hybrid: super::ssrtgi_hybrid::GpuPass,
    pub(crate) ssrtgi_miss_queue: super::ssrtgi_miss_queue::State,
    /// Meta/SH запечённого объёма проб (APV этап 1) — заливка в stage.rs.
    pub probe_meta_buffer: Buffer,
    pub probe_sh_buffer: Buffer,
    /// Вместимость probe_sh_buffer (байт); растёт по требованию.
    pub(crate) probe_sh_capacity: u64,
    /// Палитра joint-матриц скиннинга (этап 13c): компактный блок на
    /// анимированный инстанс, base блока — в Object.info.y.
    pub skin_palette_buffer: Buffer,
    /// Та же раскладка для прошлого кадра: скелетная составляющая velocity.
    pub prev_skin_palette_buffer: Buffer,
    /// Consecutive under-use per current/previous buffer (shrink hysteresis).
    pub(crate) skin_underused_frames: [u16; 2],
    /// Logical binding limit, in 64-byte slots (independent of VRAM capacity).
    pub(crate) skin_slot_limit: u64,
    pub(crate) skin_budget_bypassed: bool,
    /// Кастомные параметры поверхностей (42a): блок на инстанс-снапшот,
    /// размер блока зависит от layout'а проекта. Растёт/меняется через
    /// [`FrameResources::ensure_surface_params_capacity`] (пересоздание
    /// обновляет geometry_sg_group).
    pub sg_surface_params_buffer: Buffer,
    pub(crate) sg_surface_params_blocks: u64,
    pub(crate) sg_surface_params_block_bytes: u64,
    /// Материальный набор (42b): b10, зеркально поверхностному.
    pub sg_material_params_buffer: Buffer,
    pub(crate) sg_material_params_blocks: u64,
    pub(crate) sg_material_params_block_bytes: u64,
    pub instances_buffer: Buffer,
    pub(crate) foliage_gpu: crate::foliage::FoliageGpuStorage,
    /// Динамическая вместимость GPU-пула инстансов (растёт по факту).
    pub(crate) instance_capacity: u64,
    pub cull_buffer: Buffer,
    /// Тесселяция: uniform-параметры cs_tessellate на меш (слот = MeshId·
    /// UNIFORM_SLOT_BYTES; растёт с библиотекой — ensure_tess_capacity).
    pub tess_params_buffer: Buffer,
    pub(crate) tess_params_capacity: u64,
    /// Тесселированные буферы по мешам кадра (план ставит записи + pending).
    pub(crate) tess_states: std::collections::HashMap<crate::mesh::MeshId, TessGpuState>,
    /// Effective buffers already generated in the upload encoder for RT.
    pub(crate) tess_prepared_for_rt: bool,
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
    pub(crate) cull_capacity: u64,
    pub(crate) graph_draw_capacity: GraphDrawCapacity,
    /// Отсев кастеров теней (38c): заголовок + indirect-аргументы +
    /// per-(объём, меш) списки; пишет cs_shadow_cull, читают shadow-пассы.
    pub shadow_cull_buffer: Buffer,
    /// Вместимость shadow_cull_buffer в мешах; растёт с библиотекой.
    pub(crate) shadow_cull_capacity: u64,
    /// Вместимость shadow_cull_buffer в слотах меш×секция; растёт без потери
    /// per-section материалов и alpha-срезов.
    pub(crate) shadow_cull_slot_capacity: u64,
    /// Allocated aligned caster-list words per shadow volume.
    pub(crate) shadow_cull_list_capacity: u64,
    /// Dynamic storage binding window (maximum possible casters of any slot).
    pub(crate) shadow_cull_binding_words: u64,
    /// Уровень дро per (объём, слот) теневых аргументов: каскад CSM — 0..3
    /// (0 = тесселированный слот тесс-меша), грани точечных — 255 =
    /// принудительно базовый LOD0. Пишет encode, читает shadow.rs.
    pub(crate) shadow_slot_lod: Vec<u8>,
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
    /// Теневой SG-пайплайн дефолтного тела (чистый sg_shadow.wgsl):
    /// фолбэк бакетов вариантов без теневого модуля (семантика fs_shadow).
    pub shadow_sg_default_pipeline: PbrCullPipeline,
    pub shadow_sg_default_skinned_pipeline: PbrCullPipeline,
    pub shadow_sg_default_point_pipeline: PbrCullPipeline,
    pub shadow_sg_default_point_skinned_pipeline: PbrCullPipeline,
    /// Частицы: записи билбордов (112 Б) + storage-параметры систем + квад.
    pub particle_buffer: Buffer,
    pub(crate) particle_capacity: u64,
    pub particle_params_buffer: Buffer,
    /// SG8 pages: fixed sky/post/compute/particle region, with overflow
    /// camera/shadow pages appended when the frame reservation grows.
    pub graph_params_buffer: Buffer,
    pub particle_vertex_buffer: Buffer,
    /// UI-атлас и динамические буферы игрового UI (Этап 1, docs/ui.md).
    /// Атлас фиксированного размера — ресайз-независим, группа собирается
    /// один раз в new(). Буферы фиксированной ёмкости (passes/ui.rs).
    pub ui_atlas_tex: Texture,
    pub ui_atlas_view: TextureView,
    pub ui_sampler: Sampler,
    pub ui_group: BindGroup,
    pub ui_vertex_buffer: Buffer,
    pub ui_index_buffer: Buffer,
    /// Число мешей ТЕКУЩЕГО кадра — базы раскладки cull-буфера считаются от
    /// него (шейдер берёт то же значение из заголовка буфера).
    pub(crate) frame_mesh_count: u64,
    pub(crate) frame_cull_offsets: Vec<u32>,
    pub(crate) frame_cull_counts: Vec<u32>,
    /// Теневая таблица слотов кадра: префикс section_base по мешам + итог.
    pub(crate) frame_shadow_slots: Vec<u32>,
    /// Prefix table of per-slot aligned caster lists for the current frame.
    pub(crate) frame_shadow_list_prefix: Vec<u32>,
    /// Precomputed (mesh, sections) that actually cast shadows this frame.
    pub(crate) frame_shadow_draw_pairs: Vec<(u32, Vec<u32>)>,
    pub(crate) frame_shadow_total: u64,
    /// Шейдер-графы (SG2): скомпилированные surface-варианты + хэши графов,
    /// из которых они собраны (правка графа — перекомпиляция).
    pub(crate) surface_variants: Vec<SurfaceVariant>,
    /// Stable (shader uid, statics key) -> pipeline variant index.
    pub(crate) surface_variant_of: HashMap<(u64, u64), usize>,
    /// Универсальные локальные Volume-графы и draw-группы кадра.
    pub(crate) volume_runtime: VolumeRuntime,
    /// Скомпилированные варианты MaterialPass.
    pub(crate) material_pass_variants: Vec<MaterialPassVariant>,
    /// Ключ варианта → индекс; сбрасывается очисткой variants.
    pub(crate) material_pass_variant_of: HashMap<(u64, u64, u64, u64, u64), usize>,
    /// The last association/shader/layout revisions compiled for MaterialPass.
    /// A matching key skips the per-frame pass traversal and temporary HashSet.
    pub(crate) material_pass_cache_key: Option<(u64, u64, u64)>,
    /// Bind groups группы 2 (reads), параллельно variants.
    pub(crate) material_pass_groups: Vec<Option<wgpu::BindGroup>>,
    /// Material-local render targets (owner, name).
    pub(crate) material_targets: HashMap<(u64, String), MaterialTarget>,
    /// Draw-бакеты MaterialPass текущего кадра.
    pub(crate) material_pass_draws: Vec<MaterialPassDraw>,
    /// Particle host вариантов; ошибка/отсутствие pipeline → built-in fallback.
    pub(crate) particle_variants: Vec<ParticleVariant>,
    pub(crate) graphics_cache: super::ray_cache::GraphicsPipelineCache,
    pub(crate) variant_hashes: HashMap<(u64, u64), u64>,
    /// Дро-бакеты граф-инстансов текущего кадра (вариант × меш).
    pub(crate) graph_draws: Vec<GraphDraw>,
    /// Глобальный transparent draw stream. При наличии Replace/refraction
    /// каждый draw содержит один инстанс и список строго back-to-front;
    /// для чистого Alpha/Additive кадра допускаются батчи и включается OIT.
    pub(crate) glass_graph_draws: Vec<GraphDraw>,
    /// True only when the current transparent frame can use weighted OIT
    /// without crossing a refractive/Replace layer.
    pub(crate) frame_transparency_oit: bool,
    pub(crate) oit_hdr_mips: crate::passes::forward::hdr_mips::OitHdrMips,
    pub(crate) hybrid: super::hybrid_frame::HybridFrame,
    pub(crate) hybrid_default: Option<super::hybrid_material::HybridMaterial>,
    /// То же для непрозрачного forward (render_path=Forward, пасс
    /// forward_lit): fill-бакеты рисуются masked-заливкой gbuffer, lit — в
    /// forward_lit поверх gi_applied; пайплайны — варианта (.forward).
    pub(crate) forward_graph_draws: Vec<GraphDraw>,
    /// Теневые бакеты SG-инстансов (per-графный срез альфы в тенях):
    /// рисуются теневыми SG-пайплайнами в shadow.rs/point_shadow.rs после
    /// indirect-цикла; cs_shadow_cull SG-инстансы из списков отсекает.
    pub(crate) shadow_graph_draws: Vec<GraphDraw>,
    /// Per-SG shadow draw conservative visibility (bit per active volume).
    pub(crate) shadow_graph_volume_mask: Vec<u64>,
    pub ssr_miss_buffer: Buffer,
    pub(crate) ssr_miss_dispatch: super::ssr_miss_dispatch::SsrMissDispatch,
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
    pub(crate) transport_publisher: Option<super::transport_links::Publisher>,
    pub(crate) frame_group: BindGroup,
    pub(crate) material_sampler: Sampler,
    /// Сэмплер ClampToEdge (SG26e) для текстурных нод с флагом clamp.
    pub(crate) material_sampler_clamp: Sampler,
    /// Пресеты сэмплеров (SamplerState): 1:1 к shader_graph::SG_PRESETS,
    /// биндятся в bgl_geometry_sg (g1b11..). Владение — здесь, т.к. созданы
    /// вместе с material_sampler и переживают пересборку групп.
    pub(crate) sg_preset_samplers: Vec<Sampler>,
    /// HDRI-небо (sky-пасс): equirect rgba16float полного разрешения;
    /// 1×1 чёрная при процедурном небе (заменяется ensure_sky_env).
    pub(crate) sky_env_tex: Texture,
    pub(crate) sky_env_view: TextureView,
    /// Хэш залитого env (снапшотный ключ); 0 — процедурное небо.
    pub(crate) sky_env_key: Option<(u64, u32, u32)>,
    /// Equirect-окружения нод «Окружение (equirect)» (SG26f): фиксированный
    /// массив [`crate::textures::SG_ENV_LAYERS`] слоёв 1024×512 rgba16float
    /// (слой 0 — чёрный); `sg_env_keys` — ключи залитых слоёв (0 = пусто).
    pub(crate) sg_env_tex: Texture,
    pub(crate) sg_env_view: TextureView,
    /// Blue-noise тайл 64×64 (void-and-cluster, Э2 дизера теней): дизер
    /// среза альфы fs_shadow/fs_sg_shadow — спатиотемпоральная маска
    /// (Wolfe 2021). Статичен, генерируется на старте.
    pub(crate) blue_noise_tex: Texture,
    pub(crate) blue_noise_view: TextureView,
    /// Ленивая заливка тайла (у new нет queue — грузится первым prepare).
    pub(crate) blue_noise_uploaded: bool,
    /// Dedicated per-GI-texel RG8 spatiotemporal sequence, 128x128x64.
    pub(crate) gi_stbn_tex: Texture,
    pub(crate) gi_stbn_view: TextureView,
    pub(crate) gi_stbn_uploaded: bool,
    pub(crate) sg_env_keys: [u64; crate::textures::SG_ENV_LAYERS],
    /// Ленивое зануление массива при первом ensure_sg_envs (new() без queue,
    /// а неинициализированная память GPU — мусор в незапечённых слоях).
    pub(crate) sg_env_zeroed: bool,
    /// Equirect-бейк sky-графа (класс Sky): 2048×1024 rgba16float, создаётся
    /// лениво первым кадром с графом; None — sky-графов не было.
    /// shortcut: разрешение фиксировано, <мыло на границах дискa солнца> → настраиваемый размер/мип-цепочка.
    pub(crate) sky_bake_tex: Option<Texture>,
    pub(crate) sky_bake_view: Option<TextureView>,
    /// Текущий источник sky-группы: true — бейк графа, false — env-текстура.
    pub(crate) sky_group_bake: bool,
    /// Спекулярный IBL (Этап 1 плана отражений): префильтрованная кубмапа
    /// окружения ENV_SPEC_SIZE²×6, полная мип-цепочка, rgba16float. Бейк —
    /// пасс env_spec (shaders/env_spec_bake.wgsl), перебейк по хэшу неба
    /// (`env_spec_hash`). Вью `env_spec_view` — вся цепочка (сэмпл из
    /// shading.wgsl); `env_spec_mip_views` — по уровню (storage-биндинги).
    pub(crate) env_spec_tex: Texture,
    pub(crate) env_spec_view: TextureView,
    pub(crate) env_spec_mip_views: [TextureView; ENV_SPEC_MIPS as usize],
    /// Split-sum BRDF LUT (x = n·v, y = rough; xy = A/B интеграла Karis).
    pub(crate) brdf_lut_tex: Texture,
    pub(crate) brdf_lut_view: TextureView,
    /// Группа бейка env_spec: источник — тот же вью, что у sky-группы
    /// (`sky_env_binding`), поэтому пересобирается в ensure_sky_env.
    pub(crate) env_spec_group: BindGroup,
    /// Хэш параметров неба последнего бейка (0 — не запечено). Смена —
    /// перебейк в пассе env_spec.
    pub(crate) env_spec_hash: Option<u64>,
    pub(crate) brdf_lut_ready: bool,
    pub(crate) cloud_thickness: Option<crate::passes::cloud_thickness::GpuMap>,
    pub(crate) atmosphere: Option<crate::passes::atmosphere::Atmosphere>,
    pub(crate) cloud_shadow: Option<crate::passes::clouds::Shadow>,
    pub(crate) clouds: Option<crate::passes::clouds::Clouds>,
    pub(crate) neutral_air: BindGroup,
    pub(crate) sky_bake_hash: Option<u64>,
    pub(crate) sky_miss_group: BindGroup,
    pub(crate) sky_miss_layout: BindGroupLayout,
    pub(crate) pt_cloud_time: Option<f32>,
    pub(crate) celestial_extinction: crate::celestial::ExtinctionCache,
    pub(crate) last_celestial: Option<crate::celestial::SkyOptics>,
    pub(crate) sky_plan: crate::passes::env_spec::SkyPlan,
    pub(crate) indirect_frame_sky: Option<(u64, u64)>,
    /// Planar reflections (Этап 5): зеркальный кадр. Размер таргета —
    /// доля внутреннего кадра (planar_target_size, Э2 плана снятия
    /// ограничений; смена доли/ресайз пересоздают таргет и группы в
    /// ensure_planar_size). Цвет RGBA16F + собственная глубина
    /// (зеркальная, не главная).
    pub(crate) planar_reflect_tex: Texture,
    /// Базовое вью на ВСЮ мип-цепочку зеркала (сэмплинг с LOD — нода
    /// «Планарное отражение» берёт уровень по шероховатости, Э5 плана
    /// снятия ограничений; textureNumLevels должен видеть все уровни).
    pub(crate) planar_reflect_view: TextureView,
    /// Array view consumed by receiver shaders; aliases the legacy texture for one plane.
    pub(crate) planar_sample_view: TextureView,
    pub(crate) planar_debug_slot: usize,
    pub(crate) planar_debug_black: Texture,
    pub(crate) planar_target_layout: [Option<(u32, u32)>; crate::snapshot::MAX_PLANAR_CAPTURES],
    /// Dedicated frame + light-cluster buffers exist only for admitted captures.
    pub(crate) planar_scratch_resident: bool,
    /// Changes when a published atlas/layer layout is replaced, even if a slot ID is reused.
    pub(crate) planar_publication_generation: u64,
    pub(crate) planar_white_array: TextureView,
    pub(crate) planar_output_array: Option<Texture>,
    pub(crate) planar_extra_targets: [Option<super::planar_targets::PlaneTarget>; 3],
    /// Вью на каждый уровень цепочки ([0] — single-mip: attachment пасса
    /// planar_reflection; [l+1] — цель рендер-блита даунсэмпла planar_mips).
    pub(crate) planar_reflect_mips: Vec<TextureView>,
    /// Группы даунсэмпла цепочки ([l] блитит l → l+1; лейаут bgl_blit,
    /// пайплайн mip_blit — общие с экранными цепочками).
    pub(crate) planar_reflect_mip_groups: Vec<BindGroup>,
    /// Копия зеркального кадра (Э6): scene_color/gi_applied зеркала —
    /// стекло в отражении преломляет/отражает уже нарисованную сцену.
    /// Пишется рендер-блитом planar[0] → planar_scene в начале glass-части
    /// пасса planar_reflection; пересоздаётся с таргетом.
    pub(crate) planar_scene_tex: Texture,
    pub(crate) planar_scene_view: TextureView,
    /// Группа копии (bgl_blit: src = planar[0], общий mip_blit-пайплайн).
    pub(crate) planar_copy_group: BindGroup,
    /// «Зеркально-безопасная» glass-группа (Э6): тот же bgl_glass, но
    /// scene_color/gi_applied = копия зеркала, depth = глубина зеркала,
    /// PlanarParams нулевые (нода в шейдере В зеркало даёт 0 — feedback-
    /// защита), planar_reflect_tex = белая 1×1. Шейдер стекла не меняется.
    pub(crate) planar_glass_group: BindGroup,
    /// Стекольные бакеты кадра, пересортированные под зеркальную камеру
    /// (back-to-front для бленда в отражении; encode, ключ — дистанция²
    /// первого инстанса чанка от позиции зеркальной камеры).
    pub(crate) planar_glass_draws: Vec<GraphDraw>,
    pub(crate) planar_reflect_depth: TextureView,
    /// Актуальный размер таргета зеркала (читает prepare: aspect зеркальной
    /// камеры, inv_res в PlanarParams).
    pub(crate) planar_size: (u32, u32),
    /// Тени солнца в зеркале (Э4 плана снятия ограничений): собственный
    /// depth-атлас (2 каскада по 1024² в верхнем ряду 2×2-сетки — общая
    /// каскадная конвенция марша). Свои списки инстансов (CPU, prepare) —
    /// без cs_shadow_cull: `planar_shadow_list` (индексы инстансов на меш,
    /// шаг PLANAR_SHADOW_LIST_STRIDE), `planar_shadow_sel` (окно меша:
    /// sel[0].x = id меша — фильтр vs_shadow), `planar_shadow_args`
    /// (DrawIndexedIndirect на меш). vp-группы — по шаблону теневых
    /// (bgl_shadow_vp) над `planar_shadow_vp_buffer` (2 слота каскадов).
    pub(crate) planar_shadow_atlas: Texture,
    pub(crate) planar_shadow_atlas_view: TextureView,
    pub(crate) planar_shadow_vp_buffer: Buffer,
    pub(crate) planar_shadow_vp_groups: [BindGroup; PLANAR_SHADOW_CASCADES],
    pub(crate) planar_shadow_sel: Buffer,
    pub(crate) planar_shadow_list: Buffer,
    pub(crate) planar_shadow_args: Buffer,
    /// Ёмкость sel/list/args под меши (пересоздание в ensure_cull_capacity).
    pub(crate) planar_shadow_mesh_capacity: u64,
    /// Второй Frame-uniform зеркальной камеры (тот же bgl_frame) и его
    /// группа. Содержимое пишется prepare'ем при включённой плоскости.
    pub(crate) planar_frame_buffer: Buffer,
    pub(crate) planar_frame_group: BindGroup,
    /// Параметры темпорального накопителя SSR (Этап 3 плана «аналог
    /// HDRP»): copy-режим (сброс/выкл), базовый α, speed rejection.
    /// Пишется prepare'ем каждый кадр.
    pub(crate) ssr_acc_params: Buffer,
    /// Световой набор зеркала: ssao/sao/shadow_vis — белая 1×1 заглушка
    /// (экранные буферы главной камеры зеркалу не принадлежат), солнце
    /// без теней (frame.shadows.x=0 в зеркальном uniform). Пересобирается
    /// там же, где light-пары (смена атласа теней).
    pub(crate) planar_white_tex: Texture,
    pub(crate) planar_white_view: TextureView,
    pub(crate) planar_fwd_group: BindGroup,
    /// PlanarParams (зеркальный VP + плоскость) — читает нода воды.
    pub(crate) planar_params_buffer: Buffer,
    /// Обнулённые PlanarParams (enabled=0): биндинг b4 «зеркально-безопасной»
    /// geometry_sg-группы (planar_geometry_sg_group) — SG-шейдеры с нодой
    /// «Планарное отражение», нарисованные В зеркало, получают «пасс выкл»,
    /// а не сам таргет пасса (иначе feedback: текстура одновременно
    /// attachment и sampled — ошибка валидации wgpu).
    pub(crate) planar_zero_params_buffer: Buffer,
    /// ─── Reflection-пробы (Этап 4 плана «аналог HDRP») ───
    /// Кэш кубмап проб: cube-array PROBE_CUBE_SIZE²×6×MAX_REFLECTION_PROBES
    /// слоёв, полная мип-цепочка (0 — сырой захват граней стадией
    /// probe_capture, 1.. — GGX-конволюция probe_prefilter по образу
    /// env_spec). Слой i = проба i снапшота (рендер режет сверхку).
    pub(crate) probe_cube_tex: Texture,
    /// Вся цепочка целиком, dimension CubeArray — сэмплинг из gi_apply.
    pub(crate) probe_cube_view: TextureView,
    /// Dummy-ресурсы capture-safe SG-группы: никакой feedback с записываемой
    /// гранью, radiance reflection-ноды внутри захвата равен нулю.
    pub(crate) probe_zero_cube_tex: Texture,
    pub(crate) probe_zero_cube_view: TextureView,
    pub(crate) probe_zero_params_buffer: Buffer,
    /// Общая глубина захвата (128²): грани рисуются по очереди, каждая
    /// со своим clear — одного depth-таргета достаточно.
    pub(crate) probe_depth: TextureView,
    /// Временный таргет захвата грани: жёсткая правая куб-камера пишет
    /// сюда, flip-x блит (probe_blit) переносит во временный — рамка
    /// грани WebGPU левосторонняя (см. probe_face_blit.wgsl).
    pub(crate) probe_tmp_tex: Texture,
    pub(crate) probe_tmp_view: TextureView,
    pub(crate) probe_blit_pipeline: RenderPipeline,
    pub(crate) probe_blit_group: BindGroup,
    /// Вью на грань (слот × 6 + грань), single-mip — attachment пасса
    /// захвата. Индекс = slice * 6 + face.
    pub(crate) probe_face_views: Vec<TextureView>,
    /// Sampled-вью mip0 слоя (dimension Cube, 6 граней слоя) — источник
    /// конволюции (disjoint с storage-мипами назначения).
    pub(crate) probe_prefilter_src: Vec<TextureView>,
    /// Storage-вью уровня mip (1..PROBE_CUBE_MIPS) слоя — назначение
    /// конволюции. Индекс = slice * (PROBE_CUBE_MIPS - 1) + (mip - 1).
    pub(crate) probe_prefilter_dst: Vec<TextureView>,
    /// Группы конволюции по слотам (bgl_probe_prefilter; биндинги
    /// собраны при инициализации — вью фиксированы).
    pub(crate) probe_prefilter_groups: Vec<BindGroup>,
    pub(crate) probe_prefilter_pipeline: ComputePipeline,
    /// Параметры активных проб (16 × 2 vec4: pos+radius, blend+intensity) —
    /// читают gi_apply (вес/сэмпл) и ssr_fallback (гейт небо-фолбэка).
    /// Пишется prepare'ем каждый кадр; пустые слоты — radius 0.
    pub(crate) probe_params_buffer: Buffer,
    /// Шесть кадровых uniform'ов граней захвата (та же сборка, что у
    /// зеркала: mirror=Some гасит SSR/GI/туман/тени/AO). Буферы фиксированы,
    /// содержимое пишет prepare для пробы rolling-слота кадра; группы
    /// (bgl_frame + общие буферы/массивы) пересобираются вместе с
    /// frame_group (рост библиотеки текстур).
    pub(crate) probe_frame_buffers: Vec<Buffer>,
    pub(crate) probe_frame_groups: Vec<BindGroup>,
    /// Световой набор захвата: как у зеркала (белая 1×1 вместо экранных
    /// ssao/sao/shadow_vis), но МАИН-атлас солнца (своего мини-CSM у проб
    /// нет — солнце в пробе без теней, флаг зеркального uniform).
    pub(crate) probe_fwd_group: BindGroup,
    /// Слот rolling-захвата этого кадра (frame_index % числа проб; -1 —
    /// захвата нет). Пишет prepare, читает probe_capture/probe_prefilter.
    pub(crate) probe_capture_slot: i32,
    pub(crate) probe_base: Option<crate::stage::probe_base::Batches>,
    pub(crate) planar_cull: Option<crate::stage::planar_cull::MirrorCull>,
    /// Группы пост-графов (SG4): 0 = taa_b (чётный кадр), 1 = taa_a
    /// (нечётный), 2 = post_a, 3 = post_b. Ресайз/рост массива — пересборка.
    pub(crate) post_groups: [BindGroup; 8],
    /// DLAA: [0] edge (src intermediate → dlaa), [1] fuse (src dlaa →
    /// intermediate). Общий bgl_dlaa (цвет + linear-сэмплер); ресайз —
    /// пересборка в rebuild_post_groups.
    pub(crate) dlaa_edge_group: BindGroup,
    pub(crate) dlaa_fuse_group: BindGroup,
    /// SMAA 1x: edge (src intermediate → smaa_edges), blend (src
    /// intermediate + weights → smaa_output); bgl_dlaa / bgl_smaa_blend.
    /// Ресайз — пересборка в rebuild_post_groups.
    pub(crate) smaa_edge_group: BindGroup,
    pub(crate) smaa_blend_group: BindGroup,
    /// SMAA 1x: веса (edges + area/search LUT + сэмплеры). Ленивая: LUT
    /// заливаются queue в prepare (у Texture нет mapped_at_creation),
    /// поэтому Option — группа собирается после первого upload'а и при
    /// ресайзе (rebuild_post_groups, если LUT уже есть).
    pub(crate) smaa_weights_group: Option<BindGroup>,
    pub(crate) material_data_tex_version: u64,
    pub(crate) physical_texture_pools: PhysicalTexturePools,
    pub(crate) gpu_texture_descriptors: GpuTextureDescriptorTable,
    pub(crate) cloud_shadow_view: TextureView,
    pub(crate) frame_group_compute: BindGroup,
    /// Геометрия кадра: storage-инстансы + регион списка видимых (динамиче-
    /// ский offset выбирает меш — группы всех мешей идентичны, поэтому
    /// группа одна).
    pub(crate) geometry_group: BindGroup,
    /// То же + страница параметров графов (SG8): только для draw'ов
    /// surface-вариантов (второй динамический offset).
    pub(crate) geometry_sg_group: BindGroup,
    /// Зеркально-безопасная копия geometry_sg_group (доработка отражений,
    /// Этап 8): тот же bgl_geometry_sg, но b4/b5 (PlanarParams/зеркальная
    /// текстура) — нулевые параметры и белая 1×1 (нода даёт 0 вместо
    /// рекурсивного сэмпла таргета пасса). Биндится пассом planar reflection
    /// для SG-draw'ов; пересобирается вместе с geometry_sg_group.
    pub(crate) planar_geometry_sg_group: BindGroup,
    /// Capture-safe копия для probe_capture: b28/b29 — dummy cube и нулевые
    /// params, чтобы исключить sampled/attachment feedback.
    pub(crate) capture_geometry_sg_group: BindGroup,
    /// Стекло SG-вариантов (SG8): страница параметров вторым offset'ом.
    pub(crate) glass_sg_group: BindGroup,
    pub(crate) cull_group: BindGroup,
    pub(crate) shadow_cull_group: BindGroup,
    pub(crate) decal_storage: Buffer,
    pub(crate) shadow_vp_buffers: Vec<Buffer>,
    pub(crate) shadow_time_buffer: Buffer,
    pub(crate) shadow_mesh_ids: Buffer,
    pub(crate) shadow_vp_groups: Vec<BindGroup>,
    /// Per-графный срез альфы в тенях: группы 0 теневых SG-пайплайнов
    /// (тот же vp-набор + frame/огни/data/clamp) — по каскаду и грани.
    pub(crate) shadow_sg_vp_groups: Vec<BindGroup>,
    /// Группа 1 теневых SG-пайплайнов: geometry_sg без теневого атласа
    /// (таргет пасса — биндинг дал бы feedback-ошибку).
    pub(crate) shadow_sg_geom_group: BindGroup,

    pub shadow_atlas: Texture,
    pub shadow_atlas_view: TextureView,
    /// Атлас теней точечных источников (38d): 4096², тайлы 512².
    pub point_shadow_atlas_view: TextureView,

    /// Пара froxel-томов тумана: ping-pong in/out temporal-истории
    /// (паритет кадра — как taa_hist у TAA).
    pub fog_volume_a: Texture,
    pub fog_volume_view_a: TextureView,
    pub fog_volume_b: Texture,
    pub fog_volume_view_b: TextureView,
    /// Сетка фрокселей (x, y, slices).
    pub fog_grid: (u32, u32, u32),

    /// One Arc per *distinct GPU geometry*. Many MeshIds and many scene
    /// instances may refer to exactly the same vertex/index/skin buffers.
    pub meshes: HashMap<MeshId, std::sync::Arc<GpuMesh>>,
    /// Per-object dynamic raster meshes use the same static index/edge streams.
    pub(crate) deformable_gpu: crate::deformable_gpu::DeformableGpuBridge,
    /// Cached byte fingerprints (only recomputed on mesh-generation change).
    pub(crate) mesh_geometry_fingerprints: HashMap<MeshId, u64>,
    /// Fingerprint -> candidate MeshIds; exact CPU comparison prevents hash
    /// collisions from reusing unrelated GPU buffers.
    pub(crate) gpu_intern_candidates: HashMap<u64, Vec<MeshId>>,
    /// Поколения мешей, залитые в GPU (этап 15c): несовпадение с
    /// библиотекой — буферы пересоздаются (реимпорт меша на месте).
    pub(crate) mesh_gens: HashMap<MeshId, u64>,
    pub linear_sampler: Sampler,
    pub comparison_sampler: Sampler,
    /// Белая 1×1 заглушка пользовательских текстур (SG24e): биндится,
    /// пока ресурс свободного графа не получил назначение. Ленивая —
    /// нужен queue (FrameResources::new его не получает).
    pub(crate) sg_user_white: HashMap<TextureViewDimension, TextureView>,
    /// SMAA 1x: area LUT (160×560 RG8) и search LUT (66×33 R8) — официальные
    /// текстуры SMAA 2.8 (shaders/data/*.bin). Ленивые — как sg_user_white:
    /// заливка queue.write_texture в prepare; nearest-сэмплер search LUT.
    pub(crate) smaa_area_lut: Option<(Texture, TextureView)>,
    pub(crate) smaa_search_lut: Option<(Texture, TextureView)>,
    pub(crate) smaa_nearest_sampler: Option<Sampler>,
    /// Compatibility copies keyed by assignment and array dimension.
    /// Source identity includes role, logical ID and generation in slice order.
    pub(crate) sg_user_textures: HashMap<(String, TextureViewDimension), CachedUserTexture>,

    pub rt: RenderTargets,
    /// В rt.ui_overlay есть нарисованный UI прошлых кадров: взводится пассом
    /// ui_overlay после отрисовки, гасится его one-shot clear'ом (UI исчез —
    /// смена сцены/документа) и пересозданием rt в ensure_size. Без флага
    /// протухшие пиксели меню блендились бы блитом поверх сцен без UI
    /// (таргет персистентный, переживает замену мира).
    pub(crate) ui_overlay_content: bool,
    pub(crate) groups: RtGroups,
    pub(crate) target_format: TextureFormat,
}

/// Лейауты бинд-групп кадра (см. `FrameResources::create_layouts`).
#[derive(Clone)]
pub(crate) struct FrameLayouts {
    pub(crate) bgl_native_rt: Option<BindGroupLayout>,
    pub(crate) bgl_frame: BindGroupLayout,
    pub(crate) bgl_frame_compute: BindGroupLayout,
    pub(crate) bgl_geometry: BindGroupLayout,
    pub(crate) bgl_geometry_sg: BindGroupLayout,
    pub(crate) bgl_cull_compute: BindGroupLayout,
    pub(crate) bgl_shadow_vp: BindGroupLayout,
    pub(crate) bgl_shadow_sg_vp: BindGroupLayout,
    pub(crate) bgl_shadow_sg_geom: BindGroupLayout,
    pub(crate) bgl_shadow_cull: BindGroupLayout,
    pub(crate) bgl_light: BindGroupLayout,
    pub(crate) bgl_forward_light: BindGroupLayout,
    pub(crate) bgl_forward_late_light: BindGroupLayout,
    pub(crate) bgl_sky: BindGroupLayout,
    /// Бейк спекулярного IBL (env_spec_bake.wgsl): источник неба + мипы
    /// кубмапы storage + BRDF LUT storage.
    pub(crate) bgl_env_spec: BindGroupLayout,
    pub(crate) bgl_composite: BindGroupLayout,
    pub(crate) bgl_blit: BindGroupLayout,
    pub(crate) bgl_ui: BindGroupLayout,
    pub(crate) bgl_sg_post: BindGroupLayout,
    pub(crate) bgl_gtao_main: BindGroupLayout,
    pub(crate) bgl_gtao_denoise: BindGroupLayout,
    pub(crate) bgl_sg_compute: BindGroupLayout,
    pub(crate) bgl_taa: BindGroupLayout,
    pub(crate) bgl_bloom: BindGroupLayout,
    pub(crate) bgl_sao: BindGroupLayout,
    pub(crate) bgl_sao_blur: BindGroupLayout,
    pub(crate) bgl_exposure: BindGroupLayout,
    pub(crate) bgl_depth_pyramid_seed: BindGroupLayout,
    pub(crate) bgl_depth_pyramid_down: BindGroupLayout,
    pub(crate) bgl_dof: BindGroupLayout,
    pub(crate) bgl_flares: BindGroupLayout,
    pub(crate) bgl_decal: BindGroupLayout,
    pub(crate) bgl_fog_scatter: BindGroupLayout,
    pub(crate) bgl_fog_apply: BindGroupLayout,
    pub(crate) bgl_ssr: BindGroupLayout,
    pub(crate) bgl_ssr_acc: BindGroupLayout,
    pub(crate) bgl_cas: BindGroupLayout,
    pub(crate) bgl_dlaa: BindGroupLayout,
    pub(crate) bgl_smaa_weights: BindGroupLayout,
    pub(crate) bgl_smaa_blend: BindGroupLayout,
    pub(crate) bgl_easu: BindGroupLayout,
    pub(crate) bgl_rcas: BindGroupLayout,
    pub(crate) bgl_shadow_march: BindGroupLayout,
    pub(crate) bgl_shadow_taa: BindGroupLayout,
    pub(crate) bgl_shadow_blur: BindGroupLayout,
    pub(crate) bgl_gi_trace: BindGroupLayout,
    pub(crate) bgl_ssr_fallback: BindGroupLayout,
    pub(crate) bgl_gi_apply: BindGroupLayout,
    pub(crate) bgl_sg_screen_indirect: BindGroupLayout,
    pub(crate) bgl_pt: BindGroupLayout,
    pub(crate) bgl_pt_filter: BindGroupLayout,
    pub(crate) bgl_pt_post: BindGroupLayout,
    pub(crate) bgl_indirect_apply: BindGroupLayout,
    pub(crate) bgl_glass: BindGroupLayout,
    pub(crate) bgl_glass_sg: BindGroupLayout,
    pub(crate) bgl_particles: BindGroupLayout,
    pub(crate) bgl_fade: BindGroupLayout,
    pub(crate) bgl_surface_flash: BindGroupLayout,
    pub(crate) bgl_outline_edge: BindGroupLayout,
    pub(crate) bgl_tessellate: BindGroupLayout,
    /// Конволюция reflection-проб (Этап 4 плана «аналог HDRP»):
    /// sampled mip0 слоя + storage мипы 1.. назначения.
    pub(crate) bgl_probe_prefilter: BindGroupLayout,
}

/// Модули шейдеров кадра (см. `FrameResources::create_shaders`).
#[derive(Clone)]
pub(crate) struct FrameShaders {
    pub(crate) graphics_cache: super::ray_cache::GraphicsPipelineCache,
    pub(crate) blit_shader: wgpu::ShaderModule,
    pub(crate) ui_shader: wgpu::ShaderModule,
    pub(crate) bloom_shader: wgpu::ShaderModule,
    pub(crate) cas_shader: wgpu::ShaderModule,
    pub(crate) composite_shader: wgpu::ShaderModule,
    pub(crate) cull_shader: wgpu::ShaderModule,
    pub(crate) shadow_cull_shader: wgpu::ShaderModule,
    pub(crate) decal_shader: wgpu::ShaderModule,
    pub(crate) dlaa_shader: wgpu::ShaderModule,
    pub(crate) env_spec_shader: wgpu::ShaderModule,
    pub(crate) smaa_shader: wgpu::ShaderModule,
    pub(crate) dof_shader: wgpu::ShaderModule,
    pub(crate) exposure_shader: wgpu::ShaderModule,
    pub(crate) flares_shader: wgpu::ShaderModule,
    pub(crate) fog_apply_shader: wgpu::ShaderModule,
    pub(crate) fog_scatter_shader: wgpu::ShaderModule,
    pub(crate) gi_apply_shader: wgpu::ShaderModule,
    pub(crate) gi_trace_shader: RayShader,
    pub(crate) glass_shader: wgpu::ShaderModule,
    pub(crate) grid_shader: wgpu::ShaderModule,
    pub(crate) indirect_apply_shader: wgpu::ShaderModule,
    pub(crate) light_shader: wgpu::ShaderModule,
    pub(crate) mesh_forward_shader: wgpu::ShaderModule,
    pub(crate) mesh_shader: wgpu::ShaderModule,
    pub(crate) outline_shader: wgpu::ShaderModule,
    pub(crate) particle_shader: wgpu::ShaderModule,
    /// Шаблон теневого прохода частиц (particles_shadow.wgsl) без кодогена —
    /// built-in caster'ы CSM/точечных теней.
    pub(crate) particle_shadow_shader: wgpu::ShaderModule,
    pub(crate) pt_shader: RayShader,
    pub(crate) shadow_blur_shader: wgpu::ShaderModule,
    pub(crate) shadow_march_shader: wgpu::ShaderModule,
    pub(crate) shadow_shader: wgpu::ShaderModule,
    /// Шаблон теневого прохода графов (sg_shadow.wgsl) без кодогена —
    /// дефолтное тело = семантика fs_shadow; общий фолбэк теневых
    /// SG-бакетов вариантов без своего теневого модуля.
    pub(crate) sg_shadow_shader: wgpu::ShaderModule,
    pub(crate) shadow_taa_shader: wgpu::ShaderModule,
    pub(crate) sky_shader: wgpu::ShaderModule,
    pub(crate) gtao_shader: RayShader,
    pub(crate) sao_shader: wgpu::ShaderModule,
    pub(crate) ssr_fallback_shader: RayShader,
    pub(crate) ssr_shader: wgpu::ShaderModule,
    pub(crate) ssr_acc_shader: wgpu::ShaderModule,
    /// Конволюция reflection-проб (Этап 4 плана «аналог HDRP»).
    pub(crate) probe_prefilter_shader: wgpu::ShaderModule,
    /// Flip-блит грани пробы из временного таргета в cube-array.
    pub(crate) probe_face_blit_shader: wgpu::ShaderModule,
    pub(crate) taa_shader: wgpu::ShaderModule,
    pub(crate) surface_flash_shader: wgpu::ShaderModule,
    pub(crate) tessellate_shader: wgpu::ShaderModule,
}

/// Пайплайны кадра (см. `FrameResources::create_pipelines`).
pub(crate) struct FramePipelines {
    pub(crate) shadow_pipeline: PbrCullPipeline,
    pub(crate) shadow_skinned_pipeline: PbrCullPipeline,
    pub(crate) shadow_point_pipeline: RenderPipeline,
    pub(crate) shadow_point_skinned_pipeline: RenderPipeline,
    /// Теневой SG-пайплайн дефолтного тела (чистый sg_shadow.wgsl):
    /// бакеты вариантов без своего теневого модуля (Glass/Post/raw/free/
    /// битый граф) рисуются им — семантика fs_shadow по CPU-слотам.
    pub(crate) shadow_sg_default_pipeline: PbrCullPipeline,
    pub(crate) shadow_sg_default_skinned_pipeline: PbrCullPipeline,
    pub(crate) shadow_sg_default_point_pipeline: PbrCullPipeline,
    pub(crate) shadow_sg_default_point_skinned_pipeline: PbrCullPipeline,
    pub(crate) gbuffer_pipeline: PbrCullPipeline,
    pub(crate) gbuffer_skinned_pipeline: PbrCullPipeline,
    /// Z-prepass (depth_prepass): depth-only силуэт gbuffer (fs_prepass).
    pub(crate) prepass_pipeline: PbrCullPipeline,
    pub(crate) prepass_skinned_pipeline: PbrCullPipeline,
    pub(crate) occlusion_prepass_pipeline: PbrCullPipeline,
    pub(crate) occlusion_prepass_skinned_pipeline: PbrCullPipeline,
    pub(crate) gbuffer_fill_pipeline: PbrCullPipeline,
    pub(crate) gbuffer_fill_skinned_pipeline: PbrCullPipeline,
    pub(crate) forward_lit_pipeline: PbrCullPipeline,
    pub(crate) forward_lit_skinned_pipeline: PbrCullPipeline,
    /// Planar reflections (Этап 5): зеркальные пайплайны (cull флипнут).
    pub(crate) planar_lit_pipeline: PbrCullPipeline,
    pub(crate) planar_lit_skinned_pipeline: PbrCullPipeline,
    pub(crate) debug_override_pipeline: PbrCullPipeline,
    pub(crate) debug_override_skinned_pipeline: PbrCullPipeline,
    pub(crate) debug_wireframe_pipeline: RenderPipeline,
    pub(crate) debug_wireframe_skinned_pipeline: RenderPipeline,
    pub(crate) debug_overdraw_pipeline: PbrCullPipeline,
    pub(crate) debug_overdraw_skinned_pipeline: PbrCullPipeline,
    pub(crate) selection_mask_pipeline: RenderPipeline,
    pub(crate) outline_edge_pipeline: RenderPipeline,
    pub(crate) grid_pipeline: RenderPipeline,
    pub(crate) light_pipeline: RenderPipeline,
    pub(crate) prelit_light_pipeline: super::frame_init::PrelitLightPipeline,
    pub(crate) sky_pipeline: RenderPipeline,
    pub(crate) probe_sky_pipeline: RenderPipeline,
    /// Бейк спекулярного IBL: префильтр кубмапы окружения + BRDF LUT
    /// (два entry одного модуля env_spec_bake.wgsl).
    pub(crate) env_spec_pipeline: ComputePipeline,
    pub(crate) env_spec_brdf_pipeline: ComputePipeline,
    pub(crate) composite_pipeline: RenderPipeline,
    pub(crate) blit_pipeline: RenderPipeline,
    pub(crate) ui_pipeline: RenderPipeline,
    pub(crate) gtao_main_pipeline: RayPipeline<ComputePipeline>,
    pub(crate) gtao_denoise_pipeline: ComputePipeline,
    pub(crate) gtao_denoise_final_pipeline: ComputePipeline,
    pub(crate) sao_pipeline: RenderPipeline,
    pub(crate) sao_blur_v_pipeline: RenderPipeline,
    pub(crate) sao_blur_h_pipeline: RenderPipeline,
    pub(crate) taa_pipeline: RenderPipeline,
    pub(crate) bloom_down0_pipeline: RenderPipeline,
    pub(crate) bloom_down_pipeline: RenderPipeline,
    pub(crate) bloom_up_pipeline: RenderPipeline,
    pub(crate) dof_pipeline: RenderPipeline,
    /// DLAA (порт GShade DLAA.fx): edge (intermediate → dlaa) и fuse
    /// (dlaa → intermediate). Разные таргеты — потому два пайплайна.
    pub(crate) dlaa_edge_pipeline: RenderPipeline,
    pub(crate) dlaa_fuse_pipeline: RenderPipeline,
    /// SMAA 1x: edge (bgl_dlaa), weights (bgl_smaa_weights), blend
    /// (bgl_smaa_blend). См. FrameResources.
    pub(crate) smaa_edge_pipeline: RenderPipeline,
    pub(crate) smaa_weights_pipeline: RenderPipeline,
    pub(crate) smaa_blend_pipeline: RenderPipeline,
    pub(crate) flares_pipeline: RenderPipeline,
    pub(crate) decal_pipeline: RenderPipeline,
    pub(crate) fog_apply_pipeline: RenderPipeline,
    pub(crate) ssr_pipeline: RenderPipeline,
    pub(crate) ssr_acc_pipeline: RenderPipeline,
    pub(crate) cas_pipeline: RenderPipeline,
    pub(crate) shadow_blur_pipeline_h: RenderPipeline,
    pub(crate) shadow_blur_pipeline_v: RenderPipeline,
    pub(crate) shadow_march_pipeline: RenderPipeline,
    pub(crate) shadow_taa_pipeline: RenderPipeline,
    pub(crate) indirect_apply_pipeline: RenderPipeline,
    pub(crate) scene_color_copy_pipeline: RenderPipeline,
    pub(crate) mip_blit_pipeline: RenderPipeline,
    pub(crate) planar_mip_blit_pipeline: RenderPipeline,
    pub(crate) glass_pipeline: RenderPipeline,
    pub(crate) planar_glass_pipeline: RenderPipeline,
    pub(crate) glass_motion_pipeline: RenderPipeline,
    pub(crate) glass_deform_motion_pipeline: RenderPipeline,
    pub(crate) glass_deform_motion_reset_pipeline: RenderPipeline,
    pub(crate) glass_depth_pipeline: RenderPipeline,
    pub(crate) particle_pipeline: RenderPipeline,
    pub(crate) particle_depth_pipeline: RenderPipeline,
    pub(crate) particle_merged_depth_pipeline: RenderPipeline,
    pub(crate) particle_motion_pipeline: RenderPipeline,
    pub(crate) particle_depth_motion_pipeline: RenderPipeline,
    pub(crate) particle_hashed_pipeline: RenderPipeline,
    pub(crate) particle_distortion_pipeline: RenderPipeline,
    /// Built-in частицы в тенях (CSM и грани точечных): depth-only
    /// alpha-only шаблон particles_shadow.wgsl.
    pub(crate) particle_shadow_pipeline: RenderPipeline,
    pub(crate) particle_shadow_point_pipeline: RenderPipeline,
    pub(crate) tessellate_pipeline: ComputePipeline,
    pub(crate) easu_pipeline: RenderPipeline,
    pub(crate) rcas_pipeline: RenderPipeline,
    pub(crate) downsample_pipeline: RenderPipeline,
    pub(crate) gi_world_trace_pipeline: RayPipeline<RenderPipeline>,
    pub(crate) gi_trace_pipeline: RayPipeline<RenderPipeline>,
    pub(crate) gi_directional_trace_pipeline: RayPipeline<RenderPipeline>,
    pub(crate) gi_apply_pipeline: RenderPipeline,
    pub(crate) cull_pipeline: ComputePipeline,
    pub(crate) cull_late_pipeline: ComputePipeline,
    pub(crate) graph_early_pipeline: ComputePipeline,
    pub(crate) graph_final_pipeline: ComputePipeline,
    pub(crate) shadow_cull_pipeline: ComputePipeline,
    pub(crate) exposure_pipeline: ComputePipeline,
    pub(crate) depth_pyramid_seed_pipeline: ComputePipeline,
    pub(crate) depth_pyramid_down_pipeline: ComputePipeline,
    pub(crate) fog_scatter_pipeline: ComputePipeline,
    pub(crate) ssr_fallback_pipeline: RayPipeline<ComputePipeline>,
    pub(crate) pt_trace_pipeline: RayPipeline<ComputePipeline>,
    pub(crate) pt_resolve_pipeline: ComputePipeline,
    pub(crate) pt_filter_pipeline: ComputePipeline,
    pub(crate) pt_post_pipeline: ComputePipeline,
    pub(crate) grid_vertex_buffer: Buffer,
    pub(crate) grid_vertex_capacity: u64,
    pub(crate) surface_flash_pipeline: RenderPipeline,
    pub(crate) surface_flash_vertex_buffer: Buffer,
    pub(crate) surface_flash_vertex_capacity: u64,
}

/// Буферы кадра и их базовые бинд-группы (см. `FrameResources::create_buffers`).
#[derive(Clone)]
pub(crate) struct FrameBuffers {
    pub(crate) frame_buffer: Buffer,
    /// Planar reflections (Etap 5): gruppa zerkalnogo kadra (tot zhe
    /// bgl_frame, zerkalny buffer na b0, ostalnye sloty - obshie).
    pub(crate) planar_frame_group: BindGroup,
    pub(crate) planar_frame_buffer: Buffer,
    pub(crate) lights_buffer: Buffer,
    pub(crate) post_params_buffer: Buffer,
    pub(crate) fog_volumes_buffer: Buffer,
    /// Ленты тумана + параметры шума (FogParams, fog_scatter).
    pub(crate) fog_params_buffer: Buffer,
    pub(crate) exposure_buffer: Buffer,
    pub(crate) cluster_buffer: Buffer,
    pub(crate) planar_cluster_buffer: Buffer,
    pub(crate) gi_proxy_buffer: Buffer,
    pub(crate) skin_palette_buffer: Buffer,
    pub(crate) prev_skin_palette_buffer: Buffer,
    pub(crate) sg_surface_params_buffer: Buffer,
    pub(crate) sg_material_params_buffer: Buffer,
    pub(crate) instances_buffer: Buffer,
    pub(crate) graph_params_buffer: Buffer,
    pub(crate) cull_buffer: Buffer,
    pub(crate) shadow_cull_buffer: Buffer,
    pub(crate) shadow_volume_vps: Buffer,
    pub(crate) point_face_vp_buffer: Buffer,
    pub(crate) point_face_ids: Buffer,
    pub(crate) point_face_vp_groups: Vec<BindGroup>,
    pub(crate) ssr_miss_buffer: Buffer,
    /// Meta запечённого объёма проб (APV этап 1): uniform 48 Б
    /// (dims/has + origin + spacing). Содержимое пишет stage.rs.
    pub(crate) probe_meta_buffer: Buffer,
    /// SH L2 проб: storage f32 (probe_count × 27), растёт через
    /// ensure_probe_capacity.
    pub(crate) probe_sh_buffer: Buffer,
    pub(crate) particle_buffer: Buffer,
    pub(crate) particle_params_buffer: Buffer,
    pub(crate) particle_vertex_buffer: Buffer,
    pub(crate) ui_atlas_tex: Texture,
    pub(crate) ui_atlas_view: TextureView,
    pub(crate) ui_sampler: Sampler,
    pub(crate) ui_group: BindGroup,
    pub(crate) ui_vertex_buffer: Buffer,
    /// Клип-VB квадов мировых канвасов (Этап 4.10, волна 4.15), по 256 Б
    /// на квад — пишется пассом каждый кадр.
    /// VB/IB бейка мировых канвасов — по паре на канвас (причина —
    /// в FrameResources выше).
    pub(crate) ui_index_buffer: Buffer,
    pub(crate) pt_accum_a: Buffer,
    pub(crate) pt_accum_b: Buffer,
    pub(crate) pt_sq_a: Buffer,
    pub(crate) pt_sq_b: Buffer,
    pub(crate) pt_sample: Buffer,
    pub(crate) pt_filter_a: Buffer,
    pub(crate) pt_filter_b: Buffer,
    pub(crate) pt_filter_params: Buffer,
    pub(crate) material_sampler: Sampler,
    pub(crate) material_sampler_clamp: Sampler,
    /// Пресеты сэмплеров (SamplerState): 1:1 к shader_graph::SG_PRESETS,
    /// биндятся в bgl_geometry_sg (g1b11..).
    pub(crate) sg_preset_samplers: Vec<Sampler>,
    pub(crate) frame_group: BindGroup,
    pub(crate) cloud_shadow_view: TextureView,
    pub(crate) frame_group_compute: BindGroup,
    pub(crate) geometry_group: BindGroup,
    /// Окклюзионный куллинг: счётчики гистерезиса (2 слова на инстанс),
    /// слово статистики, флаги видимости и tiny-uniform настроек
    /// (см. cull.wgsl).
    pub(crate) occl_counters: Buffer,
    pub(crate) occl_stats_buffer: Buffer,
    pub(crate) occl_flags: Buffer,
    pub(crate) occl_params_buffer: Buffer,
    pub(crate) shadow_cull_group: BindGroup,
    pub(crate) shadow_vp_buffers: Vec<Buffer>,
    pub(crate) shadow_time_buffer: Buffer,
    pub(crate) shadow_mesh_ids: Buffer,
    pub(crate) shadow_vp_groups: Vec<BindGroup>,
    /// Теневые SG-группы 0: каскады + грани в одном векторе (каскады
    /// первыми, индекс = объём — 0..4 каскады, далее грани точечных).
    pub(crate) shadow_sg_vp_groups: Vec<BindGroup>,
    pub(crate) decal_storage: Buffer,
    pub(crate) tess_params_buffer: Buffer,
}

/// Группы, зависящие от RT и теневого атласа (см. `FrameResources::build_groups`).
pub(crate) struct FrameGroups {
    pub(crate) shadow_atlas: Texture,
    pub(crate) shadow_atlas_view: TextureView,
    pub(crate) point_shadow_atlas_view: TextureView,
    pub(crate) fog_volume_a: Texture,
    pub(crate) fog_volume_view_a: TextureView,
    pub(crate) fog_volume_b: Texture,
    pub(crate) fog_volume_view_b: TextureView,
    pub(crate) fog_grid: (u32, u32, u32),
    pub(crate) linear_sampler: Sampler,
    pub(crate) comparison_sampler: Sampler,
    pub(crate) geometry_sg_group: BindGroup,
    /// Зеркально-безопасная копия geometry_sg_group (Этап 8 доработки
    /// отражений): нулевые PlanarParams + белая 1×1 в b4/b5 — биндится
    /// пассом planar reflection для SG-draw'ов (нет feedback-рекурсии).
    pub(crate) planar_geometry_sg_group: BindGroup,
    /// Capture-safe копия: reflection-ноды внутри probe_capture читают dummy
    /// cube и нулевые params вместо cube-array, который пишет пасс.
    pub(crate) capture_geometry_sg_group: BindGroup,
    /// Группа 1 теневых SG-пайплайнов (geometry_sg без теневого атласа) —
    /// строится в build_groups, т.к. биндит sg_env (как geometry_sg_group).
    pub(crate) shadow_sg_geom_group: BindGroup,
    /// Кулл-группа зависит от пирамиды глубины (окклюзионный тест cs_cull) —
    /// строится здесь, после RenderTargets, а не в create_buffers.
    pub(crate) cull_group: BindGroup,
    pub(crate) rt: RenderTargets,
    pub(crate) groups: RtGroups,
    pub(crate) post_groups: [BindGroup; 8],
    /// DLAA: edge (src intermediate → dlaa) и fuse (src dlaa → intermediate);
    /// общий bgl_dlaa. Ресайз — пересборка в rebuild_post_groups.
    pub(crate) dlaa_edge_group: BindGroup,
    pub(crate) dlaa_fuse_group: BindGroup,
    /// SMAA 1x: edge (src intermediate → smaa_edges), blend (src
    /// intermediate + weights → smaa_output); bgl_dlaa / bgl_smaa_blend.
    /// Ресайз — пересборка в rebuild_post_groups.
    pub(crate) smaa_edge_group: BindGroup,
    pub(crate) smaa_blend_group: BindGroup,
    /// SMAA 1x: веса (edges + area/search LUT + сэмплеры). Ленивая: LUT
    /// заливаются queue в prepare (у Texture нет mapped_at_creation),
    /// поэтому Option — группа собирается после первого upload'а и при
    /// ресайзе (rebuild_post_groups, если LUT уже есть).
    pub(crate) smaa_weights_group: Option<BindGroup>,
    pub(crate) glass_sg_group: BindGroup,
    /// Planar reflections (Этап 5): световой набор зеркального кадра
    /// (белые заглушки ssao/sao/shadow_vis). Пересобирается там же, где
    /// light-пары (смена атласа теней бьёт в point_atlas b8).
    pub(crate) planar_fwd_group: BindGroup,
}

type CachedUserTexture = (
    Vec<(super::TextureRole, u32, u64)>,
    Texture,
    TextureView,
    u64,
);
