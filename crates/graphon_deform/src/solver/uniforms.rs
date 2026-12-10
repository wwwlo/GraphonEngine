// Based on tinyNeDO, Copyright 2026 wrong-nebula, Apache-2.0.
// Modified for GraphonEngine: typed Rust ABI / extracted WGSL declarations.
// See vendor/tinynedo/LICENSE and NOTICE; upstream d191873e9884e951caafde9fc64914d63d9a00c0.
use bytemuck::{Pod, Zeroable};

#[repr(C, align(16))]
#[derive(Clone, Copy, Debug, Default, PartialEq, Pod, Zeroable)]
pub struct SimParams {
    pub num_verts: u32,
    pub num_faces: u32,
    pub num_hinges: u32,
    pub num_edges: u32,
    pub dt: f32,
    pub gravity: f32,
    pub damping: f32,
    pub mu: f32,
    pub bulk: f32,
    pub stretch_slope: f32,
    pub contact_r: f32,
    pub contact_k: f32,
    pub friction: f32,
    pub friction_eps: f32,
    pub query_radius: f32,
    pub curv_thresh: f32,
    pub pull_target: [f32; 4],
    pub pull_vertex: u32,
    pub max_vt_pairs: u32,
    pub rest_excl_r2: f32,
    pub hash_table_mask: u32,
    pub sphere_pos: [f32; 4],
    pub sphere_vel: [f32; 4],
    pub box_pos: [f32; 4],
    pub box_half: [f32; 4],
    pub box_rot0: [f32; 4],
    pub box_rot1: [f32; 4],
    pub box_rot2: [f32; 4],
    pub ee_params: [u32; 4],
    pub wind_vec: [f32; 4],
    pub aniso_params: [f32; 4],
}

#[repr(C, align(16))]
#[derive(Clone, Copy, Debug, Default, PartialEq, Pod, Zeroable)]
pub struct Capsule {
    pub p0_r: [f32; 4],
    pub p1_pad: [f32; 4],
    pub vel: [f32; 4],
    /// World-space angular velocity, radians per second.
    pub angular: [f32; 4],
}

#[repr(C, align(16))]
#[derive(Clone, Copy, Debug, Default, PartialEq, Pod, Zeroable)]
pub struct CapsuleSet {
    pub count: u32,
    pub _p0: u32,
    pub _p1: u32,
    pub _p2: u32,
    pub caps: [Capsule; 32],
}

#[repr(C, align(16))]
#[derive(Clone, Copy, Debug, Default, PartialEq, Pod, Zeroable)]
pub struct DatParams {
    pub num_verts: u32,
    pub num_faces: u32,
    pub dt: f32,
    pub gamma: f32,
    pub safe_radius: f32,
    pub sphere_r: f32,
    pub floor_y: f32,
    pub num_capsules: u32,
    pub sphere_pos: [f32; 4],
    pub box_pos: [f32; 4],
    pub box_half: [f32; 4],
    pub box_rot0: [f32; 4],
    pub box_rot1: [f32; 4],
    pub box_rot2: [f32; 4],
}

#[repr(C, align(16))]
#[derive(Clone, Copy, Debug, Default, PartialEq, Pod, Zeroable)]
pub struct TetParams {
    pub num_tets: u32,
    pub inversion_min_j: f32,
    pub inversion_stiffness: f32,
    pub inversion_max_stress: f32,
}

#[repr(C, align(16))]
#[derive(Clone, Copy, Debug, Default, PartialEq, Pod, Zeroable)]
pub struct RodParams {
    pub num_segs: u32,
    pub num_bends: u32,
    pub dt: f32,
    pub angular_damping: f32,
    pub wind_drag: [f32; 4],
}

#[repr(C, align(16))]
#[derive(Clone, Copy, Debug, Default, PartialEq, Pod, Zeroable)]
pub struct RibbonParams {
    pub num_nodes: u32,
    pub _p0: u32,
    pub _p1: u32,
    pub _p2: u32,
    pub cam_pos_width: [f32; 4],
}

#[repr(C, align(16))]
#[derive(Clone, Copy, Debug, Default, PartialEq, Pod, Zeroable)]
pub struct TearParams {
    pub num_faces: u32,
    pub num_hinges: u32,
    pub num_edges: u32,
    pub mode: u32,
    pub enable_tear: u32,
    pub enable_plastic: u32,
    pub max_events: u32,
    pub _p0: u32,
    pub yield_thresh: f32,
    pub yield_rate: f32,
    pub tear_thresh: f32,
    pub min_dm_scale: f32,
    pub weakening_start: f32,
    pub weakening_rate: f32,
    pub min_strength: f32,
    pub dt: f32,
}

#[repr(C, align(16))]
#[derive(Clone, Copy, Debug, Default, PartialEq, Pod, Zeroable)]
pub struct UpsampleParams {
    pub num_fine_verts: u32,
    pub num_splats: u32,
    pub _pad0: u32,
    pub _pad1: u32,
}

#[repr(C, align(16))]
#[derive(Clone, Copy, Debug, Default, PartialEq, Pod, Zeroable)]
pub struct NormParams {
    pub num_verts: u32,
    pub num_faces: u32,
    pub _pad0: u32,
    pub _pad1: u32,
}

#[repr(C, align(16))]
#[derive(Clone, Copy, Debug, Default, PartialEq, Pod, Zeroable)]
pub struct NedoUniforms {
    pub num_verts: u32,
    pub num_reduce_parts: u32,
    pub num_clusters: u32,
    pub _pad0: u32,
}

#[repr(C, align(16))]
#[derive(Clone, Copy, Debug, Default, PartialEq, Pod, Zeroable)]
pub struct SuperParams {
    pub num_clusters: u32,
    pub num_supers: u32,
    pub is_f16: u32,
    pub _pad0: u32,
}

#[repr(C, align(16))]
#[derive(Clone, Copy, Debug, Default, PartialEq, Pod, Zeroable)]
pub struct IndParams {
    pub max_vt: u32,
    pub max_ee: u32,
    pub _p0: u32,
    pub _p1: u32,
}

/// Upstream compatibility ABI only. Scene collisions use the dynamically sized
/// collider storage in crate::collision and are not constrained by this value.
pub const LEGACY_CAPSULE_SET_CAPACITY: usize = 32;
pub const HASH_TABLE_SIZE: u32 = 16384;
pub const MAX_VT_PAIRS: u32 = 65536;
pub const MAX_EE_PAIRS: u32 = 65536;

impl CapsuleSet {
    pub fn from_capsules(capsules: &[Capsule]) -> Self {
        let count = capsules.len().min(LEGACY_CAPSULE_SET_CAPACITY);
        let mut result = Self {
            count: count as u32,
            ..Self::default()
        };
        result.caps[..count].copy_from_slice(&capsules[..count]);
        result
    }
}
impl NedoUniforms {
    pub fn new(num_verts: u32, num_clusters: u32) -> Self {
        Self {
            num_verts,
            num_reduce_parts: num_verts.div_ceil(64),
            num_clusters,
            _pad0: 0,
        }
    }
}
