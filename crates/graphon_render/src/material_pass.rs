//! Многопроходные материалы: runtime-контракт pass-list.
//!
//! Ассет `.gmat` описывает material-local render targets и упорядоченные
//! проходы; app-сторона резолвит ссылки и присылает в кадр
//! [`MaterialPassLayout`]. Этот модуль не знает ни `World`, ни app-типов:
//! только цели, форматы, состояния и зависимости, по которым рендер
//! собирает пайплайны и мини-render-graph.

use wgpu::{
    BlendState, Color, ColorWrites, CompareFunction, LoadOp, StencilState, StoreOp, TextureFormat,
};

use crate::hash::fnv1a;

/// Точка вставки pass-list'а в фиксированный кадр. Порядок вариантов —
/// порядок стадий: pre_lighting → post_lighting → post_fogging.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum PassPhase {
    #[default]
    PreLighting,
    PostLighting,
    PostFogging,
}

/// Способ исполнения pass-list entry. Fullscreen сохраняет тот же layout
/// attachments/reads, но вместо mesh-дро выполняет один полноэкранный
/// треугольник на материал.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum PassExecution {
    #[default]
    Geometry,
    Fullscreen,
}

/// Кадровые цели, которые материал может читать/писать. Внутренние
/// TAA/SSR/PT/post scratch-таргеты сюда не входят.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum FrameTarget {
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

impl FrameTarget {
    pub fn label(self) -> &'static str {
        match self {
            Self::Gbuffer0 => "GBuffer0",
            Self::Gbuffer1 => "GBuffer1",
            Self::Gbuffer2 => "GBuffer2",
            Self::LightBuffer => "LightBuffer",
            Self::GiApplied => "gi_applied",
            Self::Fogged => "fogged",
            Self::Depth => "depth",
            Self::DepthFade => "depth_fade",
            Self::DepthMerged => "depth_merged",
            Self::Velocity => "velocity",
            Self::Mask => "mask",
        }
    }

    /// Доступна ли цель к моменту anchor. Проверка защищает от чтения
    /// ещё не созданного/уже перезаписанного буфера.
    pub fn available_at(self, phase: PassPhase) -> bool {
        match phase {
            PassPhase::PreLighting => matches!(
                self,
                Self::Gbuffer0
                    | Self::Gbuffer1
                    | Self::Gbuffer2
                    | Self::LightBuffer
                    | Self::Depth
                    | Self::DepthFade
                    | Self::Velocity
                    | Self::Mask
            ),
            PassPhase::PostLighting => matches!(
                self,
                Self::Gbuffer0
                    | Self::Gbuffer1
                    | Self::Gbuffer2
                    | Self::LightBuffer
                    | Self::GiApplied
                    | Self::Depth
                    | Self::DepthFade
                    | Self::DepthMerged
                    | Self::Velocity
                    | Self::Mask
            ),
            PassPhase::PostFogging => matches!(
                self,
                Self::Gbuffer0
                    | Self::Gbuffer1
                    | Self::Gbuffer2
                    | Self::LightBuffer
                    | Self::GiApplied
                    | Self::Fogged
                    | Self::Depth
                    | Self::DepthFade
                    | Self::DepthMerged
                    | Self::Velocity
                    | Self::Mask
            ),
        }
    }
}

/// Идентификатор цели пасса. Custom-цель принадлежит материалу: имя
/// уникально в пределах `owner` (uid `.gmat`).
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum PassTarget {
    Frame(FrameTarget),
    Custom { owner: u64, name: String },
}

impl PassTarget {
    pub fn label(&self) -> String {
        match self {
            Self::Frame(t) => t.label().to_string(),
            Self::Custom { owner, name } => format!("{owner}:{name}"),
        }
    }
}

/// Чтение цели: sample через material_sampler, textureLoad или depth-загрузка.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum PassReadAccess {
    #[default]
    Sample,
    Load,
}

