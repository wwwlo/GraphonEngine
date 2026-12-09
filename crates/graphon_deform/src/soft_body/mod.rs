//! Tetrahedral soft bodies using stable Neo-Hookean elasticity.

mod tetrahedral;

pub use tetrahedral::{
    generate_tetrahedral_asset, load_tetrahedral_asset, save_tetrahedral_asset,
    TetrahedralMeshAsset, TetrahedralizeOptions, TriangleSurfaceMesh,
};

use crate::{
    material::NeoHookeanMaterial,
    preprocess::{build_tets, build_tets_with_materials, MeshOptions, PreparedMesh},
    render_mesh::{CageBinding, PreparedRenderMesh, RenderMeshAsset},
};
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq)]
pub struct InversionControl {
    /// Determinant J below which the anti-inversion barrier becomes active.
    /// Set to zero to preserve the original tinyNeDO behavior.
    pub min_determinant: f32,
    /// Dimensionless multiplier applied to max(mu, |lambda|).
    pub stiffness: f32,
    /// Stress cap in solver units. Zero means no explicit cap.
    pub max_stress: f32,
}

impl Default for InversionControl {
    fn default() -> Self {
        Self {
            min_determinant: 0.20,
            stiffness: 8.0,
            max_stress: 1.0e9,
        }
    }
}

impl InversionControl {
    pub fn validate(self) -> Result<(), &'static str> {
        if !self.min_determinant.is_finite()
            || !(0.0..1.0).contains(&self.min_determinant)
            || !self.stiffness.is_finite()
            || self.stiffness < 0.0
            || !self.max_stress.is_finite()
            || self.max_stress < 0.0
        {
            return Err("invalid tetrahedron inversion control");
        }
        Ok(())
    }

    fn gpu_params(self) -> [f32; 4] {
        [
            self.min_determinant,
            self.stiffness,
            self.max_stress,
            0.0,
        ]
    }
}

/// Scene/runtime component data independent of the renderer.
///
/// The tetrahedral asset can carry a material table plus one material id per
/// tetrahedron. If it does not, this component's material is used uniformly.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct SoftBodyComponent {
    pub material: NeoHookeanMaterial,
    pub inversion: InversionControl,
    pub cluster_size: usize,
    pub weld_exact_vertices: bool,
}

impl Default for SoftBodyComponent {
    fn default() -> Self {
        Self {
            material: NeoHookeanMaterial::default(),
            inversion: InversionControl::default(),
            cluster_size: 16,
            weld_exact_vertices: false,
        }
    }
}

impl SoftBodyComponent {
    pub fn validate(&self) -> Result<(), &'static str> {
        self.material.validate()?;
        self.inversion.validate()?;
        if self.cluster_size == 0 {
            return Err("soft body cluster size must be non-zero");
        }
        Ok(())
    }

    pub fn prepare(
        &self,
        asset: &TetrahedralMeshAsset,
        pins: &[bool],
        visual_rest_positions: Option<&[[f32; 3]]>,
    ) -> Result<PreparedSoftBody, String> {
        self.validate().map_err(|error| error.to_owned())?;
        asset.validate()?;

        let mut options = MeshOptions::tet_default();
        options.density = self.material.density;
        options.young = self.material.young_modulus;
        options.poisson = self.material.poisson_ratio;
        options.cluster_size = self.cluster_size;
        options.weld_exact = self.weld_exact_vertices;

        let per_tet = asset.per_tet_materials(self.material)?;
        let mut mesh = if let Some(materials) = per_tet.as_deref() {
            build_tets_with_materials(
                &asset.positions,
                &asset.tetrahedra,
                pins,
                options,
                materials,
            )
        } else {
            build_tets(&asset.positions, &asset.tetrahedra, pins, options)
        }
        .map_err(str::to_owned)?;

        mesh.tet_inversion = self.inversion.gpu_params();
        let mass_properties = MassProperties::from_prepared(&mesh)?;
        let visual_binding = visual_rest_positions
            .map(|render| VisualBinding::bind(render, &mesh))
            .transpose()?;

        Ok(PreparedSoftBody {
            mesh,
            mass_properties,
            visual_binding,
        })
    }
}

#[derive(Clone, Debug)]
pub struct PreparedSoftBody {
    pub mesh: PreparedMesh,
    pub mass_properties: MassProperties,
    pub visual_binding: Option<VisualBinding>,
}

