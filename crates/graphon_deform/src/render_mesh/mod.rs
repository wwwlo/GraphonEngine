//! Low-resolution simulation cage -> high-resolution render mesh mapping.
//!
//! The Neural Solver only owns PreparedMesh. PreparedRenderMesh is a
//! presentation-side attachment reconstructed after physics, so visual vertex
//! count never enters the neural/multigrid dispatch dimensions.

pub mod fracture;

use crate::preprocess::PreparedMesh;
use bytemuck::{Pod, Zeroable};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[repr(C, align(16))]
#[derive(Clone, Copy, Debug, Default, PartialEq, Pod, Zeroable, Serialize, Deserialize)]
pub struct CageBinding {
    pub indices: [u32; 4],
    pub weights: [f32; 4],
    /// Local frame rest offset: tangent, bitangent, normal, reserved.
    pub offset: [f32; 4],
}

impl CageBinding {
    pub fn evaluate(&self, cage_positions: &[[f32; 3]]) -> Result<[f32; 3], &'static str> {
        if self.indices.iter().any(|&index| index as usize >= cage_positions.len()) {
            return Err("cage binding index out of range");
        }
        let p = self.indices.map(|index| cage_positions[index as usize]);
        let mut base = [0.0f32; 3];
        for corner in 0..4 {
            for axis in 0..3 {
                base[axis] += self.weights[corner] * p[corner][axis];
            }
        }
        if self.offset[..3].iter().all(|value| value.abs() <= 1.0e-12) {
            return Ok(base);
        }
        let frame = surface_frame(p[0], p[1], p[2])?;
        Ok([
            base[0]
                + self.offset[0] * frame.tangent[0]
                + self.offset[1] * frame.bitangent[0]
                + self.offset[2] * frame.normal[0],
            base[1]
                + self.offset[0] * frame.tangent[1]
                + self.offset[1] * frame.bitangent[1]
                + self.offset[2] * frame.normal[1],
            base[2]
                + self.offset[0] * frame.tangent[2]
                + self.offset[1] * frame.bitangent[2]
                + self.offset[2] * frame.normal[2],
        ])
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct RenderMeshAsset {
    pub positions: Vec<[f32; 3]>,
    pub triangles: Vec<[u32; 3]>,
    /// Optional per-vertex UVs. Empty means a zero UV stream.
    #[serde(default)]
    pub uvs: Vec<[f32; 2]>,
}

impl RenderMeshAsset {
    pub fn validate(&self) -> Result<(), &'static str> {
        if self.positions.is_empty() || self.positions.len() > u32::MAX as usize {
            return Err("invalid render mesh vertex count");
        }
        if self.triangles.is_empty() || self.triangles.len() > u32::MAX as usize {
            return Err("invalid render mesh triangle count");
        }
        if !self.uvs.is_empty() && self.uvs.len() != self.positions.len() {
            return Err("render mesh UV count mismatch");
        }
        if self.positions.iter().flatten().any(|value| !value.is_finite())
            || self.uvs.iter().flatten().any(|value| !value.is_finite())
        {
            return Err("non-finite render mesh data");
        }
        for &triangle in &self.triangles {
            if triangle[0] == triangle[1]
                || triangle[1] == triangle[2]
                || triangle[2] == triangle[0]
                || triangle
                    .iter()
                    .any(|&index| index as usize >= self.positions.len())
            {
                return Err("invalid render mesh triangle");
            }
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq)]
pub struct SimulationCageComponent {
    /// Zero disables distance rejection. Otherwise an imported render vertex
    /// farther than this from the cage surface is rejected.
    pub max_binding_distance: f32,
    /// Dot(normal0, normal1) threshold for the Loop-style smooth edge stencil.
    pub subdivision_smooth_cosine: f32,
}

impl Default for SimulationCageComponent {
    fn default() -> Self {
        Self {
            max_binding_distance: 0.0,
            subdivision_smooth_cosine: 0.72,
        }
    }
}

impl SimulationCageComponent {
    pub fn validate(self) -> Result<(), &'static str> {
        if !self.max_binding_distance.is_finite()
            || self.max_binding_distance < 0.0
            || !self.subdivision_smooth_cosine.is_finite()
            || !(-1.0..=1.0).contains(&self.subdivision_smooth_cosine)
        {
            return Err("invalid simulation cage component");
        }
        Ok(())
    }

