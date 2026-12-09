//! Authoring component for arbitrary triangle-mesh GPU cloth.
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct ClothComponent {
    pub density: f32,
    pub stretch_stiffness: f32,
    pub bending_stiffness: f32,
    pub damping: f32,
    pub friction: f32,
    pub thickness: f32,
    pub self_collision: bool,
    pub substeps: u32,
    pub iterations: u32,
}
impl Default for ClothComponent {
    fn default() -> Self {
        Self {
            density: 0.28, stretch_stiffness: 100.0,
            bending_stiffness: 1.0, damping: 0.02,
            friction: 0.5, thickness: 0.01,
            self_collision: true, substeps: 2, iterations: 3,
        }
    }
}
impl ClothComponent {
    pub fn validate(self) -> Result<(), &'static str> {
        if !self.density.is_finite() || self.density <= 0.0
            || [self.stretch_stiffness, self.bending_stiffness,
                self.damping, self.friction, self.thickness]
                .iter().any(|&v| !v.is_finite() || v < 0.0)
            || self.substeps == 0 || self.substeps > 32
            || self.iterations == 0 || self.iterations > 64 {
            return Err("invalid cloth component");
        }
        Ok(())
    }
}
