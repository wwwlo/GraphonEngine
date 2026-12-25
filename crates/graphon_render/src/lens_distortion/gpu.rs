use super::LensDistortionSettings;
use wgpu::{util::DeviceExt, *};

pub(crate) struct LensDistortionGpu {
    pipeline: RenderPipeline,
    sources: [BindGroup; 2],
    uniform: Buffer,
    uploaded: [f32; 4],
}
impl LensDistortionGpu {
    pub(super) fn for_views(d: &Device, views: [&TextureView; 2], format: TextureFormat) -> Self {
        let uploaded = LensDistortionSettings::default().params();
        let uniform = d.create_buffer_init(&util::BufferInitDescriptor {
            label: Some("lens distortion optics"),
            contents: bytemuck::bytes_of(&uploaded),
            usage: BufferUsages::UNIFORM | BufferUsages::COPY_DST,
        });
        let sampler = d.create_sampler(&SamplerDescriptor {
            label: Some("lens distortion bilinear"),
            min_filter: FilterMode::Linear,
            mag_filter: FilterMode::Linear,
            ..Default::default()
        });
        let module = d.create_shader_module(ShaderModuleDescriptor {
            label: Some("lens distortion"),
            source: ShaderSource::Wgsl(include_str!("../../shaders/lens_distortion.wgsl").into()),
        });
        let pipeline = d.create_render_pipeline(&RenderPipelineDescriptor {
            label: Some("display lens distortion"),
            layout: None,
            vertex: VertexState {
                module: &module,
                entry_point: Some("vs_fullscreen"),
                buffers: &[],
                compilation_options: Default::default(),
            },
            fragment: Some(FragmentState {
                module: &module,
                entry_point: Some("fs_distortion"),
                targets: &[Some(ColorTargetState {
                    format,
                    blend: None,
                    write_mask: ColorWrites::ALL,
                })],
                compilation_options: Default::default(),
            }),
            primitive: Default::default(),
            depth_stencil: None,
            multisample: Default::default(),
            multiview_mask: None,
            cache: None,
        });
        let layout = pipeline.get_bind_group_layout(0);
        let sources = views.map(|v| {
            d.create_bind_group(&BindGroupDescriptor {
                label: Some("lens distortion display input"),
                layout: &layout,
                entries: &[
                    BindGroupEntry {
                        binding: 0,
                        resource: BindingResource::TextureView(v),
                    },
                    BindGroupEntry {
                        binding: 1,
                        resource: BindingResource::Sampler(&sampler),
                    },
                    BindGroupEntry {
                        binding: 2,
                        resource: uniform.as_entire_binding(),
                    },
                ],
            })
        });
        Self {
            pipeline,
            sources,
            uniform,
            uploaded,
        }
    }
    pub(crate) fn prepare(&mut self, q: &Queue, settings: LensDistortionSettings) {
        let next = settings.params();
        if self.uploaded != next {
            q.write_buffer(&self.uniform, 0, bytemuck::bytes_of(&next));
            self.uploaded = next;
        }
    }
    pub(super) fn draw(
        &self,
        e: &mut CommandEncoder,
        slot: usize,
        dst: &TextureView,
        stamp: Option<RenderPassTimestampWrites<'_>>,
    ) {
        let mut pass = e.begin_render_pass(&RenderPassDescriptor {
            label: Some("lens distortion"),
            color_attachments: &[Some(RenderPassColorAttachment {
                view: dst,
                depth_slice: None,
                resolve_target: None,
                ops: Operations {
                    load: LoadOp::Clear(Color::BLACK),
                    store: StoreOp::Store,
                },
            })],
            timestamp_writes: stamp,
            ..Default::default()
        });
        pass.set_pipeline(&self.pipeline);
        pass.set_bind_group(0, &self.sources[slot], &[]);
        pass.draw(0..3, 0..1);
    }
}
