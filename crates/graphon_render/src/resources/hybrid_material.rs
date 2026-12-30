//! Shader Graph and stock glass share their original vertex displacement, shading, cull,
//! blend and velocity evaluation. Only our own Glass template has this ABI; raw WGSL
//! entry points must keep using Sorted rather than guessing how to replay them.

use super::{
    gbuffer_spec, hybrid_kbuffer, native_material_source, resolve_imports, sg_blend_state,
    sg_cull_mode, vertex_layout, NativeMaterialPass,
};
use crate::shader_graph::SgRenderState;
use wgpu::*;

pub(crate) struct HybridMaterial {
    pub(crate) gather: RenderPipeline,
    pub(crate) replay: RenderPipeline,
    pub(crate) deform: RenderPipeline,
    pub(crate) deform_reset: RenderPipeline,
    pub(crate) direct: Option<DirectHybridMaterial>,
}

/// Optional bounded path for small, safe rigid draws. Deformation and expensive
/// geometry continue using the original indirect commands and pipelines.
pub(crate) struct DirectHybridMaterial {
    pub(crate) replay: RenderPipeline,
}

const DIRECT_MARKER: &str = "// GRAPHON_OPTIONAL_VERTEX_GATE";
const SLOT_STORAGE: &str = include_str!("../../../../shaders/hybrid_slot_storage.wgsl");
const FRAGMENT_STAGES: &str = include_str!("../../../../shaders/hybrid_material.wgsl");

const POSITION_MARKER: &str = "//%GLASS_POSITION_INVARIANT%";
fn module_source(original: &str) -> Option<String> {
    // Deformed and rigid entry points must rasterize the same clip position as
    // gather. Specialize a named template hook, never guess at arbitrary WGSL.
    let (a, b) = original.split_once(POSITION_MARKER)?;
    let (baseline, _) = FRAGMENT_STAGES.split_once(DIRECT_MARKER)?;
    (!b.contains(POSITION_MARKER))
        .then(|| format!("enable primitive_index;\n{a}@invariant{b}\n{baseline}\n{SLOT_STORAGE}"))
}

fn direct_source(baseline: &str) -> String {
    let extra = FRAGMENT_STAGES
        .split_once(DIRECT_MARKER)
        .expect("engine-owned direct shader")
        .1;
    format!("{baseline}\n{extra}")
}

struct Factory<'a> {
    device: &'a Device,
    label: &'a str,
    module: &'a ShaderModule,
    layout: &'a PipelineLayout,
    state: SgRenderState,
}
impl Factory<'_> {
    fn pipeline(
        &self,
        vertex: &'static str,
        history: bool,
        fragment: &'static str,
        targets: &[Option<ColorTargetState>],
    ) -> RenderPipeline {
        let buffers = [
            Some(vertex_layout()),
            Some(crate::deformable_gpu::previous_position_vertex_layout()),
        ];
        self.device
            .create_render_pipeline(&RenderPipelineDescriptor {
                label: Some(self.label),
                layout: Some(self.layout),
                vertex: VertexState {
                    module: self.module,
                    entry_point: Some(vertex),
                    buffers: &buffers[..if history { 2 } else { 1 }],
                    compilation_options: Default::default(),
                },
                fragment: Some(FragmentState {
                    module: self.module,
                    entry_point: Some(fragment),
                    targets,
                    compilation_options: Default::default(),
                }),
                primitive: PrimitiveState {
                    cull_mode: sg_cull_mode(self.state.cull),
                    ..Default::default()
                },
                depth_stencil: Some(DepthStencilState {
                    format: gbuffer_spec::DEPTH_FORMAT,
                    depth_write_enabled: Some(false),
                    depth_compare: Some(CompareFunction::Less),
                    stencil: Default::default(),
                    bias: Default::default(),
                }),
                multisample: MultisampleState::default(),
                multiview_mask: None,
                cache: None,
            })
    }
}

/// Keep optional shader failures local to the individual family of pipelines.
fn checked<T>(device: &Device, label: &str, build: impl FnOnce() -> T) -> Option<T> {
    let internal = device.push_error_scope(ErrorFilter::Internal);
    let oom = device.push_error_scope(ErrorFilter::OutOfMemory);
    let validation = device.push_error_scope(ErrorFilter::Validation);
    let value = build();
    let faults = [validation, oom, internal].map(hybrid_kbuffer::error_in);
    for failure in faults {
        match failure {
            Ok(None) => continue,
            Ok(Some(reason)) => log::warn!("{label}: {reason}"),
            Err(reason) => log::warn!("{label}: {reason}"),
        }
        return None;
    }
    Some(value)
}

impl HybridMaterial {
    pub(super) fn stock(
        device: &Device,
        frame: &BindGroupLayout,
        glass: &BindGroupLayout,
    ) -> Option<Self> {
        if !device.features().contains(Features::PRIMITIVE_INDEX) {
            return None;
        }
        let stock = native_material_source(
            device,
            resolve_imports(crate::shader_graph::GLASS_WGSL),
            NativeMaterialPass::Frame,
        );
        Self::new(
            device,
            frame,
            glass,
            &stock,
            "stock glass",
            SgRenderState::default(),
            "fs_hybrid_stock",
        )
    }

    pub(super) fn graph(
        device: &Device,
        frame: &BindGroupLayout,
        glass: &BindGroupLayout,
        source: &str,
        label: &str,
        state: SgRenderState,
    ) -> Option<Self> {
        Self::new(
            device,
            frame,
            glass,
            source,
            label,
            state,
            "fs_hybrid_graph",
        )
    }