impl PreparedSoftBody {
    /// Convert the volumetric tetrahedral binding into the shared GPU render
    /// reconstruction format. Every render vertex keeps all four tetrahedral
    /// barycentric weights; no surface projection is substituted here.
    pub fn bind_render_mesh(&self, render: &RenderMeshAsset) -> Result<PreparedRenderMesh, String> {
        let binding = self.visual_binding.as_ref()
            .ok_or_else(|| "soft body was prepared without a visual binding".to_owned())?;
        if binding.vertices.len() != render.positions.len() {
            return Err("soft body visual binding vertex count mismatch".into());
        }
        let bindings = binding.vertices.iter().map(|vertex| CageBinding {
            indices: vertex.vertices,
            weights: vertex.weights,
            offset: [0.0; 4],
        }).collect();
        PreparedRenderMesh::from_bindings(
            render.clone(),
            bindings,
            self.mesh.positions.len(),
        )
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MassProperties {
    pub mass: f64,
    pub center_of_mass: [f64; 3],
    /// Inertia tensor around the center of mass. It is computed from the same
    /// lumped nodal masses consumed by the solver, so runtime mass/inertia agree.
    pub inertia: [[f64; 3]; 3],
}

impl MassProperties {
    pub fn from_prepared(mesh: &PreparedMesh) -> Result<Self, String> {
        if mesh.positions.is_empty() {
            return Err("cannot compute mass properties of an empty mesh".into());
        }
        let mut mass = 0.0f64;
        let mut weighted = [0.0f64; 3];
        for p in &mesh.positions {
            let m = f64::from(p[3]);
            if !m.is_finite() || m <= 0.0 {
                return Err("invalid soft body nodal mass".into());
            }
            mass += m;
            for axis in 0..3 {
                weighted[axis] += m * f64::from(p[axis]);
            }
        }
        if !mass.is_finite() || mass <= 0.0 {
            return Err("invalid soft body total mass".into());
        }
        let center_of_mass = weighted.map(|v| v / mass);
        let mut inertia = [[0.0f64; 3]; 3];
        for p in &mesh.positions {
            let m = f64::from(p[3]);
            let x = f64::from(p[0]) - center_of_mass[0];
            let y = f64::from(p[1]) - center_of_mass[1];
            let z = f64::from(p[2]) - center_of_mass[2];
            inertia[0][0] += m * (y * y + z * z);
            inertia[1][1] += m * (x * x + z * z);
            inertia[2][2] += m * (x * x + y * y);
            inertia[0][1] -= m * x * y;
            inertia[0][2] -= m * x * z;
            inertia[1][2] -= m * y * z;
        }
        inertia[1][0] = inertia[0][1];
        inertia[2][0] = inertia[0][2];
        inertia[2][1] = inertia[1][2];
        Ok(Self {
            mass,
            center_of_mass,
            inertia,
        })
    }
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq)]
pub struct VisualVertexBinding {
    pub tet_index: u32,
    pub vertices: [u32; 4],
    pub weights: [f32; 4],
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct VisualBinding {
    pub vertices: Vec<VisualVertexBinding>,
}

impl VisualBinding {
    pub fn bind(render_rest: &[[f32; 3]], mesh: &PreparedMesh) -> Result<Self, String> {
        let physics: Vec<[f32; 3]> = mesh
            .rest_pos
            .iter()
            .map(|p| [p[0], p[1], p[2]])
            .collect();
        let mut vertices = Vec::with_capacity(render_rest.len());
        for (render_index, &point) in render_rest.iter().enumerate() {
            if point.iter().any(|v| !v.is_finite()) {
                return Err(format!("visual vertex {render_index} is non-finite"));
            }
            let mut found = None;
            for (tet_index, &tet) in mesh.tets.iter().enumerate() {
                let p = tet.map(|index| physics[index as usize]);
                if let Some(weights) = tetra_barycentric(point, p) {
                    const EPS: f64 = 2.0e-4;
                    if weights
                        .iter()
                        .all(|w| *w >= -EPS && *w <= 1.0 + EPS)
                    {
                        let mut packed = weights.map(|w| w as f32);
                        let sum: f32 = packed.iter().sum();
                        if sum != 0.0 {
                            for weight in &mut packed {
                                *weight /= sum;
                            }
                        }
                        found = Some(VisualVertexBinding {
                            tet_index: tet_index as u32,
                            vertices: tet,
                            weights: packed,
                        });
                        break;
                    }
                }
            }
            vertices.push(found.ok_or_else(|| {
                format!("visual vertex {render_index} is outside the tetrahedral volume")
            })?);
        }
        Ok(Self { vertices })
    }

