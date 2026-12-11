// Based on tinyNeDO, Copyright 2026 wrong-nebula, Apache-2.0.
// Modified for GraphonEngine: typed Rust ABI / extracted WGSL declarations.
// See vendor/tinynedo/LICENSE and NOTICE; upstream d191873e9884e951caafde9fc64914d63d9a00c0.
use std::num::NonZeroU64;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BindingKind {
    Uniform,
    ReadOnly,
    ReadWrite,
}
#[derive(Clone, Copy, Debug)]
pub struct BindingSpec {
    pub binding: u32,
    pub name: &'static str,
    pub kind: BindingKind,
    pub min_size: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stage {
    BuildIndirect,
    Prepare,
    HashClear,
    HashClearEE,
    HashInsert,
    HashQuery,
    HashInsertEE,
    HashQueryEE,
    VertexGrad,
    ElasticGrad,
    TetElastic,
    RodElastic,
    RodTwistGrad,
    RodOrient,
    RodRibbon,
    TearPlastic,
    TearEdges,
    TearHinges,
    UpsampleRender,
    ClearNormals,
    AccumNormals,
    FinalizeNormals,
    VtContactGrad,
    EeContactGrad,
    NedoReduce,
    NedoEncode,
    NedoRestrict,
    NedoCoarse1,
    NedoCoarse2,
    NedoProlong,
    NedoUpdate,
    NedoFinish,
    DatInit,
    DatVtTrunc,
    DatEeTrunc,
    DatApplyPred,
    DatApply,
    DatCommitScale,
    FinishStep,
    SuperClear,
    SuperRestrict,
    SuperHop1,
    SuperHop2,
    SuperProlong,
}

impl Stage {
    pub const ALL: &'static [Self] = &[
        Self::BuildIndirect,
        Self::Prepare,
        Self::HashClear,
        Self::HashClearEE,
        Self::HashInsert,
        Self::HashQuery,
        Self::HashInsertEE,
        Self::HashQueryEE,
        Self::VertexGrad,
        Self::ElasticGrad,
        Self::TetElastic,
        Self::RodElastic,
        Self::RodTwistGrad,
        Self::RodOrient,
        Self::RodRibbon,
        Self::TearPlastic,
        Self::TearEdges,
        Self::TearHinges,
        Self::UpsampleRender,
        Self::ClearNormals,
        Self::AccumNormals,
        Self::FinalizeNormals,
        Self::VtContactGrad,
        Self::EeContactGrad,
        Self::NedoReduce,
        Self::NedoEncode,
        Self::NedoRestrict,
        Self::NedoCoarse1,
        Self::NedoCoarse2,
        Self::NedoProlong,
        Self::NedoUpdate,
        Self::NedoFinish,
        Self::DatInit,
        Self::DatVtTrunc,
        Self::DatEeTrunc,
        Self::DatApplyPred,
        Self::DatApply,
        Self::DatCommitScale,
        Self::FinishStep,
        Self::SuperClear,
        Self::SuperRestrict,
        Self::SuperHop1,
        Self::SuperHop2,
        Self::SuperProlong,
    ];
}
fn spec(binding: u32, name: &'static str, kind: BindingKind, min_size: u64) -> BindingSpec {
    BindingSpec {
        binding,
        name,
        kind,
        min_size,
    }
}
pub fn stage_groups(stage: Stage, fp16: bool) -> Vec<Vec<BindingSpec>> {
    use BindingKind::*;
    let mut groups = match stage {
        Stage::BuildIndirect => vec![vec![
            spec(0, "ip", Uniform, 16),
            spec(1, "pair_counts", ReadWrite, 8),
            spec(2, "indirect", ReadWrite, 32),
        ]],
        Stage::Prepare => vec![
            vec![spec(0, "sim", Uniform, 256)],
            vec![
                spec(0, "pos_curr", ReadWrite, 16),
                spec(1, "vel_curr", ReadWrite, 16),
                spec(2, "inertial", ReadWrite, 16),
                spec(3, "candidate", ReadWrite, 16),
                spec(5, "pred_disp", ReadWrite, 16),
            ],
            vec![],
            vec![
                spec(0, "cap_set", Uniform, 2064),
                spec(1, "pin_targets", ReadOnly, 16),
                spec(2, "collision_params", Uniform, 16),
                spec(3, "scene_colliders", ReadOnly, 144),
                spec(4, "collision_tris", ReadOnly, 48),
            ],
        ],
        Stage::HashClear => vec![
            vec![spec(0, "sim", Uniform, 256)],
            vec![],
            vec![
                spec(0, "hash_head", ReadWrite, 4),
                spec(3, "pair_counts", ReadWrite, 16),
            ],
        ],
        Stage::HashClearEE => vec![
            vec![spec(0, "sim", Uniform, 256)],
            vec![],
            vec![
                spec(0, "hash_head", ReadWrite, 4),
                spec(3, "pair_counts", ReadWrite, 16),
            ],
        ],
        Stage::HashInsert => vec![
            vec![spec(0, "sim", Uniform, 256), spec(1, "faces", ReadOnly, 16)],
            vec![spec(3, "candidate", ReadWrite, 16)],
            vec![
                spec(0, "hash_head", ReadWrite, 4),
                spec(1, "prim_next", ReadWrite, 4),
            ],
        ],
        Stage::HashQuery => vec![
            vec![
                spec(0, "sim", Uniform, 256),
                spec(1, "faces", ReadOnly, 16),
                spec(7, "rest_pos", ReadOnly, 16),
            ],
            vec![spec(3, "candidate", ReadWrite, 16)],
            vec![
                spec(0, "hash_head", ReadWrite, 4),
                spec(1, "prim_next", ReadWrite, 4),
                spec(2, "vt_pairs", ReadWrite, 8),
                spec(3, "pair_counts", ReadWrite, 16),
            ],
        ],
        Stage::HashInsertEE => vec![
            vec![spec(0, "sim", Uniform, 256), spec(6, "edges", ReadOnly, 8)],
            vec![spec(3, "candidate", ReadWrite, 16)],
            vec![
                spec(0, "hash_head", ReadWrite, 4),
                spec(1, "prim_next", ReadWrite, 4),
            ],
        ],
        Stage::HashQueryEE => vec![
            vec![
                spec(0, "sim", Uniform, 256),
                spec(6, "edges", ReadOnly, 8),
                spec(7, "rest_pos", ReadOnly, 16),
            ],
            vec![spec(3, "candidate", ReadWrite, 16)],
            vec![
                spec(0, "hash_head", ReadWrite, 4),
                spec(1, "prim_next", ReadWrite, 4),
                spec(3, "pair_counts", ReadWrite, 16),
                spec(4, "ee_pairs", ReadWrite, 8),
            ],
        ],
        Stage::VertexGrad => vec![
            vec![
                spec(0, "sim", Uniform, 256),
                spec(7, "rest_pos", ReadOnly, 16),
            ],
            vec![
                spec(0, "pos_curr", ReadWrite, 16),
                spec(1, "vel_curr", ReadWrite, 16),
                spec(2, "inertial", ReadWrite, 16),
                spec(3, "candidate", ReadWrite, 16),
                spec(4, "grad_u32", ReadWrite, 4),
            ],
            vec![],
            vec![
                spec(0, "cap_set", Uniform, 2064),
                spec(1, "pin_targets", ReadOnly, 16),
                spec(2, "collision_params", Uniform, 16),
                spec(3, "scene_colliders", ReadOnly, 144),
                spec(4, "collision_tris", ReadOnly, 48),
            ],
        ],
        Stage::ElasticGrad => vec![
            vec![
                spec(0, "sim", Uniform, 256),
                spec(1, "faces", ReadOnly, 16),
                spec(2, "face_dm_area", ReadOnly, 16),
                spec(3, "face_area", ReadOnly, 4),
                spec(4, "hinges", ReadOnly, 16),
                spec(5, "hinge_weight", ReadOnly, 4),
                spec(8, "face_fiber", ReadOnly, 16),
            ],
            vec![
                spec(1, "vel_curr", ReadWrite, 16),
                spec(3, "candidate", ReadWrite, 16),
                spec(4, "grad_u32", ReadWrite, 4),
            ],
        ],
        Stage::TetElastic => vec![vec![
            spec(0, "tp", Uniform, 16),
            spec(1, "tets", ReadOnly, 16),
            spec(2, "tet_dm_inv", ReadOnly, 16),
            spec(3, "tet_mat", ReadOnly, 16),
            spec(4, "candidate", ReadOnly, 16),
            spec(5, "grad_u32", ReadWrite, 4),
        ]],
        Stage::RodElastic => vec![vec![
            spec(0, "rod_params", Uniform, 32),
            spec(1, "rod_segs", ReadOnly, 8),
            spec(2, "rod_seg_meta", ReadOnly, 16),
            spec(3, "rod_bends", ReadOnly, 16),
            spec(4, "rod_bend_meta", ReadOnly, 16),
            spec(5, "candidate", ReadOnly, 16),
            spec(6, "vel_curr", ReadOnly, 16),
            spec(7, "grad_u32", ReadWrite, 4),
            spec(8, "rod_bend_rest", ReadOnly, 16),
        ]],
        Stage::RodTwistGrad => vec![
            vec![],
            vec![
                spec(0, "rod_params", Uniform, 32),
                spec(1, "rod_segs", ReadOnly, 8),
                spec(2, "rod_twist_links", ReadOnly, 8),
                spec(3, "rod_twist_meta", ReadOnly, 16),
                spec(4, "candidate", ReadOnly, 16),
                spec(5, "rod_director", ReadOnly, 16),
                spec(6, "rod_torque_u32", ReadWrite, 4),
            ],
        ],
        Stage::RodOrient => vec![
            vec![],
            vec![],
            vec![
                spec(0, "rod_params", Uniform, 32),
                spec(1, "rod_segs", ReadOnly, 8),
                spec(2, "rod_seg_meta", ReadOnly, 16),
                spec(3, "candidate", ReadOnly, 16),
                spec(4, "rod_rest_director", ReadOnly, 16),
                spec(5, "rod_root_director", ReadOnly, 16),
                spec(6, "rod_director", ReadWrite, 16),
                spec(7, "rod_torque_u32", ReadWrite, 4),
                spec(8, "pos_curr", ReadOnly, 16),
            ],
        ],
        Stage::RodRibbon => vec![
            vec![],
            vec![],
            vec![],
            vec![
                spec(0, "ribbon_params", Uniform, 32),
                spec(1, "rod_ribbon_nodes", ReadOnly, 16),
                spec(2, "rod_ribbon_u", ReadOnly, 4),
                spec(3, "pos_curr", ReadOnly, 16),
                spec(4, "rod_director", ReadOnly, 16),
                spec(5, "ribbon_pos", ReadWrite, 16),
                spec(6, "ribbon_norm", ReadWrite, 16),
                spec(7, "rod_ribbon_output", ReadOnly, 4),
                spec(8, "ribbon_tangent", ReadWrite, 16),
            ],
        ],
        Stage::TearPlastic => vec![vec![
            spec(0, "tear_params", Uniform, 64),
            spec(1, "pos_curr", ReadOnly, 16),
            spec(2, "faces", ReadWrite, 16),
            spec(3, "face_dm_area", ReadWrite, 16),
            spec(4, "face_area", ReadWrite, 4),
            spec(10, "damage_events", ReadWrite, 16),
        ]],
        Stage::TearEdges => vec![vec![
            spec(0, "tear_params", Uniform, 64),
            spec(1, "pos_curr", ReadOnly, 16),
            spec(6, "hinge_weight", ReadWrite, 4),
            spec(7, "damage_edge_meta", ReadOnly, 16),
            spec(8, "damage_edge_data", ReadWrite, 16),
            spec(9, "damage_edge_aux", ReadWrite, 8),
            spec(10, "damage_events", ReadWrite, 16),
            spec(11, "edges", ReadWrite, 8),
        ]],
        Stage::TearHinges => vec![vec![
            spec(0, "tear_params", Uniform, 64),
            spec(1, "pos_curr", ReadOnly, 16),
            spec(5, "hinges", ReadOnly, 16),
            spec(6, "hinge_weight", ReadWrite, 4),
            spec(10, "damage_events", ReadWrite, 16),
        ]],
        Stage::UpsampleRender => vec![vec![
            spec(0, "upsample_params", Uniform, 16),
            spec(1, "pos_curr", ReadOnly, 16),
            spec(2, "cage_bindings", ReadOnly, 48),
            spec(3, "render_pos", ReadWrite, 16),
            spec(4, "render_normal", ReadWrite, 16),
            spec(5, "render_anim_targets", ReadOnly, 16),
        ]],
        Stage::ClearNormals => vec![vec![
            spec(0, "norm_params", Uniform, 16),
            spec(1, "render_pos", ReadOnly, 16),
            spec(2, "render_faces", ReadOnly, 16),
            spec(3, "render_uv", ReadOnly, 8),
            spec(4, "render_frame_acc", ReadWrite, 4),
            spec(5, "render_normal", ReadWrite, 16),
            spec(6, "render_tangent", ReadWrite, 16),
        ]],
        Stage::AccumNormals => vec![vec![
            spec(0, "norm_params", Uniform, 16),
            spec(1, "render_pos", ReadOnly, 16),
            spec(2, "render_faces", ReadOnly, 16),
            spec(3, "render_uv", ReadOnly, 8),
            spec(4, "render_frame_acc", ReadWrite, 4),
            spec(5, "render_normal", ReadWrite, 16),
            spec(6, "render_tangent", ReadWrite, 16),
        ]],
        Stage::FinalizeNormals => vec![vec![
            spec(0, "norm_params", Uniform, 16),
            spec(1, "render_pos", ReadOnly, 16),
            spec(2, "render_faces", ReadOnly, 16),
            spec(3, "render_uv", ReadOnly, 8),
            spec(4, "render_frame_acc", ReadWrite, 4),
            spec(5, "render_normal", ReadWrite, 16),
            spec(6, "render_tangent", ReadWrite, 16),
        ]],
        Stage::VtContactGrad => vec![
            vec![
                spec(0, "sim", Uniform, 256),
                spec(1, "faces", ReadOnly, 16),
                spec(7, "rest_pos", ReadOnly, 16),
            ],
            vec![
                spec(0, "pos_curr", ReadWrite, 16),
                spec(3, "candidate", ReadWrite, 16),
                spec(4, "grad_u32", ReadWrite, 4),
            ],
            vec![
                spec(2, "vt_pairs", ReadWrite, 8),
                spec(3, "pair_counts", ReadWrite, 16),
            ],
        ],
        Stage::EeContactGrad => vec![
            vec![
                spec(0, "sim", Uniform, 256),
                spec(6, "edges", ReadOnly, 8),
                spec(7, "rest_pos", ReadOnly, 16),
            ],
            vec![
                spec(0, "pos_curr", ReadWrite, 16),
                spec(3, "candidate", ReadWrite, 16),
                spec(4, "grad_u32", ReadWrite, 4),
            ],
            vec![
                spec(3, "pair_counts", ReadWrite, 16),
                spec(4, "ee_pairs", ReadWrite, 8),
            ],
        ],
        Stage::NedoReduce => vec![
            vec![spec(0, "u_nedo", Uniform, 16)],
            vec![
                spec(0, "grad_in", ReadOnly, 16),
                spec(1, "raw_grad", ReadWrite, 16),
            ],
            vec![
                spec(0, "reduce_stats", ReadWrite, 16),
                spec(4, "pool_acc", ReadWrite, 128),
                spec(5, "coarse_acc", ReadWrite, 4),
                spec(8, "super_acc", ReadWrite, 4),
            ],
        ],
        Stage::NedoEncode => vec![
            vec![
                spec(0, "u_nedo", Uniform, 16),
                spec(1, "weights", ReadOnly, 16),
                spec(4, "cluster_id", ReadOnly, 4),
            ],
            vec![
                spec(1, "raw_grad", ReadWrite, 16),
                spec(2, "last_grad", ReadOnly, 16),
                spec(3, "last_update", ReadOnly, 16),
                spec(4, "log_scale", ReadWrite, 16),
            ],
            vec![
                spec(0, "reduce_stats", ReadWrite, 16),
                spec(1, "h0_buf", ReadWrite, 4),
                spec(2, "v_buf", ReadWrite, 4),
                spec(5, "coarse_acc", ReadWrite, 4),
            ],
        ],
        Stage::NedoRestrict => vec![
            vec![
                spec(0, "u_nedo", Uniform, 16),
                spec(4, "cluster_id", ReadOnly, 4),
            ],
            vec![],
            vec![
                spec(2, "v_buf", ReadWrite, 4),
                spec(5, "coarse_acc", ReadWrite, 4),
            ],
        ],
        Stage::NedoCoarse1 => vec![
            vec![
                spec(0, "u_nedo", Uniform, 16),
                spec(1, "weights", ReadOnly, 16),
                spec(5, "cluster_inv_size", ReadOnly, 4),
                spec(6, "coarse_row_ptr", ReadOnly, 4),
                spec(7, "coarse_neighbors", ReadOnly, 4),
                spec(8, "super_id", ReadOnly, 4),
            ],
            vec![],
            vec![
                spec(5, "coarse_acc", ReadWrite, 4),
                spec(6, "coarse_h", ReadWrite, 4),
                spec(8, "super_acc", ReadWrite, 4),
            ],
        ],
        Stage::NedoCoarse2 => vec![
            vec![
                spec(0, "u_nedo", Uniform, 16),
                spec(1, "weights", ReadOnly, 16),
                spec(6, "coarse_row_ptr", ReadOnly, 4),
                spec(7, "coarse_neighbors", ReadOnly, 4),
            ],
            vec![],
            vec![
                spec(6, "coarse_h", ReadWrite, 4),
                spec(7, "coarse_out", ReadWrite, 4),
            ],
        ],
        Stage::NedoProlong => vec![
            vec![
                spec(0, "u_nedo", Uniform, 16),
                spec(4, "cluster_id", ReadOnly, 4),
            ],
            vec![],
            vec![
                spec(1, "h0_buf", ReadWrite, 4),
                spec(7, "coarse_out", ReadWrite, 4),
            ],
        ],
        Stage::NedoUpdate => vec![
            vec![
                spec(0, "u_nedo", Uniform, 16),
                spec(1, "weights", ReadOnly, 16),
                spec(2, "csr_row_ptr", ReadOnly, 4),
                spec(3, "csr_neighbors", ReadOnly, 4),
                spec(4, "cluster_id", ReadOnly, 4),
            ],
            vec![],
            vec![
                spec(1, "h0_buf", ReadWrite, 4),
                spec(2, "v_buf", ReadWrite, 4),
                spec(3, "dir_buf", ReadWrite, 16),
                spec(4, "pool_acc", ReadWrite, 128),
                spec(7, "coarse_out", ReadWrite, 4),
            ],
        ],
        Stage::NedoFinish => vec![
            vec![
                spec(0, "u_nedo", Uniform, 16),
                spec(1, "weights", ReadOnly, 16),
            ],
            vec![
                spec(1, "raw_grad", ReadWrite, 16),
                spec(4, "log_scale", ReadWrite, 16),
                spec(5, "update_out", ReadWrite, 16),
            ],
            vec![
                spec(3, "dir_buf", ReadWrite, 16),
                spec(4, "pool_acc", ReadWrite, 128),
            ],
        ],
        Stage::DatInit => vec![
            vec![spec(0, "dat", Uniform, 128)],
            vec![spec(8, "frac_u32", ReadWrite, 4)],
        ],
        Stage::DatVtTrunc => vec![
            vec![
                spec(0, "dat", Uniform, 128),
                spec(1, "faces", ReadOnly, 16),
                spec(2, "vt_pairs", ReadOnly, 8),
                spec(3, "pair_counts", ReadOnly, 16),
                spec(7, "rest_pos", ReadOnly, 16),
                spec(8, "sim", Uniform, 256),
            ],
            vec![
                spec(2, "candidate", ReadWrite, 16),
                spec(3, "update_in", ReadOnly, 16),
                spec(8, "frac_u32", ReadWrite, 4),
            ],
        ],
        Stage::DatEeTrunc => vec![
            vec![
                spec(0, "dat", Uniform, 128),
                spec(3, "pair_counts", ReadOnly, 4),
                spec(4, "edges", ReadOnly, 8),
                spec(5, "ee_pairs", ReadOnly, 8),
                spec(7, "rest_pos", ReadOnly, 16),
                spec(8, "sim", Uniform, 256),
            ],
            vec![
                spec(2, "candidate", ReadWrite, 16),
                spec(3, "update_in", ReadOnly, 16),
                spec(8, "frac_u32", ReadWrite, 4),
            ],
        ],
        Stage::DatApplyPred => vec![
            vec![
                spec(0, "dat", Uniform, 128),
                spec(3, "pair_counts", ReadOnly, 16),
                spec(6, "cap_set", Uniform, 2064),
            ],
            vec![
                spec(0, "pos_curr", ReadWrite, 16),
                spec(1, "vel_curr", ReadWrite, 16),
                spec(2, "candidate", ReadWrite, 16),
                spec(3, "update_in", ReadOnly, 16),
                spec(8, "frac_u32", ReadWrite, 4),
            ],
        ],
        Stage::DatApply => vec![
            vec![
                spec(0, "dat", Uniform, 128),
                spec(3, "pair_counts", ReadOnly, 16),
                spec(6, "cap_set", Uniform, 2064),
            ],
            vec![
                spec(0, "pos_curr", ReadWrite, 16),
                spec(1, "vel_curr", ReadWrite, 16),
                spec(2, "candidate", ReadWrite, 16),
                spec(3, "update_in", ReadOnly, 16),
                spec(4, "raw_grad", ReadOnly, 16),
                spec(5, "last_grad", ReadWrite, 16),
                spec(6, "last_update", ReadWrite, 16),
                spec(8, "frac_u32", ReadWrite, 4),
            ],
        ],
        Stage::DatCommitScale => vec![vec![], vec![spec(7, "log_scale", ReadWrite, 16)]],
        Stage::FinishStep => vec![
            vec![
                spec(0, "dat", Uniform, 128),
                spec(9, "pair_counts", ReadWrite, 20),
            ],
            vec![
                spec(0, "pos_curr", ReadWrite, 16),
                spec(1, "vel_curr", ReadWrite, 16),
                spec(2, "candidate", ReadWrite, 16),
            ],
        ],
        Stage::SuperClear => vec![
            vec![spec(0, "sp", Uniform, 16)],
            vec![spec(1, "super_acc", ReadWrite, 4)],
        ],
        Stage::SuperRestrict => vec![
            vec![spec(0, "sp", Uniform, 16), spec(2, "super_id", ReadOnly, 4)],
            vec![
                spec(0, "coarse_h", ReadWrite, 4),
                spec(1, "super_acc", ReadWrite, 4),
            ],
        ],
        Stage::SuperHop1 => vec![
            vec![
                spec(0, "sp", Uniform, 16),
                spec(1, "weights_u32", ReadOnly, 8),
                spec(3, "super_inv_size", ReadOnly, 4),
                spec(4, "super_row_ptr", ReadOnly, 4),
                spec(5, "super_neighbors", ReadOnly, 4),
            ],
            vec![
                spec(1, "super_acc", ReadWrite, 4),
                spec(2, "super_h", ReadWrite, 4),
            ],
        ],
        Stage::SuperHop2 => vec![
            vec![
                spec(0, "sp", Uniform, 16),
                spec(1, "weights_u32", ReadOnly, 8),
                spec(4, "super_row_ptr", ReadOnly, 4),
                spec(5, "super_neighbors", ReadOnly, 4),
            ],
            vec![
                spec(2, "super_h", ReadWrite, 4),
                spec(3, "super_out", ReadWrite, 4),
            ],
        ],
        Stage::SuperProlong => vec![
            vec![spec(0, "sp", Uniform, 16), spec(2, "super_id", ReadOnly, 4)],
            vec![
                spec(0, "coarse_h", ReadWrite, 4),
                spec(3, "super_out", ReadWrite, 4),
            ],
        ],
    };
    if fp16 {
        for entry in groups.iter_mut().flatten() {
            if entry.name == "weights" {
                entry.min_size = 8;
            }
        }
    }
    groups
}
pub fn create_stage_layouts(
    device: &wgpu::Device,
    stage: Stage,
    fp16: bool,
) -> Result<Vec<wgpu::BindGroupLayout>, &'static str> {
    let groups = stage_groups(stage, fp16);
    let limits = device.limits();
    if fp16 && !device.features().contains(wgpu::Features::SHADER_F16) {
        return Err("shader-f16 unavailable");
    }
    if groups.len() > limits.max_bind_groups as usize {
        return Err("bind group limit");
    }
    let entries = groups.iter().flatten();
    if entries
        .clone()
        .filter(|e| e.kind == BindingKind::Uniform)
        .count()
        > limits.max_uniform_buffers_per_shader_stage as usize
        || entries
            .clone()
            .filter(|e| e.kind != BindingKind::Uniform)
            .count()
            > limits.max_storage_buffers_per_shader_stage as usize
    {
        return Err("per-stage buffer limit");
    }
    if groups.iter().any(|g| {
        g.len() > limits.max_bindings_per_bind_group as usize
            || g.iter().any(|e| {
                e.binding >= limits.max_bindings_per_bind_group
                    || e.min_size
                        > if e.kind == BindingKind::Uniform {
                            limits.max_uniform_buffer_binding_size
                        } else {
                            limits.max_storage_buffer_binding_size
                        }
            })
    }) {
        return Err("binding limit");
    }
    Ok(groups
        .iter()
        .map(|group| {
            let entries: Vec<_> = group
                .iter()
                .map(|e| wgpu::BindGroupLayoutEntry {
                    binding: e.binding,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: wgpu::BindingType::Buffer {
                        ty: match e.kind {
                            BindingKind::Uniform => wgpu::BufferBindingType::Uniform,
                            BindingKind::ReadOnly => {
                                wgpu::BufferBindingType::Storage { read_only: true }
                            }
                            BindingKind::ReadWrite => {
                                wgpu::BufferBindingType::Storage { read_only: false }
                            }
                        },
                        has_dynamic_offset: false,
                        min_binding_size: NonZeroU64::new(e.min_size),
                    },
                    count: None,
                })
                .collect();
            device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("deform stage"),
                entries: &entries,
            })
        })
        .collect())
}

#[cfg(test)]
mod capsule_abi_tests {
    use super::*;
    #[test]
    fn capsule_bindings_cover_the_complete_32_element_abi() {
        let expected = std::mem::size_of::<crate::solver::uniforms::CapsuleSet>() as u64;
        assert_eq!(expected, 16 + 32 * 64);
        let mut checked = 0;
        for &stage in Stage::ALL {
            for binding in stage_groups(stage, false).iter().flatten() {
                if binding.name == "cap_set" {
                    assert_eq!(
                        binding.min_size, expected,
                        "mismatched CapsuleSet at {stage:?}"
                    );
                    checked += 1;
                }
            }
        }
        assert_eq!(
            checked, 4,
            "every legacy CapsuleSet pipeline must be validated"
        );
    }
}
