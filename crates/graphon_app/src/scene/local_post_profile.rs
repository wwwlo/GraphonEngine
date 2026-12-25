//! Spatial post volumes keep one sparse profile per scene entity. An absent switch
//! inherits the lower-priority state, rather than disabling the effect.
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Clone, Copy, Default, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PostVolumeShape {
    #[default]
    Box,
    Sphere,
}
impl PostVolumeShape {
    pub fn is_box(&self) -> bool {
        *self == Self::Box
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[repr(usize)]
pub enum LocalEffect {
    Bloom,
    Flares,
    DepthOfField,
    AutoExposure,
    ColorGrade,
    ChromaticAberration,
    Grain,
    Pixelate,
    Vignette,
    Purkinje,
    Daltonize,
    Bands,
    NightVision,
    Thermal,
    Frame,
    GodRays,
    MotionBlur,
    BokehDof,
    LocalExposure,
    Lut3d,
    Kuwahara,
    LensDirt,
    LensDistortion,
    AnamorphicStreaks,
    SharpenDeblur,
    Dlaa,
    Smaa,
}
impl LocalEffect {
    pub const ALL: &'static [Self] = &[
        Self::Bloom,
        Self::Flares,
        Self::DepthOfField,
        Self::AutoExposure,
        Self::ColorGrade,
        Self::ChromaticAberration,
        Self::Grain,
        Self::Pixelate,
        Self::Vignette,
        Self::Purkinje,
        Self::Daltonize,
        Self::Bands,
        Self::NightVision,
        Self::Thermal,
        Self::Frame,
        Self::GodRays,
        Self::MotionBlur,
        Self::BokehDof,
        Self::LocalExposure,
        Self::Lut3d,
        Self::Kuwahara,
        Self::LensDirt,
        Self::LensDistortion,
        Self::AnamorphicStreaks,
        Self::SharpenDeblur,
        Self::Dlaa,
        Self::Smaa,
    ];
    pub fn label(self) -> &'static str {
        match self {
            Self::Bloom => "Bloom",
            Self::Flares => "Блики объектива",
            Self::DepthOfField => "Глубина резкости",
            Self::AutoExposure => "Автоэкспозиция",
            Self::ColorGrade => "Цветокоррекция",
            Self::ChromaticAberration => "Хроматическая аберрация",
            Self::Grain => "Зерно",
            Self::Pixelate => "Пикселизация",
            Self::Vignette => "Виньетка",
            Self::Purkinje => "Эффект Пуркинье",
            Self::Daltonize => "Коррекция цветовосприятия",
            Self::Bands => "Кинополосы",
            Self::NightVision => "Ночное видение",
            Self::Thermal => "Тепловизор",
            Self::Frame => "Рамка",
            Self::GodRays => "Световые лучи",
            Self::MotionBlur => "Motion Blur",
            Self::BokehDof => "Bokeh DoF",
            Self::LocalExposure => "Local Exposure",
            Self::Lut3d => "3D Color LUT",
            Self::Kuwahara => "Kuwahara",
            Self::LensDirt => "Lens Dirt",
            Self::LensDistortion => "Lens Distortion",
            Self::AnamorphicStreaks => "Anamorphic Streaks",
            Self::SharpenDeblur => "Sharpen / Deblur",
            Self::Dlaa => "DLAA",
            Self::Smaa => "SMAA",
        }
    }
}

#[derive(Clone, Default, PartialEq, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct LocalPostProfile {
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub effects: BTreeMap<LocalEffect, bool>,
    #[serde(skip_serializing_if = "resources_empty")]
    pub resources: super::LocalPostResources,
}
impl LocalPostProfile {
    pub fn is_empty(&self) -> bool {
        self.effects.is_empty() && resources_empty(&self.resources)
    }
}
fn resources_empty(r: &super::LocalPostResources) -> bool {
    r.lut_asset.is_none() && r.dirt_mask.is_none() && r.post_stack.is_empty()
}