    pub fn bind(
        self,
        cage: &PreparedMesh,
        render: &RenderMeshAsset,
    ) -> Result<PreparedRenderMesh, String> {
        self.validate().map_err(|error| error.to_owned())?;
        render.validate().map_err(|error| error.to_owned())?;
        validate_cage_surface(cage)?;

        let rest: Vec<[f32; 3]> = cage
            .rest_pos
            .iter()
            .map(|p| [p[0], p[1], p[2]])
            .collect();
        let mut bindings = Vec::with_capacity(render.positions.len());

        for (render_index, &point) in render.positions.iter().enumerate() {
            let mut best: Option<(f64, usize, [f64; 3], [f32; 3])> = None;
            for (face_index, face) in cage.faces.iter().copied().enumerate() {
                if face[3] != 0 {
                    continue;
                }
                let tri = [
                    rest[face[0] as usize],
                    rest[face[1] as usize],
                    rest[face[2] as usize],
                ];
                let Some((closest, bary)) = closest_point_triangle(point, tri) else {
                    continue;
                };
                let delta = sub(point, closest);
                let distance2 = dot(delta, delta);
                if best
                    .as_ref()
                    .is_none_or(|(best_distance, best_face, _, _)| {
                        distance2 < *best_distance
                            || (distance2 == *best_distance && face_index < *best_face)
                    })
                {
                    best = Some((distance2, face_index, bary, closest));
                }
            }

            let (distance2, face_index, bary, closest) = best
                .ok_or_else(|| format!("render vertex {} has no cage surface", render_index))?;
            if self.max_binding_distance > 0.0
                && distance2.sqrt() > f64::from(self.max_binding_distance)
            {
                return Err(format!(
                    "render vertex {} is farther than max_binding_distance",
                    render_index
                ));
            }

            let face = cage.faces[face_index];
            let p = [
                rest[face[0] as usize],
                rest[face[1] as usize],
                rest[face[2] as usize],
            ];
            let frame = surface_frame(p[0], p[1], p[2])
                .map_err(|error| format!("cage face {}: {}", face_index, error))?;
            let residual = sub(point, closest);
            bindings.push(CageBinding {
                indices: [face[0], face[1], face[2], face[2]],
                weights: [bary[0] as f32, bary[1] as f32, bary[2] as f32, 0.0],
                offset: [
                    dot3f(residual, frame.tangent),
                    dot3f(residual, frame.bitangent),
                    dot3f(residual, frame.normal),
                    0.0,
                ],
            });
        }

        PreparedRenderMesh::new(render.clone(), bindings, cage.positions.len())
    }

