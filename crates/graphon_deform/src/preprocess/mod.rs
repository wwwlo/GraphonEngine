//! Based on tinyNeDO mesh.js, Copyright 2026 wrong-nebula, Apache-2.0.
//! Modified: Rust import preprocessing and validation.
pub mod cache;
mod cloth;
mod graph;
mod tet;
pub use cloth::{build_cloth, build_cloth_with_uvs};
pub use graph::{ClusterGraph, Csr};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
pub use tet::{build_tets, build_tets_with_materials};

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq)]
pub struct MeshOptions {
    pub density: f64,
    pub bending: f64,
    pub layer: f32,
    pub cluster_size: usize,
    pub weld_exact: bool,
    pub young: f64,
    pub poisson: f64,
}
impl Default for MeshOptions {
    fn default() -> Self {
        Self {
            density: 0.28,
            bending: 1.2e-4,
            layer: 0.,
            cluster_size: 16,
            weld_exact: false,
            young: 5000.,
            poisson: 0.36,
        }
    }
}
impl MeshOptions {
    pub fn tet_default() -> Self {
        Self {
            density: 900.,
            layer: 10.,
            ..Self::default()
        }
    }
    fn validate(self) -> Result<(), &'static str> {
        if !self.density.is_finite()
            || self.density <= 0.
            || !self.bending.is_finite()
            || self.bending < 0.
            || !self.layer.is_finite()
            || self.cluster_size == 0
            || !self.young.is_finite()
            || self.young <= 0.
            || !self.poisson.is_finite()
            || self.poisson <= -1.
            || self.poisson >= 0.5
        {
            return Err("invalid mesh options");
        }
        Ok(())
    }
}
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct PreparedMesh {
    pub positions: Vec<[f32; 4]>,
    pub rest_pos: Vec<[f32; 4]>,
    pub pinned: Vec<f32>,
    pub faces: Vec<[u32; 4]>,
    pub face_dm_inv: Vec<[f32; 4]>,
    pub face_area: Vec<f32>,
    /// Per-face local fiber directions: warp.xy, weft.zw.
    #[serde(default)]
    pub face_fiber: Vec<[f32; 4]>,
    pub hinges: Vec<[u32; 4]>,
    pub hinge_weight: Vec<f32>,
    pub edges: Vec<[u32; 2]>,
    pub tets: Vec<[u32; 4]>,
    pub tet_dm_inv: Vec<[[f32; 4]; 3]>,
    pub tet_mat: Vec<[f32; 4]>,
    /// [min determinant, barrier stiffness multiplier, max stress, reserved].
    /// Zeroed for the original tinyNeDO path; SoftBodyComponent enables it.
    #[serde(default)]
    pub tet_inversion: [f32; 4],
    #[serde(default)]
    pub rod_segs: Vec<[u32; 2]>,
    #[serde(default)]
    pub rod_seg_meta: Vec<[f32; 4]>,
    #[serde(default)]
    pub rod_bends: Vec<[u32; 4]>,
    #[serde(default)]
    pub rod_bend_meta: Vec<[f32; 4]>,
    #[serde(default)]
    pub rod_bend_rest: Vec<[f32; 4]>,
    #[serde(default)]
    pub rod_twist_links: Vec<[u32; 2]>,
    #[serde(default)]
    pub rod_twist_meta: Vec<[f32; 4]>,
    #[serde(default)]
    pub rod_rest_director: Vec<[f32; 4]>,
    #[serde(default)]
    pub rod_director: Vec<[f32; 4]>,
    #[serde(default)]
    pub rod_root_director: Vec<[f32; 4]>,
    #[serde(default)]
    pub rod_ribbon_nodes: Vec<[u32; 4]>,
    /// Output node index for each prepared ribbon node. Identity for ordinary
    /// RodComponent preparation; Editor Play may remap back to source vertex
    /// identity after directed-chain preprocessing.
    #[serde(default)]
    pub rod_ribbon_output: Vec<u32>,
    #[serde(default)]
    pub rod_ribbon_u: Vec<f32>,
    #[serde(default)]
    pub rod_angular_damping: f32,
    pub fine: Csr,
    pub coarse: ClusterGraph,
    pub super_graph: ClusterGraph,
    pub rest_excl_r2: f64,
    pub avg_edge: Option<f64>,
    pub render_to_physics: Vec<u32>,
    pub dropped_elements: usize,
}
fn delta(a: [f32; 3], b: [f32; 3]) -> [f64; 3] {
    std::array::from_fn(|i| a[i] as f64 - b[i] as f64)
}
fn dot(a: [f64; 3], b: [f64; 3]) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}
fn norm(a: [f64; 3]) -> f64 {
    dot(a, a).sqrt()
}
fn cross(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}
fn input(
    raw: &[[f32; 3]],
    pins: &[bool],
    opts: MeshOptions,
) -> Result<(Vec<[f32; 3]>, PreparedMesh), &'static str> {
    opts.validate()?;
    if raw.is_empty()
        || raw.len() > u32::MAX as usize
        || (!pins.is_empty() && pins.len() != raw.len())
        || raw.iter().flatten().any(|x| !x.is_finite())
    {
        return Err("invalid vertex data");
    }
    let mut pos = Vec::new();
    let mut out = PreparedMesh::default();
    let mut map = BTreeMap::new();
    for (i, p) in raw.iter().enumerate() {
        let key = p.map(|x| if x == 0. { 0 } else { x.to_bits() });
        let id = if opts.weld_exact {
            map.get(&key).copied()
        } else {
            None
        };
        let id = id.unwrap_or_else(|| {
            let id = pos.len() as u32;
            pos.push(*p);
            out.pinned.push(0.);
            if opts.weld_exact {
                map.insert(key, id);
            }
            id
        });
        if pins.get(i).copied().unwrap_or(false) {
            out.pinned[id as usize] = 1.;
        }
        out.render_to_physics.push(id);
    }
    out.rest_pos = pos.iter().map(|p| [p[0], p[1], p[2], opts.layer]).collect();
    out.positions = pos.iter().map(|p| [p[0], p[1], p[2], 0.]).collect();
    Ok((pos, out))
}
fn remap<const N: usize>(e: [u32; N], map: &[u32]) -> Result<[u32; N], &'static str> {
    let mut r = [0; N];
    for (i, v) in e.iter().enumerate() {
        r[i] = *map.get(*v as usize).ok_or("index out of range")?;
    }
    Ok(r)
}
fn repeated<const N: usize>(e: [u32; N]) -> bool {
    (0..N).any(|i| e[..i].contains(&e[i]))
}
fn finish(
    out: &mut PreparedMesh,
    adj: Vec<BTreeSet<u32>>,
    size: usize,
) -> Result<(), &'static str> {
    // Triangle-only anisotropy data is optional for non-cloth producers
    // (tet boundary surfaces/legacy fixtures). Supply the isotropic local
    // basis so all GPU pipelines share one stable ABI.
    if out.face_fiber.is_empty() && !out.faces.is_empty() {
        out.face_fiber = vec![[1.0, 0.0, 0.0, 1.0]; out.faces.len()];
    }
    if out.face_fiber.len() != out.faces.len() {
        return Err("invalid face fiber count");
    }
    out.fine = Csr::from_sets(adj)?;
    out.coarse = ClusterGraph::build(&out.fine, size)?;
    out.super_graph = ClusterGraph::build(&out.coarse.adjacency, size)?;
    if out
        .positions
        .iter()
        .flatten()
        .chain(out.face_dm_inv.iter().flatten())
        .chain(out.face_area.iter())
        .chain(out.face_fiber.iter().flatten())
        .chain(out.hinge_weight.iter())
        .chain(out.tet_dm_inv.iter().flatten().flatten())
        .chain(out.tet_mat.iter().flatten())
        .chain(out.rod_seg_meta.iter().flatten())
        .chain(out.rod_bend_meta.iter().flatten())
        .chain(out.rod_bend_rest.iter().flatten())
        .chain(out.rod_twist_meta.iter().flatten())
        .chain(out.rod_rest_director.iter().flatten())
        .chain(out.rod_director.iter().flatten())
        .chain(out.rod_root_director.iter().flatten())
        .chain(out.rod_ribbon_u.iter())
        .chain(std::iter::once(&out.rod_angular_damping))
        .any(|x| !x.is_finite())
    {
        return Err("physical data overflow");
    }
    Ok(())
}
