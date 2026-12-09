use crate::DeformableSolverConfig;

pub fn substep_dt(config: &DeformableSolverConfig) -> Result<f32, &'static str> {
    config.validate()?;
    Ok(config.fixed_dt / config.substeps as f32)
}