    /// One upstream-style 4x subdivision step over the simulation surface.
    pub fn subdivide_once(
        self,
        cage: &PreparedMesh,
        cage_uvs: Option<&[[f32; 2]]>,
    ) -> Result<PreparedRenderMesh, String> {
        self.validate().map_err(|error| error.to_owned())?;
        validate_cage_surface(cage)?;
        if let Some(uvs) = cage_uvs {
            if uvs.len() != cage.positions.len()
                || uvs.iter().flatten().any(|value| !value.is_finite())
            {
                return Err("invalid cage UV stream".into());
            }
        }

        let rest: Vec<[f32; 3]> = cage
            .rest_pos
            .iter()
            .map(|p| [p[0], p[1], p[2]])
            .collect();
        let mut bindings = Vec::with_capacity(cage.positions.len() + cage.edges.len());
        let mut positions = Vec::with_capacity(cage.positions.len() + cage.edges.len());
        let mut uvs = Vec::with_capacity(cage.positions.len() + cage.edges.len());

        for index in 0..cage.positions.len() {
            bindings.push(CageBinding {
                indices: [index as u32; 4],
                weights: [1.0, 0.0, 0.0, 0.0],
                offset: [0.0; 4],
            });
            positions.push(rest[index]);
            uvs.push(cage_uvs.map_or([0.0; 2], |values| values[index]));
        }

        #[derive(Default)]
        struct EdgeInfo {
            opposites: Vec<u32>,
            normals: Vec<[f32; 3]>,
        }
        let mut edges = BTreeMap::<(u32, u32), EdgeInfo>::new();
        for face in cage.faces.iter().copied().filter(|face| face[3] == 0) {
            let p = [
                rest[face[0] as usize],
                rest[face[1] as usize],
                rest[face[2] as usize],
            ];
            let frame = surface_frame(p[0], p[1], p[2])
                .map_err(|error| error.to_owned())?;
            for (a, b, opposite) in [
                (face[0], face[1], face[2]),
                (face[1], face[2], face[0]),
                (face[2], face[0], face[1]),
            ] {
                let info = edges.entry(edge_key(a, b)).or_default();
                info.opposites.push(opposite);
                info.normals.push(frame.normal);
                if info.opposites.len() > 2 {
                    return Err("nonmanifold cage surface edge".into());
                }
            }
        }

        let mut midpoint = BTreeMap::<(u32, u32), u32>::new();
        for ((a, b), info) in &edges {
            let index = u32::try_from(bindings.len())
                .map_err(|_| "render subdivision vertex overflow")?;
            midpoint.insert((*a, *b), index);

            let smooth = info.opposites.len() == 2
                && dot3f(info.normals[0], info.normals[1])
                    > self.subdivision_smooth_cosine;
            let binding = if smooth {
                CageBinding {
                    indices: [*a, *b, info.opposites[0], info.opposites[1]],
                    weights: [0.375, 0.375, 0.125, 0.125],
                    offset: [0.0; 4],
                }
            } else {
                CageBinding {
                    indices: [*a, *b, *a, *b],
                    weights: [0.5, 0.5, 0.0, 0.0],
                    offset: [0.0; 4],
                }
            };
            positions.push(binding.evaluate(&rest).map_err(|error| error.to_owned())?);
            bindings.push(binding);

            let ua = cage_uvs.map_or([0.0; 2], |values| values[*a as usize]);
            let ub = cage_uvs.map_or([0.0; 2], |values| values[*b as usize]);
            uvs.push([(ua[0] + ub[0]) * 0.5, (ua[1] + ub[1]) * 0.5]);
        }

        let mut triangles = Vec::with_capacity(cage.faces.len() * 4);
        for face in cage.faces.iter().copied().filter(|face| face[3] == 0) {
            let [a, b, c, _] = face;
            let ab = midpoint[&edge_key(a, b)];
            let bc = midpoint[&edge_key(b, c)];
            let ca = midpoint[&edge_key(c, a)];
            triangles.extend_from_slice(&[
                [a, ab, ca],
                [ab, b, bc],
                [ca, bc, c],
                [ab, bc, ca],
            ]);
        }

        PreparedRenderMesh::new(
            RenderMeshAsset {
                positions,
                triangles,
                uvs,
            },
            bindings,
            cage.positions.len(),
        )
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct PreparedRenderMesh {
    pub rest_positions: Vec<[f32; 4]>,
    pub bindings: Vec<CageBinding>,
    pub faces: Vec<[u32; 4]>,
    pub indices: Vec<u32>,
    pub uvs: Vec<[f32; 2]>,
    pub simulation_vertices: u32,
}

impl PreparedRenderMesh {
    /// Build a render mesh from caller-provided simulation-cage bindings.
    /// Soft bodies use four tetrahedral barycentric weights; surface cages
    /// normally use three weights plus an optional local-frame offset.
    pub fn from_bindings(
        asset: RenderMeshAsset,
        bindings: Vec<CageBinding>,
        simulation_vertices: usize,
    ) -> Result<Self, String> {
        Self::new(asset, bindings, simulation_vertices)
    }

    fn new(
        asset: RenderMeshAsset,
        bindings: Vec<CageBinding>,
        simulation_vertices: usize,
    ) -> Result<Self, String> {
        if bindings.len() != asset.positions.len() {
            return Err("cage binding count mismatch".into());
        }
        let index_count = asset
            .triangles
            .len()
            .checked_mul(3)
            .ok_or("render mesh index count overflow")?;
        if asset.positions.len() > u32::MAX as usize
            || asset.triangles.len() > u32::MAX as usize
            || index_count > u32::MAX as usize
        {
            return Err("render mesh exceeds u32 GPU index space".into());
        }
        if simulation_vertices == 0 || simulation_vertices > u32::MAX as usize {
            return Err("invalid simulation cage vertex count".into());
        }
        if bindings.iter().any(|binding| {
            binding
                .indices
                .iter()
                .any(|&index| index as usize >= simulation_vertices)
                || binding
                    .weights
                    .iter()
                    .chain(binding.offset.iter())
                    .any(|v| !v.is_finite())
                || (binding.weights.iter().sum::<f32>() - 1.0).abs() > 2.0e-4
        }) {
            return Err("invalid cage binding".into());
        }
        let uvs = if asset.uvs.is_empty() {
            vec![[0.0; 2]; asset.positions.len()]
        } else {
            asset.uvs
        };
        let faces: Vec<[u32; 4]> = asset
            .triangles
            .iter()
            .map(|triangle| [triangle[0], triangle[1], triangle[2], 0])
            .collect();
        let indices = asset.triangles.iter().flatten().copied().collect();
        Ok(Self {
            rest_positions: asset
                .positions
                .into_iter()
                .map(|p| [p[0], p[1], p[2], 1.0])
                .collect(),
            bindings,
            faces,
            indices,
            uvs,
            simulation_vertices: simulation_vertices as u32,
        })
    }

    pub fn validate_for(&self, cage: &PreparedMesh) -> Result<(), &'static str> {
        if self.simulation_vertices as usize != cage.positions.len() {
            return Err("render mesh was prepared for a different simulation cage");
        }
        if self.rest_positions.is_empty()
            || self.bindings.len() != self.rest_positions.len()
            || self.uvs.len() != self.rest_positions.len()
            || self.faces.is_empty()
            || self.indices.len() != self.faces.len() * 3
        {
            return Err("invalid prepared render mesh arrays");
        }
        if self.bindings.iter().any(|binding| {
            binding
                .indices
                .iter()
                .any(|&index| index as usize >= cage.positions.len())
        }) {
            return Err("render cage binding out of range");
        }
        Ok(())
    }

    pub fn vertex_count(&self) -> u32 {
        self.rest_positions.len() as u32
    }

    pub fn face_count(&self) -> u32 {
        self.faces.len() as u32
    }

    pub fn index_count(&self) -> u32 {
        self.indices.len() as u32
    }

    pub fn reconstruct_cpu(
        &self,
        cage_positions: &[[f32; 3]],
    ) -> Result<Vec<[f32; 3]>, &'static str> {
        self.bindings
            .iter()
            .map(|binding| binding.evaluate(cage_positions))
            .collect()
    }
}

