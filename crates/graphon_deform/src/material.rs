#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DeformableMaterial {
    pub density: f32,
    pub stretch_stiffness: f32,
    pub bending_stiffness: f32,
    pub damping: f32,
    pub friction: f32,
}

impl Default for DeformableMaterial {
    fn default() -> Self {
        Self {
            density: 1.0,
            stretch_stiffness: 100.0,
            bending_stiffness: 1.0,
            damping: 0.02,
            friction: 0.5,
        }
    }
}

impl DeformableMaterial {
    pub fn validate(&self) -> Result<(), &'static str> {
        if !self.density.is_finite() || self.density <= 0.0 {
            return Err("density must be finite and positive");
        }
        if [
            self.stretch_stiffness,
            self.bending_stiffness,
            self.damping,
            self.friction,
        ]
        .iter()
        .any(|v| !v.is_finite() || *v < 0.0)
        {
            return Err("material coefficients must be finite and nonnegative");
        }
        Ok(())
    }
}
