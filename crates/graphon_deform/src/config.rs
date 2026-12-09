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
        if !self.fixed_dt.is_finite() || !(0.001..=0.1).contains(&self.fixed_dt) {
            return Err("fixed_dt must be between 1 ms and 100 ms");
        }
        if !(1..=16).contains(&self.substeps) || !(1..=64).contains(&self.iterations) {
            return Err("substeps must be 1..=16 and iterations 1..=64");
        }
        Ok(())
    }
}