/// Тип ресурса в bind group чтения. Формат уже разрешён app-стороной.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum PassReadType {
    /// filterable float texture_2d<f32>.
    FloatFilterable,
    /// non-filterable float texture_2d<f32>; чтение только textureLoad.
    FloatUnfilterable,
    /// texture_depth_2d; textureLoad.
    Depth,
    /// texture_2d<u32>; textureLoad.
    Uint,
}

#[derive(Clone, Debug)]
pub struct PassReadLayout {
    /// Имя ноды `PassTargetRead` (WGSL-идентификатор, проверяется кодогеном).
    pub name: String,
    pub target: PassTarget,
    pub ty: PassReadType,
    pub access: PassReadAccess,
}

#[derive(Clone, Debug)]
pub struct PassColorLayout {
    pub target: PassTarget,
    pub format: TextureFormat,
    pub blend: BlendState,
    pub write: ColorWrites,
    pub load: LoadOp<Color>,
    pub store: StoreOp,
}

#[derive(Clone, Debug)]
pub struct PassDepthLayout {
    pub target: PassTarget,
    pub format: TextureFormat,
    pub compare: CompareFunction,
    pub write: bool,
    /// Фрагмент пишет `@builtin(frag_depth)`.
    pub output: bool,
    pub load: LoadOp<f32>,
    pub store: StoreOp,
    pub stencil: Option<StencilState>,
    /// `set_stencil_reference` для прохода (0 без stencil).
    pub reference: u32,
}

/// Supported raster counts, validated before a material pass gets a pipeline.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PassSampleCount {
    #[default]
    Single,
    Four,
}

impl PassSampleCount {
    pub fn from_count(n: u32) -> Result<Self, String> {
        match n {
            1 => Ok(Self::Single),
            4 => Ok(Self::Four),
            _ => Err(format!("sample_count must be 1 or 4, got {n}")),
        }
    }

    pub const fn count(self) -> u32 {
        match self {
            Self::Single => 1,
            Self::Four => 4,
        }
    }
}

/// Полный layout одного прохода. Он входит в ключ пайплайна: один и тот же
/// `.gsg` с разными целями/форматами компилируется в разные варианты.
#[derive(Clone, Debug, Default)]
pub struct MaterialPassLayout {
    pub samples: PassSampleCount,
    pub phase: PassPhase,
    pub execution: PassExecution,
    pub colors: Vec<PassColorLayout>,
    pub depth: Option<PassDepthLayout>,
    pub reads: Vec<PassReadLayout>,
    pub cull: crate::shader_graph::SgCull,
}

/// Only portable attachment capabilities are assumed when no adapter-specific table is present.
pub(crate) fn supports_target_samples(
    features: wgpu::Features,
    format: TextureFormat,
    count: u32,
) -> bool {
    let guaranteed = format.guaranteed_format_features(features);
    matches!(count, 1 | 4)
        && features.contains(format.required_features())
        && guaranteed
            .allowed_usages
            .contains(wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING)
        && guaranteed.flags.sample_count_supported(count)
}

/// Same-frame export is valid only after all inputs and untouched attachment pixels
/// have defined contents; previous-frame allocations are never evidence.
pub(crate) fn exported_target_is_initialized(
    inputs_ready: bool,
    clear: bool,
    store: StoreOp,
    already_initialized: bool,
) -> bool {
    inputs_ready && store == StoreOp::Store && (clear || already_initialized)
}

impl MaterialPassLayout {
    pub fn hash(&self) -> u64 {
        // Debug-форма стабильна в пределах процесса; ключ кэша живёт там же.
        // Формат/состояния — Copy-структуры wgpu без собственного Hash.
        fnv1a(format!("{self:?}").as_bytes())
    }