#[derive(Clone, Copy)]
struct SurfaceFrame {
    tangent: [f32; 3],
    bitangent: [f32; 3],
    normal: [f32; 3],
}

fn validate_cage_surface(cage: &PreparedMesh) -> Result<(), String> {
    if cage.positions.is_empty() || cage.faces.is_empty() {
        return Err("simulation cage requires a surface".into());
    }
    if cage.rest_pos.len() != cage.positions.len() {
        return Err("simulation cage rest positions mismatch".into());
    }
    for (index, face) in cage.faces.iter().copied().enumerate() {
        if face[..3]
            .iter()
            .any(|&vertex| vertex as usize >= cage.positions.len())
        {
            return Err(format!("simulation cage face {} is out of range", index));
        }
    }
    Ok(())
}

fn surface_frame(a: [f32; 3], b: [f32; 3], c: [f32; 3]) -> Result<SurfaceFrame, &'static str> {
    let e1 = sub(b, a);
    let e2 = sub(c, a);
    let tangent = normalize(e1).ok_or("degenerate cage triangle edge")?;
    let normal = normalize(cross(e1, e2)).ok_or("degenerate cage triangle")?;
    let bitangent = normalize(cross(normal, tangent)).ok_or("degenerate cage frame")?;
    Ok(SurfaceFrame {
        tangent,
        bitangent,
        normal,
    })
}

