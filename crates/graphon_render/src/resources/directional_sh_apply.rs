//! Full-resolution SH resolve, using the existing gi_apply stage and its
//! parity-aware scene/reflection bindings. No new full-resolution targets.
use super::directional_sh::{DirectionalShResources, DirectionalShSet, GI_SH_COEFFICIENTS};
use super::frame_init::{fullscreen_vertex_state, pipeline_layout};
use super::*;

pub(crate) struct ShApply {
    pub(crate) group: BindGroup,
    pub(crate) pipeline: RenderPipeline,
}

impl ShApply {
    pub(super) fn new(
        device: &Device,
        sh: &DirectionalShResources,
        geometry: &TextureView,
        sao: &TextureView,
        depth: &TextureView,
        frame_layout: &BindGroupLayout,
        apply_layout: &BindGroupLayout,
    ) -> Result<Self, &'static str> {
        // Count actual layout entries, including unused frame material arrays:
        // WebGPU limits apply to the layout, not just active shader resources.
        let extra_count = GI_SH_COEFFICIENTS + 3;
        let existing_count = bgl_frame_entries()
            .into_iter()
            .chain(bgl_gi_apply_entries())
            .filter(|entry| {
                entry.visibility.contains(ShaderStages::FRAGMENT)
                    && matches!(entry.ty, BindingType::Texture { .. })
            })
            .count();
        let limits = device.limits();
        if limits.max_bind_groups < 3
            || (limits.max_sampled_textures_per_shader_stage as usize)
                < existing_count + extra_count
        {
            return Err(
                "Directional SH apply requires 3 bind groups and the desktop texture budget",
            );
        }
        let entries: [_; GI_SH_COEFFICIENTS + 3] = std::array::from_fn(|i| BindGroupLayoutEntry {
            binding: i as u32,
            visibility: ShaderStages::FRAGMENT,
            ty: BindingType::Texture {
                sample_type: if i == GI_SH_COEFFICIENTS {
                    TextureSampleType::Uint
                } else if i == GI_SH_COEFFICIENTS + 2 {
                    TextureSampleType::Depth
                } else {
                    TextureSampleType::Float {
                        filterable: i == GI_SH_COEFFICIENTS + 1,
                    }
                },
                view_dimension: TextureViewDimension::D2,
                multisampled: false,
            },
            count: None,
        });
        let layout = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("directional SH apply inputs"),
            entries: &entries,
        });
        let views = sh.set(DirectionalShSet::Filtered).views();
        let entries: Vec<_> = views
            .iter()
            .chain([geometry, sao, depth])
            .enumerate()
            .map(|(i, view)| BindGroupEntry {
                binding: i as u32,
                resource: BindingResource::TextureView(view),
            })
            .collect();
        let group = device.create_bind_group(&BindGroupDescriptor {
            label: Some("directional SH apply group"),
            layout: &layout,
            entries: &entries,
        });
        let module = shader(
            device,
            "gi_apply directional",
            include_str!("../../../../shaders/gi_apply.wgsl"),
        );
        let pipeline = device.create_render_pipeline(&RenderPipelineDescriptor {
            label: Some("gi apply directional"),
            layout: Some(&pipeline_layout(
                device,
                &[Some(frame_layout), Some(apply_layout), Some(&layout)],
            )),
            vertex: fullscreen_vertex_state(&module),
            fragment: Some(FragmentState {
                module: &module,
                entry_point: Some("fs_gi_apply_directional"),
                targets: &[Some(ColorTargetState {
                    format: gbuffer_spec::light_buffer_format(),
                    blend: None,
                    write_mask: ColorWrites::ALL,
                })],
                compilation_options: Default::default(),
            }),
            primitive: PrimitiveState::default(),
            depth_stencil: None,
            multisample: MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });
        Ok(Self { group, pipeline })
    }
}
