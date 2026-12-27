//! Scene-owned authored parameters. The density payload never goes into a .ges file.
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FogMediumMode {
    /// Original sphere or separately composited Volume Graph.
    #[default]
    Legacy,
    Sphere,
    ShaderGraph,
    Box,
    BakedVolume,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FogBakeFormat {
    #[default]
    R8Unorm,
    R16Float,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FogRuleMode {
    #[default]
    AboveSurface,
    BelowSurface,
    AroundSurface,
    InsideMesh,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FogRuleOp {
    Add,
    #[default]
    Max,
    Subtract,
    Replace,
    Exclude,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct FogBakeRule {
    pub tags: Vec<String>,
    pub include_children: bool,
    pub mode: FogRuleMode,
    pub distance: f32,
    pub offset: f32,
    pub falloff: f32,
    pub density: f32,
    pub operation: FogRuleOp,
    pub priority: i32,
}
impl Default for FogBakeRule {
    fn default() -> Self {
        Self {
            tags: Vec::new(),
            include_children: false,
            mode: FogRuleMode::default(),
            distance: 2.0,
            offset: 0.0,
            falloff: 1.0,
            density: 0.08,
            operation: FogRuleOp::default(),
            priority: 0,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct FogBakeSettings {
    pub resolution: [u32; 3],
    pub format: FogBakeFormat,
    pub rules: Vec<FogBakeRule>,
    #[serde(skip_serializing_if = "super::defs::is_zero_u")]
    pub baked_uid: u64,
    #[serde(skip_serializing_if = "super::defs::is_zero_u")]
    pub baked_fingerprint: u64,
}
impl Default for FogBakeSettings {
    fn default() -> Self {
        Self {
            resolution: [64; 3],
            format: FogBakeFormat::default(),
            rules: Vec::new(),
            baked_uid: 0,
            baked_fingerprint: 0,
        }
    }
}
impl FogBakeSettings {
    pub(crate) fn is_default(&self) -> bool {
        self == &Self::default()
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct FogMediumSettings {
    pub mode: FogMediumMode,
    /// Runtime scale of baked physical extinction; not part of bake identity.
    #[serde(skip_serializing_if = "super::defs::is_one_f32")]
    pub density_multiplier: f32,
    /// Edge fade width in normalized 0..1 field coordinates, per side.
    pub edge: f32,
    pub noise_strength: f32,
    #[serde(skip_serializing_if = "FogBakeSettings::is_default")]
    pub bake: FogBakeSettings,
}
impl Default for FogMediumSettings {
    fn default() -> Self {
        Self {
            mode: FogMediumMode::Legacy,
            density_multiplier: 1.0,
            edge: 0.0,
            noise_strength: 0.0,
            bake: FogBakeSettings::default(),
        }
    }
}
impl FogMediumSettings {
    pub(crate) fn is_default(&self) -> bool {
        self == &Self::default()
    }
}