fn closest_point_triangle(
    point: [f32; 3],
    triangle: [[f32; 3]; 3],
) -> Option<([f32; 3], [f64; 3])> {
    let a = triangle[0].map(f64::from);
    let b = triangle[1].map(f64::from);
    let c = triangle[2].map(f64::from);
    let p = point.map(f64::from);
    let ab = sub64(b, a);
    let ac = sub64(c, a);
    let cr = cross64(ab, ac);
    if dot64(cr, cr) <= 1.0e-24 {
        return None;
    }
    let ap = sub64(p, a);
    let d1 = dot64(ab, ap);
    let d2 = dot64(ac, ap);
    if d1 <= 0.0 && d2 <= 0.0 {
        return Some((triangle[0], [1.0, 0.0, 0.0]));
    }

    let bp = sub64(p, b);
    let d3 = dot64(ab, bp);
    let d4 = dot64(ac, bp);
    if d3 >= 0.0 && d4 <= d3 {
        return Some((triangle[1], [0.0, 1.0, 0.0]));
    }

    let vc = d1 * d4 - d3 * d2;
    if vc <= 0.0 && d1 >= 0.0 && d3 <= 0.0 {
        let v = d1 / (d1 - d3);
        return Some((lerp(triangle[0], triangle[1], v as f32), [1.0 - v, v, 0.0]));
    }

    let cp = sub64(p, c);
    let d5 = dot64(ab, cp);
    let d6 = dot64(ac, cp);
    if d6 >= 0.0 && d5 <= d6 {
        return Some((triangle[2], [0.0, 0.0, 1.0]));
    }

    let vb = d5 * d2 - d1 * d6;
    if vb <= 0.0 && d2 >= 0.0 && d6 <= 0.0 {
        let w = d2 / (d2 - d6);
        return Some((lerp(triangle[0], triangle[2], w as f32), [1.0 - w, 0.0, w]));
    }

    let va = d3 * d6 - d5 * d4;
    if va <= 0.0 && (d4 - d3) >= 0.0 && (d5 - d6) >= 0.0 {
        let w = (d4 - d3) / ((d4 - d3) + (d5 - d6));
        return Some((lerp(triangle[1], triangle[2], w as f32), [0.0, 1.0 - w, w]));
    }

    let denom = va + vb + vc;
    if denom.abs() <= 1.0e-30 {
        return None;
    }
    let inv = 1.0 / denom;
    let v = vb * inv;
    let w = vc * inv;
    let u = 1.0 - v - w;
    Some((
        [
            (u * a[0] + v * b[0] + w * c[0]) as f32,
            (u * a[1] + v * b[1] + w * c[1]) as f32,
            (u * a[2] + v * b[2] + w * c[2]) as f32,
        ],
        [u, v, w],
    ))
}

fn edge_key(a: u32, b: u32) -> (u32, u32) {
    (a.min(b), a.max(b))
}

fn lerp(a: [f32; 3], b: [f32; 3], t: f32) -> [f32; 3] {
    [
        a[0] + (b[0] - a[0]) * t,
        a[1] + (b[1] - a[1]) * t,
        a[2] + (b[2] - a[2]) * t,
    ]
}

fn sub(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

fn dot(a: [f32; 3], b: [f32; 3]) -> f64 {
    f64::from(a[0]) * f64::from(b[0])
        + f64::from(a[1]) * f64::from(b[1])
        + f64::from(a[2]) * f64::from(b[2])
}

fn dot3f(a: [f32; 3], b: [f32; 3]) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn cross(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

fn normalize(v: [f32; 3]) -> Option<[f32; 3]> {
    let len2 = dot3f(v, v);
    if !len2.is_finite() || len2 <= 1.0e-20 {
        return None;
    }
    let inv = len2.sqrt().recip();
    Some([v[0] * inv, v[1] * inv, v[2] * inv])
}

fn sub64(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

fn dot64(a: [f64; 3], b: [f64; 3]) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn cross64(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}
