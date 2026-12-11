//! Simulation Cage: immutable high-resolution render skin bound to the solver's
//! low-resolution triangle or tetrahedral rest mesh.
//!
//! Binding is built once on the CPU. Per-frame upsampling and shading run on the
//! render queue; no render vertices enter the solver or require CPU readback.

use crate::preprocess::PreparedMesh;
use bytemuck::{Pod, Zeroable};

/// 48-byte GPU ABI shared with shaders/cage_upsample.wgsl.
/// offset.w = 0 for a surface triangle (local tangent/bitangent/normal offset);
/// offset.w = 1 for an affine tetrahedral binding.
#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
pub struct CageVertex {
    pub indices: [u32; 4],
    pub weights: [f32; 4],
    pub offset: [f32; 4],
}

#[derive(Clone, Debug)]
pub struct RenderCageMesh {
    pub rest_positions: Vec<[f32; 3]>,
    pub texcoords: Vec<[f32; 2]>,
    /// RGBA vertex paint; empty means opaque white.
    pub colors: Vec<[f32; 4]>,
    pub triangles: Vec<[u32; 3]>,
}

impl RenderCageMesh {
    /// Import an existing GraphonEngine CpuMesh (64-byte vertex_layout).
    /// Keeps original UV seams and vertex paint; indices and vertex count may
    /// differ completely from the low-resolution physics mesh.
    pub fn from_graphon_vertices(
        vertices: &[[f32; 16]],
        indices: &[u32],
    ) -> Result<Self, &'static str> {
        if indices.is_empty() || indices.len() % 3 != 0 {
            return Err("invalid GraphonEngine render indices");
        }
        let mesh = Self {
            rest_positions: vertices.iter().map(|v| [v[0], v[1], v[2]]).collect(),
            texcoords: vertices.iter().map(|v| [v[6], v[7]]).collect(),
            colors: vertices
                .iter()
                .map(|v| [v[12], v[13], v[14], v[15]])
                .collect(),
            triangles: indices
                .chunks_exact(3)
                .map(|t| [t[0], t[1], t[2]])
                .collect(),
        };
        mesh.validate()?;
        Ok(mesh)
    }

    pub fn validate(&self) -> Result<(), &'static str> {
        let n = self.rest_positions.len();
        if n == 0
            || n > u32::MAX as usize
            || self.triangles.is_empty()
            || self.triangles.len() > (u32::MAX / 3) as usize
            || (!self.texcoords.is_empty() && self.texcoords.len() != n)
            || (!self.colors.is_empty() && self.colors.len() != n)
            || self.rest_positions.iter().flatten().any(|v| !v.is_finite())
            || self.texcoords.iter().flatten().any(|v| !v.is_finite())
            || self.colors.iter().flatten().any(|v| !v.is_finite())
        {
            return Err("invalid cage render mesh");
        }
        for tri in &self.triangles {
            if tri.iter().any(|&v| v as usize >= n)
                || tri[0] == tri[1]
                || tri[0] == tri[2]
                || tri[1] == tri[2]
            {
                return Err("invalid cage render triangle");
            }
        }
        Ok(())
    }
}

#[derive(Clone, Debug)]
pub struct SimulationCage {
    pub render: RenderCageMesh,
    pub bindings: Vec<CageVertex>,
    /// CSR: one incident face index for each corner of each render triangle.
    pub face_offsets: Vec<u32>,
    pub incident_faces: Vec<u32>,
    pub solver_vertices: u32,
}

type Vec3 = [f32; 3];
fn sub(a: Vec3, b: Vec3) -> Vec3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}
fn add(a: Vec3, b: Vec3) -> Vec3 {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}
fn mul(a: Vec3, s: f32) -> Vec3 {
    [a[0] * s, a[1] * s, a[2] * s]
}
fn dot(a: Vec3, b: Vec3) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}
fn cross(a: Vec3, b: Vec3) -> Vec3 {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}
fn norm(a: Vec3) -> Vec3 {
    mul(a, dot(a, a).max(1e-30).sqrt().recip())
}