    fn new(
        device: &Device,
        frame: &BindGroupLayout,
        glass: &BindGroupLayout,
        source: &str,
        label: &str,
        state: SgRenderState,
        replay_entry: &'static str,
    ) -> Option<Self> {
        if !device.features().contains(Features::PRIMITIVE_INDEX) {
            return None;
        }
        let limits = device.limits();
        if limits.max_bind_groups < 3
            || limits.max_color_attachments < 2
            || limits.max_storage_buffers_per_shader_stage < 2
        {
            return None;
        }

        let Some(source) = module_source(source) else {
            log::warn!("{label}: missing stock Glass position ABI; using Sorted");
            return None;
        };

        let label = format!("{label} hybrid layered refraction");
        let targets = [
            Some(ColorTargetState {
                format: gbuffer_spec::light_buffer_format(),
                blend: sg_blend_state(state.blend),
                write_mask: ColorWrites::ALL,
            }),
            Some(ColorTargetState {
                format: TextureFormat::Rgba16Float,
                blend: Some(BlendState::ALPHA_BLENDING),
                write_mask: ColorWrites::ALL,
            }),
        ];
        let layout = |group: &BindGroupLayout| {
            device.create_pipeline_layout(&PipelineLayoutDescriptor {
                label: Some(&label),
                bind_group_layouts: &[Some(frame), Some(glass), Some(group)],
                immediate_size: 0,
            })
        };

        let mut baseline = checked(
            device,
            &format!("{label} unavailable; using Sorted"),
            || {
                let module = device.create_shader_module(ShaderModuleDescriptor {
                    label: Some(&label),
                    source: ShaderSource::Wgsl(source.as_str().into()),
                });
                let pl = layout(&hybrid_kbuffer::material_layout(device));
                let f = Factory {
                    device,
                    label: &label,
                    module: &module,
                    layout: &pl,
                    state,
                };
                Self {
                    gather: f.pipeline("vs_glass", false, "fs_hybrid_gather", &[]),
                    replay: f.pipeline("vs_glass", false, replay_entry, &targets),
                    deform: f.pipeline("vs_glass_deform_motion", true, replay_entry, &targets),
                    deform_reset: f.pipeline(
                        "vs_glass_deform_motion_reset",
                        true,
                        replay_entry,
                        &targets,
                    ),
                    direct: None,
                }
            },
        )?;
        // Never fold this optional layout or shader into the validated baseline.
        // An unsupported vertex storage limit must not disable indirect Hybrid.
        if limits.max_bindings_per_bind_group >= 6 {
            baseline.direct = checked(
                device,
                &format!("{label} small-mesh path unavailable; using GPU indirect"),
                || {
                    let module = device.create_shader_module(ShaderModuleDescriptor {
                        label: Some(&label),
                        source: ShaderSource::Wgsl(direct_source(&source).into()),
                    });
                    let pl = layout(&hybrid_kbuffer::direct_material_layout(device));
                    let f = Factory {
                        device,
                        label: &label,
                        module: &module,
                        layout: &pl,
                        state,
                    };
                    DirectHybridMaterial {
                        replay: f.pipeline("vs_gate_rigid", false, replay_entry, &targets),
                    }
                },
            );
        }
        Some(baseline)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ::naga;
    #[test]
    fn hybrid_shader_has_native_rigid_and_deformed_interfaces_and_material_color_motion() {
        let src = module_source(&resolve_imports(crate::shader_graph::GLASS_WGSL)).unwrap();
        let module = naga::front::wgsl::parse_str(&src).expect("native hybrid Glass stages");
        let info = naga::valid::Validator::new(
            naga::valid::ValidationFlags::all(),
            naga::valid::Capabilities::all(),
        )
        .validate(&module);
        info.expect("valid gather and MRT replay using the stock Glass ABI");
        for entry in [
            "vs_glass",
            "vs_glass_deform_motion",
            "vs_glass_deform_motion_reset",
            "fs_hybrid_gather",
            "fs_hybrid_stock",
            "fs_hybrid_graph",
        ] {
            assert!(
                module.entry_points.iter().any(|e| e.name == entry),
                "{entry}"
            );
        }
    }

    #[test]
    fn fast_mesh_gate_rejects_before_cull_and_original_material() {
        let src = module_source(&resolve_imports(crate::shader_graph::GLASS_WGSL)).unwrap();
        let module = naga::front::wgsl::parse_str(&direct_source(&src)).unwrap();
        assert_vertex_gate_contract(&module);
    }
    fn assert_vertex_gate_contract(module: &naga::Module) {
        use ::naga::{Expression, Statement};
        let name = "vs_gate_rigid";
        let fun = &module
            .entry_points
            .iter()
            .find(|e| e.name == name)
            .unwrap_or_else(|| panic!("missing optional direct vertex {name}"))
            .function;
        assert!(
            !fun.expressions
                .iter()
                .any(|(_, e)| matches!(e, Expression::GlobalVariable(_))),
            "{name}: do not touch any mesh/scene/SG resources in the wrapper itself"
        );
        let body: Vec<_> = fun.body.iter().collect();
        let pos = |function: &str| {
            body.iter().position(|s| matches!(s,
            Statement::Call {function: id, ..} if module.functions[*id].name.as_deref() == Some(function))).unwrap()
        };
        let reject = body
            .iter()
            .position(|s| {
                matches!(s, Statement::If {accept, ..}
            if accept.iter().any(|s| matches!(s, Statement::Return{..})))
            })
            .unwrap();
        assert!(
            pos("graphon_hybrid_draw_visible") < reject && reject < pos("glass_vertex"),
            "{name}: reject before glass_vertex (cull/SG/deformed state)"
        );
        for fs in ["fs_glass", "fs_glass_motion"] {
            assert!(module.entry_points.iter().any(|e| e.name == fs));
        }
    }
}
