use super::KuwaharaSettings;
use wgpu::{util::DeviceExt, *};

pub(crate) struct KuwaharaGpu {
    filter: ComputePipeline,
    resolve: RenderPipeline,
    sources: [BindGroup; 2],
    result: BindGroup,
    uniform: Buffer,
    params: [u32; 4],
    groups: (u32, u32),
}
impl KuwaharaGpu {
    pub(super) fn for_views(
        d: &Device,
        views: [&TextureView; 2],
        format: TextureFormat,
        size: (u32, u32),
    ) -> Self {
        let levels = if format == TextureFormat::Rgb10a2Unorm {
            1023
        } else {
            255
        };
        let params = [4, levels, 0, 0];
        let uniform = d.create_buffer_init(&util::BufferInitDescriptor {
            label: Some("kuwahara parameters"),
            usage: BufferUsages::UNIFORM | BufferUsages::COPY_DST,
            contents: bytemuck::bytes_of(&params),
        });
        // R32Uint storage is core WebGPU: no BGRA storage feature, CPU readback, or
        // assumption that the swapchain format is writable. Preserve all 8/10 RGB bits.
        let scratch = d
            .create_texture(&TextureDescriptor {
                label: Some("kuwahara display codes"),
                size: Extent3d {
                    width: size.0,
                    height: size.1,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: TextureDimension::D2,
                format: TextureFormat::R32Uint,
                usage: TextureUsages::TEXTURE_BINDING | TextureUsages::STORAGE_BINDING,
                view_formats: &[],
            })
            .create_view(&Default::default());
        let module = d.create_shader_module(ShaderModuleDescriptor {
            label: Some("kuwahara"),
            source: ShaderSource::Wgsl(include_str!("../../shaders/kuwahara.wgsl").into()),
        });
        let filter = d.create_compute_pipeline(&ComputePipelineDescriptor {
            label: Some("kuwahara filter"),
            layout: None,
            module: &module,
            entry_point: Some("cs_kuwahara"),
            compilation_options: Default::default(),
            cache: None,
        });
        let resolve = d.create_render_pipeline(&RenderPipelineDescriptor {
            label: Some("kuwahara resolve"),
            layout: None,
            vertex: VertexState {
                module: &module,
                entry_point: Some("vs_fullscreen"),
                buffers: &[],
                compilation_options: Default::default(),
            },
            fragment: Some(FragmentState {
                module: &module,
                entry_point: Some("fs_resolve"),
                targets: &[Some(ColorTargetState {
                    format,
                    blend: None,
                    write_mask: ColorWrites::ALL,
                })],
                compilation_options: Default::default(),
            }),
            primitive: Default::default(),
            multisample: Default::default(),
            depth_stencil: None,
            multiview_mask: None,
            cache: None,
        });
        let filter_layout = filter.get_bind_group_layout(0);
        let sources = views.map(|v| {
            d.create_bind_group(&BindGroupDescriptor {
                label: Some("kuwahara source"),
                layout: &filter_layout,
                entries: &[
                    BindGroupEntry {
                        binding: 0,
                        resource: BindingResource::TextureView(v),
                    },
                    BindGroupEntry {
                        binding: 1,
                        resource: BindingResource::TextureView(&scratch),
                    },
                    BindGroupEntry {
                        binding: 2,
                        resource: uniform.as_entire_binding(),
                    },
                ],
            })
        });
        let result = d.create_bind_group(&BindGroupDescriptor {
            label: Some("kuwahara resolve input"),
            layout: &resolve.get_bind_group_layout(0),
            entries: &[
                BindGroupEntry {
                    binding: 2,
                    resource: uniform.as_entire_binding(),
                },
                BindGroupEntry {
                    binding: 3,
                    resource: BindingResource::TextureView(&scratch),
                },
            ],
        });
        Self {
            filter,
            resolve,
            sources,
            result,
            uniform,
            params,
            groups: (size.0.div_ceil(16), size.1.div_ceil(16)),
        }
    }
    pub(crate) fn prepare(&mut self, q: &Queue, settings: KuwaharaSettings) {
        let (r, s) = settings.params();
        let next = [r, self.params[1], s.to_bits(), 0];
        if next != self.params {
            q.write_buffer(&self.uniform, 0, bytemuck::bytes_of(&next));
            self.params = next;
        }
    }
    pub(super) fn draw(
        &self,
        e: &mut CommandEncoder,
        slot: usize,
        dst: &TextureView,
        cs: Option<ComputePassTimestampWrites<'_>>,
        fs: Option<RenderPassTimestampWrites<'_>>,
    ) {
        {
            let mut pass = e.begin_compute_pass(&ComputePassDescriptor {
                label: Some("kuwahara filter"),
                timestamp_writes: cs,
            });
            pass.set_pipeline(&self.filter);
            pass.set_bind_group(0, &self.sources[slot], &[]);
            pass.dispatch_workgroups(self.groups.0, self.groups.1, 1);
        }
        let mut pass = e.begin_render_pass(&RenderPassDescriptor {
            label: Some("kuwahara resolve"),
            color_attachments: &[Some(RenderPassColorAttachment {
                view: dst,
                depth_slice: None,
                resolve_target: None,
                ops: Operations {
                    load: LoadOp::Clear(Color::BLACK),
                    store: StoreOp::Store,
                },
            })],
            timestamp_writes: fs,
            ..Default::default()
        });
        pass.set_pipeline(&self.resolve);
        pass.set_bind_group(0, &self.result, &[]);
        pass.draw(0..3, 0..1);
    }
}
