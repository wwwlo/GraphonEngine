//! Scene opt-in display-space restoration. Legacy preserves the pre-existing CAS/RCAS policy.
use serde::{Deserialize, Serialize};

#[derive(Debug, Copy, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SharpenDeblurMode {
    #[default]
    #[serde(alias = "Legacy")]
    Legacy,
    #[serde(alias = "Off")]
    Off,
    #[serde(alias = "Sharpen")]
    Sharpen,
    #[serde(alias = "Deblur")]
    Deblur,
}

#[derive(Debug, Copy, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SharpenDeblurSettings {
    pub mode: SharpenDeblurMode,
    pub strength: f32,
    /// Assumed blur footprint, in display pixels (after any scaling).
    pub radius_px: f32,
    /// Local variation below this threshold in encoded luma is left unchanged.
    pub noise_floor: f32,
}

impl Default for SharpenDeblurSettings {
    fn default() -> Self {
        Self {
            mode: SharpenDeblurMode::Legacy,
            strength: 0.5,
            radius_px: 1.0,
            noise_floor: 2.0 / 255.0,
        }
    }
}

impl SharpenDeblurSettings {
    pub(crate) fn uniform(self) -> [f32; 4] {
        let mode = match self.mode {
            SharpenDeblurMode::Legacy => 0.,
            SharpenDeblurMode::Off => 1.,
            SharpenDeblurMode::Sharpen => 2.,
            SharpenDeblurMode::Deblur => 3.,
        };
        let finite = |v: f32, fallback: f32| if v.is_finite() { v } else { fallback };
        [
            mode,
            finite(self.strength, 0.).clamp(0., 1.),
            finite(self.radius_px, 1.).clamp(0.5, 2.),
            finite(self.noise_floor, 2. / 255.).clamp(0., 0.1),
        ]
    }
}

#[cfg(test)]
#[path = "sharpen_deblur/tests.rs"]
mod tests;