    pub fn apply(&self, physics_positions: &[[f32; 3]]) -> Result<Vec<[f32; 3]>, String> {
        let mut out = Vec::with_capacity(self.vertices.len());
        for binding in &self.vertices {
            let mut point = [0.0f32; 3];
            for corner in 0..4 {
                let p = *physics_positions
                    .get(binding.vertices[corner] as usize)
                    .ok_or_else(|| "visual binding references a missing physics vertex".to_owned())?;
                for axis in 0..3 {
                    point[axis] += p[axis] * binding.weights[corner];
                }
            }
            out.push(point);
        }
        Ok(out)
    }
}

fn tetra_barycentric(point: [f32; 3], p: [[f32; 3]; 4]) -> Option<[f64; 4]> {
    let a = sub3(p[1], p[0]);
    let b = sub3(p[2], p[0]);
    let c = sub3(p[3], p[0]);
    let q = sub3(point, p[0]);
    let det = dot3(a, cross3(b, c));
    if det.abs() <= 1.0e-14 {
        return None;
    }
    let w1 = dot3(q, cross3(b, c)) / det;
    let w2 = dot3(a, cross3(q, c)) / det;
    let w3 = dot3(a, cross3(b, q)) / det;
    Some([1.0 - w1 - w2 - w3, w1, w2, w3])
}

fn sub3(a: [f32; 3], b: [f32; 3]) -> [f64; 3] {
    [
        f64::from(a[0]) - f64::from(b[0]),
        f64::from(a[1]) - f64::from(b[1]),
        f64::from(a[2]) - f64::from(b[2]),
    ]
}

fn dot3(a: [f64; 3], b: [f64; 3]) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn cross3(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct NeoHookeanResponse {
    pub energy_density: f64,
    pub determinant: f64,
    pub pk1: [[f64; 3]; 3],
    pub inversion_barrier_active: bool,
}

/// CPU reference for the same stable Neo-Hookean model used by tet_grad.wgsl.
///
/// The volumetric term is written in its algebraically equivalent form
/// lambda/2*(J-1)^2 - mu*(J-1), avoiding a division by lambda.
pub fn stable_neo_hookean_reference(
    f: [[f64; 3]; 3],
    material: NeoHookeanMaterial,
    inversion: InversionControl,
) -> Result<NeoHookeanResponse, String> {
    let lame = material
        .lame_coefficients()
        .map_err(|error| error.to_owned())?;
    inversion.validate().map_err(|error| error.to_owned())?;
    if f.iter().flatten().any(|v| !v.is_finite()) {
        return Err("non-finite deformation gradient".into());
    }
    let j = det3(f);
    let cof = cofactor3(f);
    let frob2: f64 = f.iter().flatten().map(|v| v * v).sum();
    let dm = j - 1.0;
    let mut energy = 0.5 * lame.mu * (frob2 - 3.0)
        + 0.5 * lame.lambda * dm * dm
        - lame.mu * dm;
    let mut volumetric_stress = lame.lambda * dm - lame.mu;
    let mut barrier_active = false;

    if inversion.min_determinant > 0.0
        && j < f64::from(inversion.min_determinant)
        && inversion.stiffness > 0.0
    {
        barrier_active = true;
        let d = f64::from(inversion.min_determinant) - j;
        let k = f64::from(inversion.stiffness) * lame.mu.max(lame.lambda.abs());
        if k > 0.0 {
            let raw = k * d * d;
            let cap = if inversion.max_stress > 0.0 {
                f64::from(inversion.max_stress)
            } else {
                f64::INFINITY
            };
            let stress = raw.min(cap);
            volumetric_stress -= stress;
            if raw <= cap {
                energy += k * d * d * d / 3.0;
            } else {
                let d_cap = (cap / k).sqrt();
                energy += k * d_cap * d_cap * d_cap / 3.0 + cap * (d - d_cap);
            }
        }
    }

    let mut pk1 = [[0.0f64; 3]; 3];
    for row in 0..3 {
        for col in 0..3 {
            pk1[row][col] = lame.mu * f[row][col] + volumetric_stress * cof[row][col];
        }
    }
    Ok(NeoHookeanResponse {
        energy_density: energy,
        determinant: j,
        pk1,
        inversion_barrier_active: barrier_active,
    })
}

fn det3(m: [[f64; 3]; 3]) -> f64 {
    m[0][0] * (m[1][1] * m[2][2] - m[1][2] * m[2][1])
        - m[0][1] * (m[1][0] * m[2][2] - m[1][2] * m[2][0])
        + m[0][2] * (m[1][0] * m[2][1] - m[1][1] * m[2][0])
}

fn cofactor3(m: [[f64; 3]; 3]) -> [[f64; 3]; 3] {
    [
        [
            m[1][1] * m[2][2] - m[1][2] * m[2][1],
            -(m[1][0] * m[2][2] - m[1][2] * m[2][0]),
            m[1][0] * m[2][1] - m[1][1] * m[2][0],
        ],
        [
            -(m[0][1] * m[2][2] - m[0][2] * m[2][1]),
            m[0][0] * m[2][2] - m[0][2] * m[2][0],
            -(m[0][0] * m[2][1] - m[0][1] * m[2][0]),
        ],
        [
            m[0][1] * m[1][2] - m[0][2] * m[1][1],
            -(m[0][0] * m[1][2] - m[0][2] * m[1][0]),
            m[0][0] * m[1][1] - m[0][1] * m[1][0],
        ],
    ]
}
