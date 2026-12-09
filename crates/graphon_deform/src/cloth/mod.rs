//! GPU cloth authoring and preparation.
//!
//! The component owns Stage 11 user-facing parameters. Topology/mass preprocessing
//! stays CPU-side; simulation state and all deformation remain GPU-resident.
use serde::{Deserialize, Serialize};

use crate::{
    material::DeformableMaterial,
    mesh::DeformableMesh,
    preprocess::{build_cloth_with_uvs, MeshOptions, PreparedMesh},
    solver::step_params::StepOptions,
    topology::DeformableTopology,
    DeformableBackend, DeformableSolverConfig,
};

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct ClothComponent {
    /// Surface mass density in kg/m^2.
    pub density: f32,
    /// In-plane stretch/compression stiffness.
    pub stretch_stiffness: f32,
    /// Discrete hinge bending stiffness used while preprocessing.
    pub bending_stiffness: f32,
    pub damping: f32,
    pub friction: f32,
    /// Full cloth thickness. Contacts use a half-thickness shell per side.
    pub thickness: f32,
    pub gravity: f32,
    pub wind_drag: f32,
    pub wind_lift: f32,
    /// Warp/weft multipliers. 1/1 is isotropic.
    pub warp_scale: f32,
    pub weft_scale: f32,
    pub self_collision: bool,
    pub substeps: u32,
    pub iterations: u32,
    pub cluster_size: usize,
    pub weld_exact_vertices: bool,
}

impl Default for ClothComponent {
    fn default() -> Self {
        Self {
            density: 0.28,
            stretch_stiffness: 100.0,
            bending_stiffness: 1.0,
            damping: 0.02,
            friction: 0.5,
            thickness: 0.01,
            gravity: 9.81,
            wind_drag: 0.0,
            wind_lift: 0.35,
            warp_scale: 1.0,
            weft_scale: 1.0,
            self_collision: true,
            substeps: 2,
            iterations: 3,
            cluster_size: 16,
            weld_exact_vertices: false,
        }
    }
}

