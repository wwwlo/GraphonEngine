//! Multi-scale à-trous filtering and the existing R8 CSM consumer ABI.

use super::frame_init::{fullscreen_vertex_state, pipeline_layout};
use super::shadow_denoiser::{
    entries, params_buffer, sampled, storage, texture, uniform, WORKGROUP,
};
use crate::snapshot::ShadowDenoiserSettings;
use wgpu::*;

const FILTER_FORMAT: TextureFormat = TextureFormat::Rgba16Float;

struct Atrous {
    pipeline: ComputePipeline,
    groups: [Vec<BindGroup>; 2],
    scratch: [Texture; 2],
}

impl Atrous {
    fn new(
        device: &Device,
        frame: &BindGroupLayout,
        size: (u32, u32),
        settings: ShadowDenoiserSettings,
        moments: &[TextureView; 2],
        guides: &[TextureView; 2],
        penumbra: &TextureView,
    ) -> Self {
        let float = TextureSampleType::Float { filterable: false };
        let layout = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("shadow VGSF atrous layout"),
            entries: &[
                sampled(0, float),
                sampled(1, TextureSampleType::Uint),
                storage(2, FILTER_FORMAT),
                uniform(3),
                sampled(4, float),
            ],
        });
        let module = super::shader(
            device,
            "shadow VGSF atrous",
            include_str!("../../../../shaders/shadow_denoise_atrous.wgsl"),
        );
        let pipeline = device.create_compute_pipeline(&ComputePipelineDescriptor {
            label: Some("shadow VGSF atrous"),
            layout: Some(&pipeline_layout(device, &[Some(frame), Some(&layout)])),
            module: &module,
            entry_point: Some("cs_atrous"),
            compilation_options: Default::default(),
            cache: None,
        });
        let scratch = ["shadow filter ping", "shadow filter pong"]
            .map(|label| texture(device, label, FILTER_FORMAT, size));
        let views = scratch
            .each_ref()
            .map(|t| t.create_view(&Default::default()));
        let groups = std::array::from_fn(|parity| {
            (0..settings.atrous_iterations as usize)
                .map(|i| {
                    let source = if i == 0 {
                        &moments[parity]
                    } else {
                        &views[(i - 1) % 2]
                    };
                    let params = params_buffer(
                        device,
                        [
                            1u32 << i,
                            u32::from(i == 0) | (u32::from(settings.penumbra_aware) << 1),
                            settings.variance_sensitivity.to_bits(),
                            settings.normal_sharpness.to_bits(),
                        ],
                    );
                    let bindings = [source, &guides[parity], &views[i % 2]];
                    let mut entries = entries(&bindings);
                    entries.push(BindGroupEntry {
                        binding: 3,
                        resource: params.as_entire_binding(),
                    });
                    entries.push(BindGroupEntry {
                        binding: 4,
                        resource: BindingResource::TextureView(penumbra),
                    });
                    device.create_bind_group(&BindGroupDescriptor {
                        label: Some("shadow VGSF atrous iteration"),
                        layout: &layout,
                        entries: &entries,
                    })
                })
                .collect()
        });
        Self {
            pipeline,
            groups,
            scratch,
        }
    }

    fn output(&self) -> &Texture {
        &self.scratch[(self.groups[0].len() - 1) % 2]
    }
}

pub(super) struct ShadowSpatial {
    atrous: Option<Atrous>,
    resolve: RenderPipeline,
    groups: [BindGroup; 2],
    size: (u32, u32),
}

impl ShadowSpatial {
    pub(super) fn new(
        device: &Device,
        frame: &BindGroupLayout,
        size: (u32, u32),
        settings: ShadowDenoiserSettings,
        moments: &[TextureView; 2],
        guides: &[TextureView; 2],
        penumbra: &TextureView,
    ) -> Self {
        let atrous = (settings.spatial && settings.atrous_iterations > 0)
            .then(|| Atrous::new(device, frame, size, settings, moments, guides, penumbra));
        let layout = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("shadow VGSF resolve layout"),
            entries: &[
                BindGroupLayoutEntry {
                    visibility: ShaderStages::FRAGMENT,
                    ..sampled(0, TextureSampleType::Float { filterable: false })
                },
                BindGroupLayoutEntry {
                    visibility: ShaderStages::FRAGMENT,
                    ..sampled(1, TextureSampleType::Uint)
                },
            ],
        });
        let module = super::shader(
            device,
            "shadow VGSF resolve",
            include_str!("../../../../shaders/shadow_denoise_resolve.wgsl"),
        );
        let resolve = device.create_render_pipeline(&RenderPipelineDescriptor {
            label: Some("shadow VGSF resolve"),
            layout: Some(&pipeline_layout(device, &[Some(&layout)])),
            vertex: fullscreen_vertex_state(&module),
            fragment: Some(FragmentState {
                module: &module,
                entry_point: Some(if atrous.is_some() {
                    "fs_spatial"
                } else {
                    "fs_temporal"
                }),
                targets: &[Some(ColorTargetState {
                    format: TextureFormat::R8Unorm,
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
        let output = atrous
            .as_ref()
            .map(|a| a.output().create_view(&Default::default()));
        let groups = std::array::from_fn(|parity| {
            let bindings = [output.as_ref().unwrap_or(&moments[parity]), &guides[parity]];
            device.create_bind_group(&BindGroupDescriptor {
                label: Some("shadow VGSF resolve group"),
                layout: &layout,
                entries: &entries(&bindings),
            })
        });
        Self {
            atrous,
            resolve,
            groups,
            size,
        }
    }

    pub(super) fn iterations(&self) -> usize {
        self.atrous.as_ref().map_or(0, |a| a.groups[0].len())
    }

    pub(super) fn filter(
        &self,
        encoder: &mut CommandEncoder,
        frame: &BindGroup,
        parity: usize,
        iteration: usize,
        stamp: Option<ComputePassTimestampWrites<'_>>,
    ) {
        let Some(atrous) = &self.atrous else {
            return;
        };
        let mut pass = encoder.begin_compute_pass(&ComputePassDescriptor {
            label: Some("shadow VGSF atrous"),
            timestamp_writes: stamp,
        });
        pass.set_pipeline(&atrous.pipeline);
        pass.set_bind_group(0, frame, &[]);
        pass.set_bind_group(1, &atrous.groups[parity][iteration], &[]);
        pass.dispatch_workgroups(
            self.size.0.div_ceil(WORKGROUP),
            self.size.1.div_ceil(WORKGROUP),
            1,
        );
    }

    pub(super) fn resolve(
        &self,
        encoder: &mut CommandEncoder,
        target: &TextureView,
        parity: usize,
        stamp: Option<RenderPassTimestampWrites<'_>>,
    ) {
        let mut pass = encoder.begin_render_pass(&RenderPassDescriptor {
            label: Some("shadow VGSF resolve"),
            color_attachments: &[Some(RenderPassColorAttachment {
                view: target,
                resolve_target: None,
                depth_slice: None,
                ops: Operations {
                    load: LoadOp::Clear(Color::WHITE),
                    store: StoreOp::Store,
                },
            })],
            timestamp_writes: stamp,
            ..Default::default()
        });
        pass.set_pipeline(&self.resolve);
        pass.set_bind_group(0, &self.groups[parity], &[]);
        pass.draw(0..3, 0..1);
    }

    pub(super) fn readback_source(&self) -> Option<(Texture, TextureFormat, (u32, u32))> {
        Some((
            self.atrous.as_ref()?.output().clone(),
            FILTER_FORMAT,
            self.size,
        ))
    }
}