/// Closest point on a nondegenerate triangle (Christer Ericson region tests).
fn closest_barycentric(p: Vec3, a: Vec3, b: Vec3, c: Vec3) -> [f32; 3] {
    let ab = sub(b, a);
    let ac = sub(c, a);
    let ap = sub(p, a);
    let d1 = dot(ab, ap);
    let d2 = dot(ac, ap);
    if d1 <= 0. && d2 <= 0. {
        return [1., 0., 0.];
    }
    let bp = sub(p, b);
    let d3 = dot(ab, bp);
    let d4 = dot(ac, bp);
    if d3 >= 0. && d4 <= d3 {
        return [0., 1., 0.];
    }
    let vc = d1 * d4 - d3 * d2;
    if vc <= 0. && d1 >= 0. && d3 <= 0. {
        let v = d1 / (d1 - d3);
        return [1. - v, v, 0.];
    }
    let cp = sub(p, c);
    let d5 = dot(ab, cp);
    let d6 = dot(ac, cp);
    if d6 >= 0. && d5 <= d6 {
        return [0., 0., 1.];
    }
    let vb = d5 * d2 - d1 * d6;
    if vb <= 0. && d2 >= 0. && d6 <= 0. {
        let w = d2 / (d2 - d6);
        return [1. - w, 0., w];
    }
    let va = d3 * d6 - d5 * d4;
    if va <= 0. && d4 - d3 >= 0. && d5 - d6 >= 0. {
        let w = (d4 - d3) / ((d4 - d3) + (d5 - d6));
        return [0., 1. - w, w];
    }
    let denom = 1. / (va + vb + vc);
    let v = vb * denom;
    let w = vc * denom;
    [1. - v - w, v, w]
}

fn tetra_weights(p: Vec3, a: Vec3, b: Vec3, c: Vec3, d: Vec3) -> Option<[f32; 4]> {
    let e1 = sub(b, a);
    let e2 = sub(c, a);
    let e3 = sub(d, a);
    let v = sub(p, a);
    let det = dot(e1, cross(e2, e3));
    let scale = dot(e1, e1).max(dot(e2, e2)).max(dot(e3, e3)).sqrt();
    if det.abs() <= 1e-12 * scale.powi(3) {
        return None;
    }
    let x = dot(v, cross(e2, e3)) / det;
    let y = dot(e1, cross(v, e3)) / det;
    let z = dot(e1, cross(e2, v)) / det;
    let weights = [1. - x - y - z, x, y, z];
    weights.iter().all(|w| w.is_finite()).then_some(weights)
}

