//! Материал-ассет (.gmat, этап 43): полный материал как Unity .mat /
//! Unigine .mat — шейдер (опционален: .gsg/.wgsl; нет — дефолтная
//! PBR-поверхность) + текстура + PBR-значения + оверрайды параметров
//! графа + значения кастомных параметров (42d). Назначается объекту или
//! поверхности ссылкой (uid), правка ассета обновляет всех пользователей.
//!
//! Формат — канонический YAML; поля с дефолтными значениями не пишутся
//! (стабильные диффы в git):
//!
//! ```yaml
//! version: 2
//! name: Ржавый металл
//! shader:
//!   uid: 12839945678901
//!   path: shader_graphs/rust.gsg
//! texture:
//!   path: textures/rust.png
//! albedo: [0.8, 0.35, 0.2]
//! roughness: 0.85
//! params:
//!   tint: [0.9, 0.5, 0.3, 1.0]
//! ```
//!
//! Уровни, если материал назначен объекту: дефолты layout'а < значения
//! материала < оверрайды объекта (sg_params/42d).
//!
//! Многопроходный материал (v2): `targets` объявляет material-local render
//! targets, `passes` — упорядоченный набор `MaterialPass`-шрафов с
//! собственными MRT, depth/stencil и чтением целей других материалов.
//! Пустые `passes`/`targets` не пишутся; старые `.gmat` v1 читаются с
//! дефолтами (base_pass=true, без дополнительных проходов).

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::scene::GesRef;
use graphon_render::shader_graph::SgParamValue;

pub const GMAT_VERSION: u32 = 2;

/// Куда вставляется pass-list материала. Порядок фиксирован движковыми
/// стадиями: pre_lighting → post_lighting → post_fogging.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MaterialPassPhase {
    /// После gbuffer, до decals: запись GBuffer/LightBuffer/depth/velocity/mask.
    #[default]
    PreLighting,
    /// После forward_lit, до particles: цветовые оверлеи поверх света/GI/SSR.
    PostLighting,
    /// После particles_distortion, до forward_transparent: запись fogged.
    PostFogging,
}

impl MaterialPassPhase {
    pub fn label(self) -> &'static str {
        match self {
            Self::PreLighting => "до света",
            Self::PostLighting => "после света",
            Self::PostFogging => "после тумана",
        }
    }
}

/// Как исполняется MaterialPass. Geometry сохраняет прежнюю семантику:
/// повторно рисуется геометрия материала. Fullscreen выполняется один раз
/// на материал и рисует полноэкранный треугольник.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MaterialPassExecution {
    #[default]
    Geometry,
    Fullscreen,
}

impl MaterialPassExecution {
    pub fn label(self) -> &'static str {
        match self {
            Self::Geometry => "геометрия",
            Self::Fullscreen => "полный экран",
        }
    }
}

fn is_material_pass_geometry(v: &MaterialPassExecution) -> bool {
    *v == MaterialPassExecution::Geometry
}

/// Кадровый render target, доступный pass-list'у. Внутренние TAA/SSR/PT/post
/// scratch-таргеты намеренно не входят: их содержимое живёт по своему
/// расписанию и не является материалом.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MaterialFrameTarget {
    Gbuffer0,
    Gbuffer1,
    Gbuffer2,
    LightBuffer,
    GiApplied,
    Fogged,
    Depth,
    DepthFade,
    DepthMerged,
    Velocity,
    Mask,
}

/// Ссылка на цель: кадровая или material-local (имя из `targets`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum MaterialPassTarget {
    Frame(MaterialFrameTarget),
    Custom { custom: String },
}

impl MaterialPassTarget {
    pub fn label(&self) -> String {
        match self {
            Self::Frame(t) => match t {
                MaterialFrameTarget::Gbuffer0 => "GBuffer0".into(),
                MaterialFrameTarget::Gbuffer1 => "GBuffer1".into(),
                MaterialFrameTarget::Gbuffer2 => "GBuffer2".into(),
                MaterialFrameTarget::LightBuffer => "LightBuffer".into(),
                MaterialFrameTarget::GiApplied => "gi_applied".into(),
                MaterialFrameTarget::Fogged => "fogged".into(),
                MaterialFrameTarget::Depth => "depth".into(),
                MaterialFrameTarget::DepthFade => "depth_fade".into(),
                MaterialFrameTarget::DepthMerged => "depth_merged".into(),
                MaterialFrameTarget::Velocity => "velocity".into(),
                MaterialFrameTarget::Mask => "mask".into(),
            },
            Self::Custom { custom } => format!("custom:{custom}"),
        }
    }
}