impl ClothComponent {
    pub fn validate(self) -> Result<(), &'static str> {
        if !self.density.is_finite()
            || self.density <= 0.0
            || [
                self.stretch_stiffness,
                self.bending_stiffness,
                self.damping,
                self.friction,
                self.thickness,
                self.gravity,
                self.wind_drag,
                self.wind_lift,
            ]
            .iter()
            .any(|&v| !v.is_finite() || v < 0.0)
            || !self.warp_scale.is_finite()
            || !self.weft_scale.is_finite()
            || self.warp_scale <= 0.0
            || self.weft_scale <= 0.0
            || self.substeps == 0
            || self.substeps > 16
            || self.iterations == 0
            || self.iterations > 64
            || self.cluster_size == 0
        {
            return Err("invalid cloth component");
        }
        Ok(())
    }

    /// Apply a resolved .gdfm/inline material to the component while retaining
    /// solver controls such as wind, anisotropy and substep configuration.
    pub fn with_material(mut self, material: DeformableMaterial) -> Self {
        self.density = material.density;
        self.stretch_stiffness = material.stretch_stiffness;
        self.bending_stiffness = material.bending_stiffness;
        self.damping = material.damping;
        self.friction = material.friction;
        self.thickness = material.thickness;
        self
    }

    /// Prepare an arbitrary triangle simulation mesh. UVs are optional; when
    /// provided they orient the per-face warp/weft fiber basis.
    pub fn prepare(
        self,
        mesh: &DeformableMesh,
        pins: &[bool],
        uvs: Option<&[[f32; 2]]>,
    ) -> Result<PreparedMesh, String> {
        self.validate().map_err(str::to_owned)?;
        let DeformableTopology::Triangles(triangles) = &mesh.topology else {
            return Err("cloth requires triangle topology".into());
        };
        let options = MeshOptions {
            density: f64::from(self.density),
            bending: f64::from(self.bending_stiffness),
            cluster_size: self.cluster_size,
            weld_exact: self.weld_exact_vertices,
            ..MeshOptions::default()
        };
        build_cloth_with_uvs(&mesh.rest_positions, triangles, pins, uvs, options)
            .map_err(str::to_owned)
    }

    pub fn solver_config(self, fixed_dt: f32) -> Result<DeformableSolverConfig, &'static str> {
        self.validate()?;
        let config = DeformableSolverConfig {
            fixed_dt,
            substeps: self.substeps,
            iterations: self.iterations,
            backend: DeformableBackend::Gpu,
        };
        config.validate()?;
        Ok(config)
    }

    /// Map Stage 11 material controls to the shared tinyNeDO step ABI.
    pub fn configure_step(self, options: &mut StepOptions, wind: [f64; 3]) {
        options.gravity = f64::from(self.gravity);
        options.damping = f64::from(self.damping);
        options.mu = f64::from(self.stretch_stiffness);
        options.ka = f64::from(self.stretch_stiffness);
        options.friction = f64::from(self.friction);
        let shell = (f64::from(self.thickness) * 0.5).max(1.0e-5);
        options.contact_radius = shell;
        options.query_radius = options.query_radius.max(shell * 3.0);
        options.wind = wind;
        options.wind_drag = f64::from(self.wind_drag);
        options.wind_lift = f64::from(self.wind_lift);
        options.warp_scale = f64::from(self.warp_scale);
        options.weft_scale = f64::from(self.weft_scale);
        options.enable_vt = self.self_collision;
        options.enable_ee = self.self_collision;
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ClothPreset {
    Silk,
    Linen,
    Denim,
    Rubber,
    Leather,
    Canvas,
}

impl ClothPreset {
    pub const ALL: [Self; 6] = [
        Self::Silk,
        Self::Linen,
        Self::Denim,
        Self::Rubber,
        Self::Leather,
        Self::Canvas,
    ];

    pub fn material(self) -> DeformableMaterial {
        let (density, thickness, stretch_stiffness, bending_stiffness) = match self {
            Self::Silk => (0.08, 0.0004, 12.0, 0.00002),
            Self::Linen => (0.28, 0.0010, 30.0, 0.00012),
            Self::Denim => (0.42, 0.0018, 75.0, 0.0008),
            Self::Rubber => (0.90, 0.0030, 15.0, 0.001),
            Self::Leather => (0.75, 0.0025, 100.0, 0.004),
            Self::Canvas => (0.55, 0.0020, 90.0, 0.002),
        };
        DeformableMaterial {
            density,
            thickness,
            stretch_stiffness,
            bending_stiffness,
            damping: 0.02,
            friction: 0.5,
        }
    }

    pub fn component(self) -> ClothComponent {
        ClothComponent::default().with_material(self.material())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::topology::DeformableTopology;

    #[test]
    fn presets_match_stage11_table() {
        let expected = [
            (0.08, 0.0004, 12.0, 0.00002),
            (0.28, 0.0010, 30.0, 0.00012),
            (0.42, 0.0018, 75.0, 0.0008),
            (0.90, 0.0030, 15.0, 0.001),
            (0.75, 0.0025, 100.0, 0.004),
            (0.55, 0.0020, 90.0, 0.002),
        ];
        for (preset, expected) in ClothPreset::ALL.into_iter().zip(expected) {
            let material = preset.material();
            assert_eq!(
                (
                    material.density,
                    material.thickness,
                    material.stretch_stiffness,
                    material.bending_stiffness
                ),
                expected
            );
            material.validate().unwrap();
        }
    }

    #[test]
    fn prepares_pins_uv_fibers_and_step_controls() {
        let mesh = DeformableMesh {
            rest_positions: vec![[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]],
            topology: DeformableTopology::Triangles(vec![[0, 1, 2]]),
        };
        let component = ClothPreset::Linen.component();
        let prepared = component
            .prepare(
                &mesh,
                &[true, false, false],
                Some(&[[0.0, 0.0], [0.0, 1.0], [1.0, 0.0]]),
            )
            .unwrap();
        assert_eq!(prepared.pinned, vec![1.0, 0.0, 0.0]);
        assert_eq!(prepared.face_fiber.len(), 1);
        assert!(prepared.face_fiber[0][1].abs() > 0.99);

        let mut step = StepOptions::default();
        let configured = ClothComponent {
            wind_drag: 0.7,
            wind_lift: 0.2,
            warp_scale: 1.5,
            weft_scale: 0.75,
            ..component
        };
        configured.configure_step(&mut step, [2.0, 0.0, 1.0]);
        assert_eq!(step.wind, [2.0, 0.0, 1.0]);
        assert!((step.wind_drag - 0.7).abs() < 1e-6);
        assert!((step.wind_lift - 0.2).abs() < 1e-6);
        assert!((step.warp_scale - 1.5).abs() < 1e-6);
        assert!((step.weft_scale - 0.75).abs() < 1e-6);
        assert!(step.enable_ee);
    }
}