    /// Проверка контракта до создания BGL/пайплайна.
    pub fn validate(&self) -> Result<(), String> {
        if self.colors.len() > 8 {
            return Err(format!(
                "color attachments: {} > 8 (лимит WebGPU)",
                self.colors.len()
            ));
        }
        if self.depth.is_none() && self.colors.is_empty() {
            return Err("у пасса нет ни color, ни depth-вложения".into());
        }
        let mut names = std::collections::BTreeSet::new();
        for r in &self.reads {
            if !is_wgsl_ident(&r.name) {
                return Err(format!("read «{}» — не WGSL-идентификатор", r.name));
            }
            if !names.insert(r.name.as_str()) {
                return Err(format!("read «{}» объявлен дважды", r.name));
            }
            if r.access == PassReadAccess::Sample
                && matches!(r.ty, PassReadType::Depth | PassReadType::Uint)
            {
                return Err(format!(
                    "read «{}»: depth/integer target нельзя сэмплировать — access=load",
                    r.name
                ));
            }
            if r.access == PassReadAccess::Sample && r.ty == PassReadType::FloatUnfilterable {
                return Err(format!(
                    "read «{}»: non-filterable формат требует access=load",
                    r.name
                ));
            }
        }
        for c in &self.colors {
            if c.format.is_depth_stencil_format() {
                return Err(format!(
                    "color target «{}» имеет depth-формат {:?}",
                    c.target.label(),
                    c.format
                ));
            }
            if matches!(
                c.format,
                TextureFormat::R32Uint | TextureFormat::Rgba8Uint | TextureFormat::Rgba32Uint
            ) && c.blend != BlendState::REPLACE
            {
                return Err(format!(
                    "color target «{}»: integer-формат {:?} не поддерживает blend",
                    c.target.label(),
                    c.format
                ));
            }
            if let PassTarget::Frame(f) = c.target {
                if !f.available_at(self.phase) {
                    return Err(format!(
                        "color target {} недоступен в фазе {:?}",
                        f.label(),
                        self.phase
                    ));
                }
            }
        }
        if let Some(d) = &self.depth {
            if !d.format.is_depth_stencil_format() {
                return Err(format!(
                    "depth target «{}» имеет не-depth формат {:?}",
                    d.target.label(),
                    d.format
                ));
            }
            if d.stencil.is_some()
                && !matches!(
                    d.format,
                    TextureFormat::Depth32FloatStencil8 | TextureFormat::Depth24PlusStencil8
                )
            {
                return Err(format!(
                    "stencil требует depth-формат с stencil, у «{}» — {:?}",
                    d.target.label(),
                    d.format
                ));
            }
            if let PassTarget::Frame(f) = d.target {
                if !f.available_at(self.phase) {
                    return Err(format!(
                        "depth target {} недоступен в фазе {:?}",
                        f.label(),
                        self.phase
                    ));
                }
            }
        }
        for r in &self.reads {
            if let PassTarget::Frame(f) = r.target {
                if !f.available_at(self.phase) {
                    return Err(format!(
                        "read «{}»: target {} недоступен в фазе {:?}",
                        r.name,
                        f.label(),
                        self.phase
                    ));
                }
            }
        }
        Ok(())
    }
}

fn is_wgsl_ident(s: &str) -> bool {
    let mut chars = s.chars();
    matches!(chars.next(), Some(c) if c.is_ascii_alphabetic() || c == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// WGSL-тип значения, которое пишет color target. Выходной пин графа всегда
/// vec4f; кодоген адаптирует его под этот тип.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PassColorType {
    Vec4f,
    Vec2f,
    F32,
    Vec4u,
    U32,
}

impl PassColorType {
    pub fn wgsl(self) -> &'static str {
        match self {
            Self::Vec4f => "vec4f",
            Self::Vec2f => "vec2f",
            Self::F32 => "f32",
            Self::Vec4u => "vec4u",
            Self::U32 => "u32",
        }
    }
}