/// Формат material-local target. Depth-форматы выбираются из тех, что
/// поддержал адаптер; stencil доступен только у stencil-форматов.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MaterialPassFormat {
    #[default]
    #[serde(rename = "rgba16f")]
    Rgba16Float,
    #[serde(rename = "rgba8unorm")]
    Rgba8Unorm,
    #[serde(rename = "rgba32f")]
    Rgba32Float,
    #[serde(rename = "r32float")]
    R32Float,
    #[serde(rename = "r16float")]
    R16Float,
    #[serde(rename = "rg8unorm")]
    Rg8Unorm,
    #[serde(rename = "r8unorm")]
    R8Unorm,
    #[serde(rename = "r32uint")]
    R32Uint,
    #[serde(rename = "rgba8uint")]
    Rgba8Uint,
    #[serde(rename = "depth32float")]
    Depth32Float,
    #[serde(rename = "depth32float_stencil8")]
    Depth32FloatStencil8,
    #[serde(rename = "depth24plus_stencil8")]
    Depth24PlusStencil8,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MaterialPassTargetSpec {
    /// Raster sample count. Missing in older assets means single-sampled.
    #[serde(
        default = "single_sample_count",
        skip_serializing_if = "is_single_sample"
    )]
    pub sample_count: u32,
    pub name: String,
    #[serde(default)]
    pub format: MaterialPassFormat,
    /// Доля внутреннего разрешения кадра (0.25..1.0).
    #[serde(default = "default_one", skip_serializing_if = "is_one")]
    pub scale: f32,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MaterialPassLoad {
    #[default]
    Load,
    Clear,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MaterialPassStore {
    #[default]
    Store,
    Discard,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MaterialPassBlendFactor {
    Zero,
    One,
    SrcColor,
    OneMinusSrcColor,
    SrcAlpha,
    OneMinusSrcAlpha,
    DstColor,
    OneMinusDstColor,
    DstAlpha,
    OneMinusDstAlpha,
    SrcAlphaSaturated,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MaterialPassBlendOp {
    Add,
    Subtract,
    ReverseSubtract,
    Min,
    Max,
}

/// Полный blend-компонент; пресеты ниже — короткая запись частых случаев.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MaterialPassBlendComponent {
    pub src: MaterialPassBlendFactor,
    pub dst: MaterialPassBlendFactor,
    pub op: MaterialPassBlendOp,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MaterialPassBlend {
    /// src=one, dst=zero.
    Replace,
    /// Обычный альфа-бленд: src=src_alpha, dst=one_minus_src_alpha.
    Alpha,
    /// Premultiplied: src=one, dst=one_minus_src_alpha.
    Premultiplied,
    /// src=one, dst=one.
    Additive,
    /// src=dst, dst=zero.
    Multiply,
    Custom {
        color: MaterialPassBlendComponent,
        alpha: MaterialPassBlendComponent,
    },
}

impl Default for MaterialPassBlend {
    fn default() -> Self {
        Self::Replace
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MaterialPassColorWrite {
    #[serde(default = "default_true")]
    pub r: bool,
    #[serde(default = "default_true")]
    pub g: bool,
    #[serde(default = "default_true")]
    pub b: bool,
    #[serde(default = "default_true")]
    pub a: bool,
}

impl Default for MaterialPassColorWrite {
    fn default() -> Self {
        Self {
            r: true,
            g: true,
            b: true,
            a: true,
        }
    }
}

impl MaterialPassColorWrite {
    pub fn is_all(&self) -> bool {
        self.r && self.g && self.b && self.a
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MaterialPassColorTarget {
    pub target: MaterialPassTarget,
    #[serde(default)]
    pub load: MaterialPassLoad,
    #[serde(default)]
    pub store: MaterialPassStore,
    #[serde(default)]
    pub blend: MaterialPassBlend,
    #[serde(default, skip_serializing_if = "MaterialPassColorWrite::is_all")]
    pub write: MaterialPassColorWrite,
    /// Значение Clear; для Load не используется. Для integer-форматов
    /// компоненты усекаются до u32.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub clear: Option<[f32; 4]>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MaterialPassCompare {
    Never,
    Less,
    Equal,
    LessEqual,
    Greater,
    NotEqual,
    GreaterEqual,
    Always,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MaterialPassStencilOp {
    #[default]
    Keep,
    Zero,
    Replace,
    Invert,
    IncrementClamp,
    DecrementClamp,
    IncrementWrap,
    DecrementWrap,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MaterialPassStencilFace {
    #[serde(default = "default_stencil_compare")]
    pub compare: MaterialPassCompare,
    #[serde(default)]
    pub pass: MaterialPassStencilOp,
    #[serde(default)]
    pub fail: MaterialPassStencilOp,
    #[serde(default)]
    pub depth_fail: MaterialPassStencilOp,
}

impl Default for MaterialPassStencilFace {
    fn default() -> Self {
        Self {
            compare: MaterialPassCompare::Always,
            pass: MaterialPassStencilOp::Keep,
            fail: MaterialPassStencilOp::Keep,
            depth_fail: MaterialPassStencilOp::Keep,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MaterialPassStencil {
    #[serde(default)]
    pub reference: u32,
    #[serde(default = "default_stencil_mask")]
    pub read_mask: u32,
    #[serde(default = "default_stencil_mask")]
    pub write_mask: u32,
    #[serde(default)]
    pub front: MaterialPassStencilFace,
    #[serde(default)]
    pub back: MaterialPassStencilFace,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MaterialPassDepth {
    /// None — пасс без depth/stencil-вложения.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<MaterialPassTarget>,
    #[serde(default = "default_depth_compare")]
    pub compare: MaterialPassCompare,
    #[serde(default)]
    pub write: bool,
    /// true — фрагмент пишет `@builtin(frag_depth)`; требует depth-цель.
    #[serde(default)]
    pub output: bool,
    #[serde(default)]
    pub load: MaterialPassLoad,
    #[serde(default)]
    pub store: MaterialPassStore,
    #[serde(default = "default_depth_clear")]
    pub clear: f32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stencil: Option<MaterialPassStencil>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MaterialPassReadAccess {
    /// textureSample через material_sampler (только filterable float).
    #[default]
    Sample,
    /// textureLoad без сэмплера; обязателен для depth/integer/unfilterable.
    Load,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MaterialPassRead {
    /// Имя для WGSL-ноды чтения (уникальный идентификатор).
    pub name: String,
    pub target: MaterialPassTarget,
    /// Задано — читается target другого `.gmat`; рендер требует явного
    /// `after` на пасс-производитель.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub material: Option<GesRef>,
    #[serde(default)]
    pub access: MaterialPassReadAccess,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct GraphonMaterialPass {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shader: Option<GesRef>,
    #[serde(default)]
    pub phase: MaterialPassPhase,
    #[serde(default, skip_serializing_if = "is_material_pass_geometry")]
    pub execution: MaterialPassExecution,
    /// Отсечение граней (как SgRenderState у surface/glass).
    #[serde(default)]
    pub cull: graphon_render::shader_graph::SgCull,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub after: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub color: Vec<MaterialPassColorTarget>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub depth: Option<MaterialPassDepth>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub reads: Vec<MaterialPassRead>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub params: BTreeMap<String, SgParamValue>,
    #[serde(default, skip_serializing_if = "std::collections::BTreeSet::is_empty")]
    pub keywords: std::collections::BTreeSet<String>,
}

impl GraphonMaterialPass {
    pub fn new(name: &str) -> Self {
        Self {
            name: name.to_string(),
            shader: None,
            phase: MaterialPassPhase::default(),
            execution: MaterialPassExecution::default(),
            cull: graphon_render::shader_graph::SgCull::Off,
            after: Vec::new(),
            color: Vec::new(),
            depth: None,
            reads: Vec::new(),
            params: BTreeMap::new(),
            keywords: std::collections::BTreeSet::new(),
        }
    }
}

fn default_stencil_compare() -> MaterialPassCompare {
    MaterialPassCompare::Always
}

fn default_stencil_mask() -> u32 {
    0xff
}

fn default_depth_compare() -> MaterialPassCompare {
    MaterialPassCompare::LessEqual
}

fn default_depth_clear() -> f32 {
    1.0
}

/// Ассет-материал: шейдер + текстура + PBR + параметры.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct GraphonMaterial {
    pub version: u32,
    #[serde(default)]
    pub name: String,
    /// Необязательная классификация в project surface-каталоге (звук шагов).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub surface: String,
    /// Шейдер поверхности: .gsg-граф или рукописный .wgsl.
    /// None — дефолтная PBR-поверхность (без шейдер-графа).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shader: Option<GesRef>,
    /// Альбедо-текстура (ключ библиотеки, как texture в .ges).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub texture: Option<GesRef>,
    /// Карта нормалей (44b, тангент-пространство) — линейный data-массив.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub texture_normal: Option<GesRef>,
    /// Металл-шероховатость (44b): G = шероховатость, B = металличность
    /// (glTF) — линейный data-массив; скаляры ниже — множители.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub texture_mr: Option<GesRef>,
    /// Emissive-карта (44b): RGB свечения × emissive — material-массив.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub texture_emissive: Option<GesRef>,
    /// Карта высот для тесселяции — линейный data-массив (как normal/MR).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub texture_height: Option<GesRef>,
    /// Тесселяция: подразделение + выдавливание по texture_height.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tess: Option<graphon_render::tess::TessSettings>,
    #[serde(default = "default_white3", skip_serializing_if = "is_white3")]
    pub albedo: [f32; 3],
    #[serde(default = "default_one", skip_serializing_if = "is_one")]
    pub roughness: f32,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub metalness: f32,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub emissive: f32,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub checker: bool,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub transmission: f32,
    /// Сила просвета (backlight, ткань): множитель маски SSS; 1.0 —
    /// максимум (SSS_GAIN в light.wgsl). Дефолт не пишется.
    #[serde(default = "default_one", skip_serializing_if = "is_one")]
    pub sss_gain: f32,
    #[serde(default = "default_ior", skip_serializing_if = "is_default_ior")]
    pub ior: f32,
    #[serde(default = "default_true", skip_serializing_if = "is_true")]
    pub glass_depth: bool,
    /// Raster face selection for stock PBR. Shader Graph uses its own render state.
    #[serde(default, skip_serializing_if = "crate::graphon_material::is_cull_off")]
    pub cull: graphon_render::shader_graph::SgCull,
    /// Прозрачный материал (alpha blend → forward-ветка).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub transparent: bool,
    /// Порог среза альфы (листва): альфа-канал альбедо-текстуры ниже
    /// порога отбрасывается (discard, opaque-ветка). 0 — выключен.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub alpha_cutoff: f32,
    /// Рендер-путь: false — deferred (gbuffer), true — forward (пасс
    /// forward_lit: shading поверх gi_applied, masked-заливка gbuffer
    /// depth/velocity/mask). Дефолт не пишется.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub forward: bool,
    /// Режим среза альфы в forward-пути: false — жёсткий порог alpha_cutoff,
    /// true — hashed alpha test (Wyman'17; хэш-порог сохраняет покрытие на
    /// мипах, остаточный шум добирает TAA). Дефолт не пишется.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub alpha_hashed: bool,
    /// Mesh blend (depth fade): дистанция в метрах, на которой покрытие
    /// альфы гасится у пересечения с чужой геометрией (hashed-растворение
    /// под TAA). 0 — выключен. Требует hashed-режим (иначе ползущая
    /// жёсткая кромка) и Z-prepass (источник глубины сцены без fade-мешей).
    /// Дефолт не пишется.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub fade_distance: f32,
    /// Оверрайды параметров графа; пустая карта не пишется.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty", rename = "params")]
    pub sg_params: BTreeMap<String, SgParamValue>,
    /// Значения кастомных параметров материального набора (42d).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub custom_params: BTreeMap<String, f32>,
    /// Keyword-ось (аналог [Toggle]/multi_compile у Unity): имена статических
    /// булевых параметров графа, которые этот материал принудительно
    /// включает. Каждый набор keywords — свой вариант пайплайнов (ключ
    /// варианта строится по статикам — отдельная ось не нужна); keyword
    /// форсит true поверх явного значения в sg_params. Пустой список
    /// не пишется.
    #[serde(default, skip_serializing_if = "std::collections::BTreeSet::is_empty")]
    pub keywords: std::collections::BTreeSet<String>,
    /// Базовый проход из `shader` (gbuffer/glass). false — материал
    /// полностью определяется `passes`.
    #[serde(default = "default_true", skip_serializing_if = "is_true")]
    pub base_pass: bool,
    /// Material-local render targets для pass-list.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub targets: Vec<MaterialPassTargetSpec>,
    /// Дополнительные проходы материала (порядок = порядок внутри phase).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub passes: Vec<GraphonMaterialPass>,
}

pub(crate) fn is_cull_off(value: &graphon_render::shader_graph::SgCull) -> bool {
    *value == graphon_render::shader_graph::SgCull::Off
}

fn default_white3() -> [f32; 3] {
    [1.0; 3]
}

fn is_white3(v: &[f32; 3]) -> bool {
    *v == [1.0; 3]
}

fn single_sample_count() -> u32 {
    1
}
fn is_single_sample(n: &u32) -> bool {
    *n == 1
}

fn default_one() -> f32 {
    1.0
}

fn is_one(v: &f32) -> bool {
    *v == 1.0
}

fn is_zero(v: &f32) -> bool {
    *v == 0.0
}

fn default_ior() -> f32 {
    1.5
}

fn is_default_ior(v: &f32) -> bool {
    *v == 1.5
}

impl Default for GraphonMaterial {
    fn default() -> Self {
        GraphonMaterial {
            version: GMAT_VERSION,
            name: String::new(),
            surface: String::new(),
            shader: None,
            texture: None,
            texture_normal: None,
            texture_mr: None,
            texture_emissive: None,
            texture_height: None,
            tess: None,
            albedo: [1.0; 3],
            roughness: 1.0,
            metalness: 0.0,
            emissive: 0.0,
            checker: false,
            transmission: 0.0,
            sss_gain: 1.0,
            ior: 1.5,
            glass_depth: true,
            cull: Default::default(),
            transparent: false,
            alpha_cutoff: 0.0,
            forward: false,
            alpha_hashed: false,
            fade_distance: 0.0,
            sg_params: BTreeMap::new(),
            custom_params: BTreeMap::new(),
            keywords: std::collections::BTreeSet::new(),
            base_pass: true,
            targets: Vec::new(),
            passes: Vec::new(),
        }
    }
}

impl GraphonMaterial {
    pub fn new(name: &str) -> Self {
        GraphonMaterial {
            version: GMAT_VERSION,
            name: name.to_string(),
            ..Default::default()
        }
    }

    /// Каноническая форма: serde_yaml_ng + BTreeMap — байт-стабильные диффы.
    /// Сохранение всегда мигрирует открытый legacy-ассет на актуальную версию,
    /// чтобы добавление `passes/targets` не оставляло их под `version: 1`.
    pub fn to_gmat_string(&self) -> Result<String, serde_yaml_ng::Error> {
        let mut canonical = self.clone();
        canonical.version = GMAT_VERSION;
        serde_yaml_ng::to_string(&canonical)
    }

    pub fn from_gmat_str(s: &str) -> Result<Self, serde_yaml_ng::Error> {
        let mut mat: Self = serde_yaml_ng::from_str(s)?;
        mat.version = GMAT_VERSION;
        Ok(mat)
    }
}

pub const GDM_VERSION: u32 = 1;

/// Материал декали (.gdm, этап 50b): текстуры из пулов кадра + параметры
/// каналов и необязательная ссылка на Decal Shader Graph. Флаги blend_* соответствуют битам
/// graphon_render::snapshot::decal_blend.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct DecalMaterial {
    pub version: u32,
    #[serde(default)]
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shader: Option<GesRef>,
    /// Overrides of exposed graph parameters; absent values inherit the graph.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty", rename = "params")]
    pub sg_params: BTreeMap<String, SgParamValue>,
    /// Альбедо с альфа-маской (sRGB-пул); None — цветное пятно с радиальным
    /// фейдом.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub albedo: Option<GesRef>,
    /// Normal-карта (тангент-пространство бокса декали) — data-пул.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub normal: Option<GesRef>,
    /// MR-карта: G — множитель шероховатости, B — металличность — data-пул.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mr: Option<GesRef>,
    /// Tint альбедо (множится на цвет декали).
    #[serde(default = "default_white3", skip_serializing_if = "is_white3")]
    pub tint: [f32; 3],
    /// Базовая непрозрачность (множится на «Плотность» декали).
    #[serde(default = "default_one", skip_serializing_if = "is_one")]
    pub alpha: f32,
    /// Базовая шероховатость (множится на G-канал MR-карты).
    #[serde(default = "default_half", skip_serializing_if = "is_half")]
    pub roughness: f32,
    /// Металличность без MR-карты.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub metal: f32,
    /// Блендить альбедо (RGB GBuffer0).
    #[serde(default = "default_true", skip_serializing_if = "is_true")]
    pub blend_albedo: bool,
    /// Блендить нормали (без normal-карты — «мокрое пятно»).
    #[serde(default = "default_true", skip_serializing_if = "is_true")]
    pub blend_normal: bool,
    /// Блендить шероховатость.
    #[serde(default = "default_true", skip_serializing_if = "is_true")]
    pub blend_roughness: bool,
    /// Блендить металличность (по умолчанию выключен: металл 0 —
    /// «не трогать», включение — осознанное действие).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub blend_metal: bool,
}

fn default_half() -> f32 {
    0.5
}

fn is_half(v: &f32) -> bool {
    *v == 0.5
}

fn default_true() -> bool {
    true
}

fn is_true(v: &bool) -> bool {
    *v
}

impl Default for DecalMaterial {
    fn default() -> Self {
        Self {
            version: GDM_VERSION,
            name: String::new(),
            shader: None,
            sg_params: BTreeMap::new(),
            albedo: None,
            normal: None,
            mr: None,
            tint: [1.0; 3],
            alpha: 1.0,
            roughness: 0.5,
            metal: 0.0,
            blend_albedo: true,
            blend_normal: true,
            blend_roughness: true,
            blend_metal: false,
        }
    }
}

impl DecalMaterial {
    pub fn new(name: &str) -> Self {
        DecalMaterial {
            version: GDM_VERSION,
            name: name.to_string(),
            ..Default::default()
        }
    }

    /// Ignore stale, hidden or incompatible overrides without mutating the asset.
    pub(crate) fn overrides_for(
        &self,
        graph: &graphon_render::ShaderGraph,
    ) -> BTreeMap<String, SgParamValue> {
        self.sg_params
            .iter()
            .filter(|(name, value)| {
                graph.params.iter().any(|p| {
                    if !p.exposed {
                        return false;
                    }
                    if let Some(count) = p.count {
                        return matches!(value, SgParamValue::Scalar(_))
                            && (0..count).any(|i| **name == format!("{}[{i}]", p.name));
                    }
                    **name == p.name && value.ty() == p.default.ty()
                })
            })
            .map(|(name, value)| (name.clone(), value.clone()))
            .collect()
    }

    pub fn to_gdm_string(&self) -> Result<String, serde_yaml_ng::Error> {
        serde_yaml_ng::to_string(self)
    }

    pub fn from_gdm_str(s: &str) -> Result<Self, serde_yaml_ng::Error> {
        serde_yaml_ng::from_str(s)
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn pbr_cull_roundtrips_material_and_inline_legacy_defaults() {
        use crate::scene::GesMaterial;
        use graphon_render::shader_graph::SgCull;
        let mut asset = GraphonMaterial::from_gmat_str("version: 1").unwrap();
        let mut inline: GesMaterial = serde_yaml_ng::from_str("{}").unwrap();
        assert_eq!((asset.cull, inline.cull), (SgCull::Off, SgCull::Off));
        assert!(!asset.to_gmat_string().unwrap().contains("cull:"));
        assert!(!serde_yaml_ng::to_string(&inline).unwrap().contains("cull:"));
        for mode in [SgCull::Back, SgCull::Front] {
            asset.cull = mode;
            inline.cull = mode;
            assert_eq!(
                GraphonMaterial::from_gmat_str(&asset.to_gmat_string().unwrap())
                    .unwrap()
                    .cull,
                mode
            );
            assert_eq!(
                serde_yaml_ng::from_str::<GesMaterial>(&serde_yaml_ng::to_string(&inline).unwrap())
                    .unwrap()
                    .cull,
                mode
            );
        }
    }

    #[test]
    fn glass_depth_material_roundtrip() {
        let mut material = super::GraphonMaterial::default();
        assert!(material.glass_depth);
        material.glass_depth = false;
        let restored =
            super::GraphonMaterial::from_gmat_str(&material.to_gmat_string().unwrap()).unwrap();
        assert!(!restored.glass_depth);
    }

    use super::*;

    /// Каноничность: round-trip бит-в-байт, дефолтные поля не пишутся.
    #[test]
    fn gmat_round_trip_is_canonical() {
        let mut mat = GraphonMaterial::new("Ржавый металл");
        mat.surface = "metal".into();
        mat.shader = Some(GesRef {
            uid: 42,
            path: "shader_graphs/rust.gsg".into(),
        });
        mat.texture = Some(GesRef {
            uid: 0,
            path: "textures/rust.png".into(),
        });
        // Карты (44b): пишутся только заданные, пустые не мусорят диффы.
        mat.texture_normal = Some(GesRef {
            uid: 7,
            path: "textures/rust_normal.png".into(),
        });
        mat.texture_mr = Some(GesRef {
            uid: 0,
            path: "textures/rust_mr.png".into(),
        });
        mat.albedo = [0.8, 0.35, 0.2];
        mat.roughness = 0.85;
        mat.sg_params
            .insert("tint".into(), SgParamValue::Scalar(0.5));
        mat.custom_params.insert("mat_g".into(), 0.4);

        let text = mat.to_gmat_string().unwrap();
        assert!(text.contains("surface: metal"));
        assert!(text.contains("shader:") && text.contains("rust.gsg"));
        assert!(text.contains("textures/rust.png"));
        assert!(text.contains("texture_normal:") && text.contains("rust_normal.png"));
        assert!(text.contains("texture_mr:"));
        assert!(!text.contains("texture_emissive"), "пустой слот не пишется");
        assert!(text.contains("albedo:") && text.contains("roughness: 0.85"));
        // Дефолты не пишутся.
        assert!(
            !text.contains("metalness"),
            "дефолтный metalness не пишется"
        );
        assert!(
            !text.contains("transmission"),
            "дефолтное transmission не пишется"
        );
        assert!(
            !text.contains("sss_gain"),
            "дефолтная сила просвета не пишется"
        );
        assert!(!text.contains("transparent"), "false не пишется");
        assert!(
            !text.contains("fade_distance"),
            "нулевой mesh blend не пишется"
        );
        assert!(!text.contains("uid: 0"), "uid 0 не пишется");
        let back = GraphonMaterial::from_gmat_str(&text).unwrap();
        assert_eq!(back, mat);
        assert_eq!(back.to_gmat_string().unwrap(), text, "байт-стабильность");

        // Mesh blend: заданное значение пишется и переживает round-trip.
        let mut blended = GraphonMaterial::new("камень");
        blended.fade_distance = 0.4;
        let text = blended.to_gmat_string().unwrap();
        assert!(text.contains("fade_distance: 0.4"));
        assert_eq!(GraphonMaterial::from_gmat_str(&text).unwrap(), blended);

        // Голый материал — только версия/имя.
        let plain = GraphonMaterial::new("пустой").to_gmat_string().unwrap();
        assert!(!plain.contains("shader:") && !plain.contains("albedo:"));
        assert!(
            !plain.contains("surface:"),
            "пустая классификация не пишется"
        );
        let plain_back = GraphonMaterial::from_gmat_str(&plain).unwrap();
        assert_eq!(plain_back, GraphonMaterial::new("пустой"));
    }

    /// v2: pass-list и custom targets переживают round-trip; старый v1
    /// читается с дефолтами (base_pass=true, без проходов).
    #[test]
    fn gmat_v2_pass_list_round_trip_and_v1_compat() {
        let mut mat = GraphonMaterial::new("слои");
        mat.targets.push(MaterialPassTargetSpec {
            sample_count: 1,
            name: "coat".into(),
            format: MaterialPassFormat::Rgba16Float,
            scale: 0.5,
        });
        let mut pass = GraphonMaterialPass::new("coat_overlay");
        pass.shader = Some(GesRef {
            uid: 42,
            path: "shader_graphs/coat.gsg".into(),
        });
        pass.phase = MaterialPassPhase::PostLighting;
        pass.execution = MaterialPassExecution::Fullscreen;
        pass.color.push(MaterialPassColorTarget {
            target: MaterialPassTarget::Frame(MaterialFrameTarget::GiApplied),
            load: MaterialPassLoad::Load,
            store: MaterialPassStore::Store,
            blend: MaterialPassBlend::Alpha,
            write: MaterialPassColorWrite::default(),
            clear: None,
        });
        pass.color.push(MaterialPassColorTarget {
            target: MaterialPassTarget::Custom {
                custom: "coat".into(),
            },
            load: MaterialPassLoad::Clear,
            store: MaterialPassStore::Store,
            blend: MaterialPassBlend::Replace,
            write: MaterialPassColorWrite::default(),
            clear: Some([0.0, 0.0, 0.0, 1.0]),
        });
        pass.depth = Some(MaterialPassDepth {
            target: Some(MaterialPassTarget::Frame(MaterialFrameTarget::Depth)),
            compare: MaterialPassCompare::LessEqual,
            write: false,
            output: false,
            load: MaterialPassLoad::Load,
            store: MaterialPassStore::Store,
            clear: 1.0,
            stencil: Some(MaterialPassStencil {
                reference: 1,
                read_mask: 0xff,
                write_mask: 0xff,
                front: MaterialPassStencilFace {
                    compare: MaterialPassCompare::Equal,
                    pass: MaterialPassStencilOp::Keep,
                    fail: MaterialPassStencilOp::Keep,
                    depth_fail: MaterialPassStencilOp::Keep,
                },
                back: MaterialPassStencilFace::default(),
            }),
        });
        pass.reads.push(MaterialPassRead {
            name: "prev_coat".into(),
            target: MaterialPassTarget::Custom {
                custom: "coat".into(),
            },
            material: None,
            access: MaterialPassReadAccess::Sample,
        });
        mat.passes.push(pass);

        let text = mat.to_gmat_string().unwrap();
        assert!(text.contains("version: 2"));
        assert!(text.contains("passes:") && text.contains("coat_overlay"));
        assert!(text.contains("execution: fullscreen"));
        assert!(text.contains("custom: coat"));
        assert!(
            text.contains("rgba16f"),
            "формат target — serde-имя из docs"
        );
        assert!(text.contains("stencil:"));
        let back = GraphonMaterial::from_gmat_str(&text).unwrap();
        assert_eq!(back, mat);
        assert_eq!(back.to_gmat_string().unwrap(), text, "байт-стабильность");

        // v1-файл без новых полей: дефолты не ломают загрузку.
        let v1 = "version: 1\nname: старый\n";
        let old = GraphonMaterial::from_gmat_str(v1).unwrap();
        assert_eq!(old.version, GMAT_VERSION);
        assert!(old.base_pass);
        assert!(old.passes.is_empty() && old.targets.is_empty());

        let mut defaults = GraphonMaterial::new("defaults");
        defaults.passes.push(GraphonMaterialPass::new("geometry"));
        let defaults_text = defaults.to_gmat_string().unwrap();
        assert!(
            !defaults_text.contains("execution:"),
            "geometry остаётся неявным дефолтом"
        );
    }

    #[test]
    fn gmat_save_never_emits_v2_passes_under_legacy_version() {
        let mut legacy = GraphonMaterial::new("legacy");
        legacy.version = 1;
        legacy.passes.push(GraphonMaterialPass::new("overlay"));
        let text = legacy.to_gmat_string().unwrap();
        assert!(text.contains("version: 2"));
        assert!(!text.contains("version: 1"));
        assert_eq!(
            GraphonMaterial::from_gmat_str(&text).unwrap().version,
            GMAT_VERSION
        );
    }

    /// .gdm (50b): round-trip, дефолты не пишутся, флаги каналов едут.
    #[test]
    fn gdm_round_trip_is_canonical() {
        let mut mat = DecalMaterial::new("Кровь");
        mat.albedo = Some(GesRef {
            uid: 0,
            path: "textures/decal_blood.png".into(),
        });
        mat.normal = Some(GesRef {
            uid: 0,
            path: "textures/decal_blood_n.png".into(),
        });
        mat.shader = Some(GesRef {
            uid: 0,
            path: "shader_graphs/blood.gsg".into(),
        });
        mat.sg_params
            .insert("strength".into(), SgParamValue::Scalar(0.7));
        mat.sg_params
            .insert("use_detail".into(), SgParamValue::Bool(true));
        mat.sg_params.insert(
            "detail".into(),
            SgParamValue::Texture(graphon_render::shader_graph::SgTexture {
                path: "assets/textures/detail.png".into(),
                tiling: [2.0, 3.0],
                offset: [0.1, 0.2],
            }),
        );
        mat.tint = [0.7, 0.05, 0.05];
        mat.alpha = 0.9;
        mat.roughness = 0.35;
        mat.blend_normal = false;

        let text = mat.to_gdm_string().unwrap();
        assert!(text.contains("decal_blood.png") && text.contains("tint:"));
        assert!(!text.contains("mr:"), "пустой MR не пишется");
        assert!(!text.contains("metal"), "дефолтный металл не пишется");
        assert!(!text.contains("blend_metal"), "дефолтный флаг не пишется");
        assert!(!text.contains("blend_albedo"), "дефолтный true не пишется");
        assert!(text.contains("blend_normal: false"));
        let back = DecalMaterial::from_gdm_str(&text).unwrap();
        assert_eq!(back, mat);
        assert_eq!(back.to_gdm_string().unwrap(), text, "байт-стабильность");

        // Голый .gdm — только версия/имя, все флаги по дефолту.
        let plain = DecalMaterial::new("пустой").to_gdm_string().unwrap();
        let plain_back = DecalMaterial::from_gdm_str(&plain).unwrap();
        assert_eq!(plain_back, DecalMaterial::new("пустой"));
        assert!(plain_back.blend_albedo && plain_back.blend_roughness);
        assert!(plain_back.shader.is_none());
        assert!(plain_back.sg_params.is_empty());
        assert!(!plain.contains("params:"));
    }
}
