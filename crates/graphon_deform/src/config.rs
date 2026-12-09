#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum DeformableBackend {
    #[default]
    Disabled,
    CpuReference,
    Gpu,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DeformableSolverConfig {
    pub fixed_dt: f32,
    pub substeps: u32,
    pub iterations: u32,
    pub backend: DeformableBackend,
}

impl Default for DeformableSolverConfig {
    fn default() -> Self {
        Self {
            fixed_dt: 1.0 / 60.0,
            substeps: 2,
            iterations: 8,
            backend: DeformableBackend::Disabled,
        }
    }
}

impl DeformableSolverConfig {
    pub fn validate(&self) -> Result<(), &'static str> {
        if !self.fixed_dt.is_finite() || self.fixed_dt <= 0.0 {
            return Err("fixed_dt must be finite and positive");
        }
        if self.substeps == 0 || self.iterations == 0 {
            return Err("substeps and iterations must be positive");
        }
        if self.fixed_dt / self.substeps as f32 == 0.0 {
            return Err("substep duration underflows");
        }
        Ok(())
    }
}
