use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct DeformableMaterial {
    pub density: f32,
    pub stretch_stiffness: f32,
    pub bending_stiffness: f32,
    /// Full physical thickness in metres. Cloth uses a half-thickness
    /// collision shell on either side of the surface.
    #[serde(default = "default_thickness")]
    pub thickness: f32,
    pub damping: f32,
    pub friction: f32,
}

fn default_thickness() -> f32 {
    0.001
}

impl Default for DeformableMaterial {
    fn default() -> Self {
        Self {
            density: 1.0,
            stretch_stiffness: 100.0,
            bending_stiffness: 1.0,
            thickness: default_thickness(),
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
            self.thickness,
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

/// Isotropic compressible material used by tetrahedral soft bodies.
///
/// Young's modulus and Poisson's ratio are authoring parameters. The solver
/// consumes the equivalent Lamé coefficients per tetrahedron.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq)]
pub struct NeoHookeanMaterial {
    pub density: f64,
    pub young_modulus: f64,
    pub poisson_ratio: f64,
}

impl Default for NeoHookeanMaterial {
    fn default() -> Self {
        Self {
            density: 900.0,
            young_modulus: 5_000.0,
            poisson_ratio: 0.36,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LameCoefficients {
    pub mu: f64,
    pub lambda: f64,
    pub bulk_modulus: f64,
}

impl NeoHookeanMaterial {
    pub fn validate(self) -> Result<(), &'static str> {
        if !self.density.is_finite() || self.density <= 0.0 {
            return Err("soft body density must be finite and positive");
        }
        if !self.young_modulus.is_finite() || self.young_modulus <= 0.0 {
            return Err("Young's modulus must be finite and positive");
        }
        if !self.poisson_ratio.is_finite()
            || self.poisson_ratio <= -0.999
            || self.poisson_ratio >= 0.4995
        {
            return Err("Poisson's ratio must be in (-0.999, 0.4995)");
        }
        Ok(())
    }

    pub fn lame_coefficients(self) -> Result<LameCoefficients, &'static str> {
        self.validate()?;
        let e = self.young_modulus;
        let nu = self.poisson_ratio;
        let mu = e / (2.0 * (1.0 + nu));
        let lambda = e * nu / ((1.0 + nu) * (1.0 - 2.0 * nu));
        let bulk_modulus = lambda + 2.0 * mu / 3.0;
        if !mu.is_finite()
            || !lambda.is_finite()
            || !bulk_modulus.is_finite()
            || mu <= 0.0
            || bulk_modulus <= 0.0
        {
            return Err("invalid Lamé coefficients");
        }
        Ok(LameCoefficients {
            mu,
            lambda,
            bulk_modulus,
        })
    }
}
