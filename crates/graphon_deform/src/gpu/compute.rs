//! Pipeline construction for the pinned tinyNeDO shaders, on the engine device.
use super::pipelines::{create_stage_layouts, Stage};

pub const PHYSICS: &str = include_str!("../../shaders/physics_grad.wgsl");
pub const TET: &str = include_str!("../../shaders/tet_grad.wgsl");
pub const ROD: &str = include_str!("../../shaders/rod_grad.wgsl");
pub const TEAR: &str = include_str!("../../shaders/tear_plastic.wgsl");
pub const UPSAMPLE: &str = include_str!("../../shaders/upsample_cage.wgsl");
pub const NORMALS: &str = include_str!("../../shaders/normals.wgsl");
pub const NEDO_FP32: &str = include_str!("../../shaders/tiny_nedo_v2.wgsl");
pub const NEDO_FP16: &str = include_str!("../../shaders/tiny_nedo_v2_f16.wgsl");
pub const NEDO_SUBGROUP: &str = include_str!("../../shaders/tiny_nedo_v2_f16_subgroups.wgsl");
pub const SUPER: &str = include_str!("../../shaders/tiny_nedo_v3_super.wgsl");
pub const DAT: &str = include_str!("../../shaders/planar_dat.wgsl");
pub const INDIRECT: &str = include_str!("../../shaders/build_indirect.wgsl");

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShaderTier {
    Fp32,
    Fp16,
    Fp16Subgroup,
}
impl ShaderTier {
    pub fn supported(self, device: &wgpu::Device) -> bool {
        let f = device.features();
        match self {
            Self::Fp32 => true,
            Self::Fp16 => f.contains(wgpu::Features::SHADER_F16),
            Self::Fp16Subgroup => f.contains(wgpu::Features::SHADER_F16 | wgpu::Features::SUBGROUP),
        }
    }
    pub fn fp16(self) -> bool {
        self != Self::Fp32
    }
    pub fn preferred(device: &wgpu::Device) -> Self {
        [Self::Fp16Subgroup, Self::Fp16, Self::Fp32]
            .into_iter()
            .find(|t| t.supported(device))
            .unwrap_or(Self::Fp32)
    }
    pub fn neural_source(self) -> &'static str {
        match self {
            Self::Fp32 => NEDO_FP32,
            Self::Fp16 => NEDO_FP16,
            Self::Fp16Subgroup => NEDO_SUBGROUP,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Module {
    Physics,
    Tet,
    Rod,
    Tear,
    Upsample,
    Normals,
    Neural,
    Super,
    Dat,
    Indirect,
}
fn entry(stage: Stage) -> (Module, &'static str) {
    use Module::*;
    use Stage::*;
    match stage {
        BuildIndirect => (Indirect, "build_indirect"),
        Prepare => (Physics, "prepare_step"),
        HashClear => (Physics, "hash_clear"),
        HashClearEE => (Physics, "hash_clear_ee"),
        HashInsert => (Physics, "hash_insert_faces"),
        HashQuery => (Physics, "hash_query_vt"),
        HashInsertEE => (Physics, "hash_insert_edges"),
        HashQueryEE => (Physics, "hash_query_ee"),
        VertexGrad => (Physics, "vertex_grad_sdf"),
        ElasticGrad => (Physics, "cloth_elastic_grad"),
        TetElastic => (Tet, "tet_elastic_grad"),
        RodElastic => (Rod, "rod_stretch_bend_grad"),
        RodTwistGrad => (Rod, "rod_twist_grad"),
        RodOrient => (Rod, "rod_orientation_integrate"),
        RodRibbon => (Rod, "build_rod_ribbons"),
        TearPlastic => (Tear, "cloth_plastic_and_tear"),
        TearEdges => (Tear, "cloth_damage_edges"),
        TearHinges => (Tear, "cloth_tear_hinges"),
        UpsampleRender => (Upsample, "upsample_render_mesh"),
        ClearNormals => (Normals, "clear_normals"),
        AccumNormals => (Normals, "accum_normals"),
        FinalizeNormals => (Normals, "finalize_normals"),
        VtContactGrad => (Physics, "cloth_vt_contact_grad"),
        EeContactGrad => (Physics, "cloth_ee_contact_grad"),
        NedoReduce => (Neural, "nedo_reduce"),
        NedoEncode => (Neural, "nedo_encode"),
        NedoRestrict => (Neural, "nedo_restrict"),
        NedoCoarse1 => (Neural, "nedo_coarse1"),
        NedoCoarse2 => (Neural, "nedo_coarse2"),
        NedoProlong => (Neural, "nedo_prolong"),
        NedoUpdate => (Neural, "nedo_update"),
        NedoFinish => (Neural, "nedo_finish"),
        DatInit => (Dat, "dat_init"),
        DatVtTrunc => (Dat, "dat_vt_truncate"),
        DatEeTrunc => (Dat, "dat_ee_truncate"),
        DatApplyPred => (Dat, "dat_apply_pred"),
        DatApply => (Dat, "dat_apply_and_accept"),
        DatCommitScale => (Dat, "dat_commit_scale"),
        FinishStep => (Dat, "finish_step"),
        SuperClear => (Super, "super_clear"),
        SuperRestrict => (Super, "super_restrict"),
        SuperHop1 => (Super, "super_hop1"),
        SuperHop2 => (Super, "super_hop2"),
        SuperProlong => (Super, "super_prolong"),
    }
}

pub fn stage_source(stage: Stage, tier: ShaderTier) -> (&'static str, &'static str) {
    let (module, name) = entry(stage);
    let source = match module {
        Module::Physics => PHYSICS,
        Module::Tet => TET,
        Module::Rod => ROD,
        Module::Tear => TEAR,
        Module::Upsample => UPSAMPLE,
        Module::Normals => NORMALS,
        Module::Neural => tier.neural_source(),
        Module::Super => SUPER,
        Module::Dat => DAT,
        Module::Indirect => INDIRECT,
    };
    (source, name)
}

pub struct StagePipeline {
    pub stage: Stage,
    pub pipeline: wgpu::ComputePipeline,
    pub groups: Vec<wgpu::BindGroupLayout>,
}
pub struct ComputePipelines {
    pub tier: ShaderTier,
    pub stages: Vec<StagePipeline>,
    pub(crate) cooperative_hops: bool,
    pub(crate) cooperative_update: bool,
    pub(crate) fused_neural: bool,
    pub(crate) fused_super: bool,
    pub(crate) cooperative_encode: bool,
}
impl ComputePipelines {
    /// Compiles all entry points once per solver context. Validation errors are returned.
    pub async fn create(device: &wgpu::Device, tier: ShaderTier) -> Result<Self, String> {
        Self::create_with_sources(device, tier, tier.neural_source(), SUPER, true, None).await
    }

    pub(crate) async fn create_with_sources(
        device: &wgpu::Device,
        tier: ShaderTier,
        neural_source: &str,
        super_source: &str,
        cooperative_hops: bool,
        physics_source: Option<&str>,
    ) -> Result<Self, String> {
        if !tier.supported(device) {
            return Err("unsupported neural shader tier".into());
        }
        let modules = [
            (Module::Physics, physics_source.unwrap_or(PHYSICS)),
            (Module::Tet, TET),
            (Module::Rod, ROD),
            (Module::Tear, TEAR),
            (Module::Upsample, UPSAMPLE),
            (Module::Normals, NORMALS),
            (Module::Neural, neural_source),
            (Module::Super, super_source),
            (Module::Dat, DAT),
            (Module::Indirect, INDIRECT),
        ];
        let mut compiled = Vec::new();
        for (kind, source) in modules {
            let scope = device.push_error_scope(wgpu::ErrorFilter::Validation);
            let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
                label: Some("tinyNeDO compute module"),
                source: wgpu::ShaderSource::Wgsl(source.into()),
            });
            if let Some(e) = scope.pop().await {
                return Err(format!("{kind:?}: {e}"));
            }
            compiled.push((kind, shader));
        }
        let fused_neural = neural_source.contains("override FUSE_RESTRICT")
            && neural_source.contains("override FUSE_PROLONG");
        let fused_super = neural_source.contains("override FUSE_SUPER_CLEAR")
            && neural_source.contains("override FUSE_SUPER_RESTRICT");
        let mut stages = Vec::new();
        for &stage in Stage::ALL {
            let (kind, name) = entry(stage);
            let module = &compiled
                .iter()
                .find(|(k, _)| *k == kind)
                .expect("module table")
                .1;
            let scope = device.push_error_scope(wgpu::ErrorFilter::Validation);
            let groups = create_stage_layouts(device, stage, tier.fp16())
                .map_err(|e| format!("{name}: {e}"))?;
            let refs: Vec<_> = groups.iter().map(Some).collect();
            let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some(name),
                bind_group_layouts: &refs,
                immediate_size: 0,
            });
            let constants: &[(&str, f64)] = if fused_neural {
                match stage {
                    Stage::NedoReduce if fused_super => &[("FUSE_SUPER_CLEAR", 1.0)],
                    Stage::NedoCoarse1 if fused_super => &[("FUSE_SUPER_RESTRICT", 1.0)],
                    Stage::NedoEncode => &[("FUSE_RESTRICT", 1.0)],
                    Stage::NedoUpdate => &[("FUSE_PROLONG", 1.0)],
                    _ => &[],
                }
            } else {
                &[]
            };
            let pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some(name),
                layout: Some(&layout),
                module,
                entry_point: Some(name),
                compilation_options: wgpu::PipelineCompilationOptions {
                    constants,
                    ..Default::default()
                },
                cache: None,
            });
            if let Some(e) = scope.pop().await {
                return Err(format!("{name}: {e}"));
            }
            stages.push(StagePipeline {
                stage,
                pipeline,
                groups,
            });
        }
        Ok(Self {
            tier,
            stages,
            cooperative_hops,
            cooperative_update: neural_source.contains("wg_update_features"),
            fused_neural,
            fused_super,
            cooperative_encode: neural_source.contains("wg_encode_features"),
        })
    }
    pub fn get(&self, stage: Stage) -> &StagePipeline {
        let pipeline = &self.stages[stage as usize];
        debug_assert_eq!(pipeline.stage, stage);
        pipeline
    }
}

#[cfg(test)]
mod gpu_layout_tests {
    use super::*;
    #[test]
    #[ignore = "requires GPU"]
    fn all_solver_entry_points_match_bind_group_layouts() {
        let instance =
            wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle_from_env());
        let adapter =
            pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions::default()))
                .expect("GPU adapter");
        let (device, _) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
            label: Some("tinyNeDO full compute pipeline layout validation"),
            required_features: wgpu::Features::empty(),
            required_limits: adapter.limits(),
            ..Default::default()
        }))
        .expect("GPU device");
        let all = pollster::block_on(ComputePipelines::create(&device, ShaderTier::Fp32))
            .expect("all solver stage pipelines must validate against WGSL");
        assert_eq!(all.stages.len(), Stage::ALL.len());
    }
}