/// Тип выхода по формату color target. Неподдержанный формат — ошибка
/// layout-валидации (проверяется app-стороной и повторно здесь).
pub fn color_type(format: TextureFormat) -> Result<PassColorType, String> {
    match format {
        TextureFormat::Rgba8Unorm
        | TextureFormat::Rgba8UnormSrgb
        | TextureFormat::Rgba16Float
        | TextureFormat::Rgba32Float => Ok(PassColorType::Vec4f),
        TextureFormat::Rg8Unorm => Ok(PassColorType::Vec2f),
        TextureFormat::R8Unorm | TextureFormat::R32Float | TextureFormat::R16Float => {
            Ok(PassColorType::F32)
        }
        TextureFormat::Rgba8Uint | TextureFormat::Rgba32Uint => Ok(PassColorType::Vec4u),
        TextureFormat::R32Uint => Ok(PassColorType::U32),
        other => Err(format!(
            "формат {other:?} не поддержан как color target пасса"
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn color(format: TextureFormat, blend: BlendState) -> PassColorLayout {
        PassColorLayout {
            target: PassTarget::Frame(FrameTarget::GiApplied),
            format,
            blend,
            write: ColorWrites::ALL,
            load: LoadOp::Load,
            store: StoreOp::Store,
        }
    }

    #[test]
    fn integer_color_target_rejects_blend() {
        let l = MaterialPassLayout {
            colors: vec![color(TextureFormat::R32Uint, BlendState::ALPHA_BLENDING)],
            ..Default::default()
        };
        assert!(l.validate().unwrap_err().contains("integer"));
    }

    #[test]
    fn stencil_requires_stencil_depth_format() {
        let l = MaterialPassLayout {
            phase: PassPhase::PostLighting,
            colors: vec![color(TextureFormat::Rgba16Float, BlendState::REPLACE)],
            depth: Some(PassDepthLayout {
                target: PassTarget::Frame(FrameTarget::Depth),
                format: TextureFormat::Depth32Float,
                compare: CompareFunction::LessEqual,
                write: false,
                output: false,
                load: LoadOp::Load,
                store: StoreOp::Store,
                stencil: Some(StencilState::default()),
                reference: 1,
            }),
            ..Default::default()
        };
        assert!(l.validate().unwrap_err().contains("stencil"));
    }

    #[test]
    fn material_target_samples_export_requires_current_initialization_and_valid_store() {
        assert!(exported_target_is_initialized(
            true,
            true,
            StoreOp::Store,
            false
        ));
        assert!(exported_target_is_initialized(
            true,
            false,
            StoreOp::Store,
            true
        ));
        assert!(!exported_target_is_initialized(
            true,
            false,
            StoreOp::Store,
            false
        ));
        assert!(!exported_target_is_initialized(
            true,
            true,
            StoreOp::Discard,
            true
        ));
        assert!(!exported_target_is_initialized(
            false,
            true,
            StoreOp::Store,
            true
        ));
        for format in [TextureFormat::Rgba8Unorm, TextureFormat::Depth32Float] {
            assert!(supports_target_samples(wgpu::Features::empty(), format, 4));
            assert!(!supports_target_samples(wgpu::Features::empty(), format, 3));
        }
    }

    #[test]
    fn execution_changes_layout_hash() {
        let geometry = MaterialPassLayout::default();
        let mut fullscreen = MaterialPassLayout::default();
        fullscreen.execution = PassExecution::Fullscreen;
        assert_ne!(geometry.hash(), fullscreen.hash());
    }

    #[test]
    fn target_must_be_available_at_phase() {
        let l = MaterialPassLayout {
            phase: PassPhase::PreLighting,
            colors: vec![PassColorLayout {
                target: PassTarget::Frame(FrameTarget::GiApplied),
                ..color(TextureFormat::Rgba16Float, BlendState::REPLACE)
            }],
            ..Default::default()
        };
        assert!(l.validate().unwrap_err().contains("недоступен"));
    }
}