impl SimulationCage {
    /// Build a deterministic barycentric cage from a prepared low-poly solver mesh.
    /// Tetrahedra use affine four-point weights (including exterior points).
    /// Cloth uses closest-triangle weights plus a rotating local rest offset,
    /// preserving separate visual layers and thickness during deformation.
    pub fn build(physics: &PreparedMesh, mut render: RenderCageMesh) -> Result<Self, &'static str> {
        render.validate()?;
        let n = physics.rest_pos.len();
        if n == 0
            || n > u32::MAX as usize
            || physics.positions.len() != n
            || physics.rest_pos.iter().flatten().any(|v| !v.is_finite())
            || (physics.faces.is_empty() && physics.tets.is_empty())
        {
            return Err("invalid simulation cage physics mesh");
        }
        if render.texcoords.is_empty() {
            render
                .texcoords
                .resize(render.rest_positions.len(), [0., 0.]);
        }
        if render.colors.is_empty() {
            render
                .colors
                .resize(render.rest_positions.len(), [1., 1., 1., 1.]);
        }
        let rest: Vec<_> = physics
            .rest_pos
            .iter()
            .map(|p| [p[0], p[1], p[2]])
            .collect();
        let mut bindings = Vec::with_capacity(render.rest_positions.len());
        for &p in &render.rest_positions {
            if !physics.tets.is_empty() {
                let mut best: Option<(f32, CageVertex)> = None;
                for &tet in &physics.tets {
                    if tet.iter().any(|&v| v as usize >= n) {
                        return Err("cage tetra out of range");
                    }
                    if let Some(w) = tetra_weights(
                        p,
                        rest[tet[0] as usize],
                        rest[tet[1] as usize],
                        rest[tet[2] as usize],
                        rest[tet[3] as usize],
                    ) {
                        // Prefer containing tets, then the least exterior extrapolation.
                        let error = w.iter().map(|v| (-v).max(0.)).sum::<f32>();
                        if best.as_ref().is_none_or(|(score, _)| error < *score) {
                            best = Some((
                                error,
                                CageVertex {
                                    indices: tet,
                                    weights: w,
                                    offset: [0., 0., 0., 1.],
                                },
                            ));
                        }
                        if error <= 1e-6 {
                            break;
                        }
                    }
                }
                let (_, binding) = best.ok_or("no nondegenerate cage tetrahedron")?;
                bindings.push(binding);
            } else {
                let mut best: Option<(f32, CageVertex)> = None;
                for &face in &physics.faces {
                    let tri = [face[0], face[1], face[2]];
                    if tri.iter().any(|&v| v as usize >= n) {
                        return Err("cage face out of range");
                    }
                    let (a, b, c) = (
                        rest[tri[0] as usize],
                        rest[tri[1] as usize],
                        rest[tri[2] as usize],
                    );
                    let e1 = sub(b, a);
                    let e2 = sub(c, a);
                    let normal = cross(e1, e2);
                    if dot(normal, normal) <= 1e-20 {
                        continue;
                    }
                    let w = closest_barycentric(p, a, b, c);
                    let base = add(add(mul(a, w[0]), mul(b, w[1])), mul(c, w[2]));
                    let delta = sub(p, base);
                    let score = dot(delta, delta);
                    if best.as_ref().is_none_or(|(dist, _)| score < *dist) {
                        let t = norm(e1);
                        let normal = norm(normal);
                        let bitangent = cross(normal, t);
                        best = Some((
                            score,
                            CageVertex {
                                indices: [tri[0], tri[1], tri[2], tri[0]],
                                weights: [w[0], w[1], w[2], 0.],
                                offset: [
                                    dot(delta, t),
                                    dot(delta, bitangent),
                                    dot(delta, normal),
                                    0.,
                                ],
                            },
                        ));
                    }
                }
                let (_, binding) = best.ok_or("no nondegenerate cage triangle")?;
                bindings.push(binding);
            }
        }
        let vertex_count = render.rest_positions.len();
        let mut face_offsets = vec![0u32; vertex_count + 1];
        for tri in &render.triangles {
            for &v in tri {
                face_offsets[v as usize + 1] = face_offsets[v as usize + 1]
                    .checked_add(1)
                    .ok_or("cage adjacency overflow")?;
            }
        }
        for i in 1..face_offsets.len() {
            face_offsets[i] = face_offsets[i]
                .checked_add(face_offsets[i - 1])
                .ok_or("cage adjacency overflow")?;
        }
        let mut incident_faces = vec![
            0u32;
            render
                .triangles
                .len()
                .checked_mul(3)
                .ok_or("cage adjacency overflow")?
        ];
        let mut cursors = face_offsets.clone();
        for (face_id, tri) in render.triangles.iter().enumerate() {
            for &v in tri {
                let cursor = &mut cursors[v as usize];
                incident_faces[*cursor as usize] = face_id as u32;
                *cursor += 1;
            }
        }
        Ok(Self {
            render,
            bindings,
            face_offsets,
            incident_faces,
            solver_vertices: n as u32,
        })
    }

    pub fn render_vertex_count(&self) -> u32 {
        self.bindings.len() as u32
    }
    pub fn render_triangle_count(&self) -> u32 {
        self.render.triangles.len() as u32
    }
}
