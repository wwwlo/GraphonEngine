use super::CubeLut;
use std::sync::atomic::{AtomicU32, Ordering};
use wgpu::{util::DeviceExt, *};

/// One immutable GPU cube; bind groups hold its view and sampler. Inputs are the two
/// pre-existing display ping-pong views. Rebind on render target generation changes.
pub(crate) struct Lut3dGpu {
    key: u64,
    pipeline: RenderPipeline,
    groups: [BindGroup; 2],
    params: Buffer,
    amount_bits: AtomicU32,
}
impl Lut3dGpu {
    pub(crate) fn asset_key(&self) -> u64 {
        self.key
    }
    pub(super) fn for_views(
        d: &Device,
        q: &Queue,
        display: [&TextureView; 2],
        format: TextureFormat,
        asset: &CubeLut,
    ) -> Self {
        let n = asset.size;
        let extent = Extent3d {
            width: n,
            height: n,
            depth_or_array_layers: n,
        };
        // RGBA16Float supports linear filtering as a guaranteed core format
        // (does not need FLOAT32_FILTERABLE or adapter-specific features).
        let volume = d.create_texture(&TextureDescriptor {
            label: Some("display color LUT (RGB lattice)"),
            size: extent,
            mip_level_count: 1,
            sample_count: 1,
            dimension: TextureDimension::D3,
            format: TextureFormat::Rgba16Float,
            usage: TextureUsages::TEXTURE_BINDING | TextureUsages::COPY_DST,
            view_formats: &[],
        });
        // Queue::write_texture accepts tightly packed rows; the 256-byte alignment
        // rule applies to *encoder* buffer-to-texture copies, not queue uploads.
        q.write_texture(
            volume.as_image_copy(),
            bytemuck::cast_slice(&asset.pixels),
            TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(n * 8),
                rows_per_image: Some(n),
            },
            extent,
        );
        let view = volume.create_view(&Default::default());
        let sampler = d.create_sampler(&SamplerDescriptor {
            label: Some("3D LUT trilinear clamp"),
            min_filter: FilterMode::Linear,
            mag_filter: FilterMode::Linear,
            ..Default::default()
        });
        let initial = [
            asset.min[0],
            asset.min[1],
            asset.min[2],
            1.,
            asset.inv_span[0],
            asset.inv_span[1],
            asset.inv_span[2],
            0.,
        ];
        let params = d.create_buffer_init(&util::BufferInitDescriptor {
            label: Some("3D LUT domain/intensity"),
            contents: bytemuck::cast_slice(&initial),
            usage: BufferUsages::UNIFORM | BufferUsages::COPY_DST,
        });
        let module = d.create_shader_module(ShaderModuleDescriptor {
            label: Some("3D color LUT"),
            source: ShaderSource::Wgsl(include_str!("../../shaders/color_lut_3d.wgsl").into()),
        });
        let pipeline = d.create_render_pipeline(&RenderPipelineDescriptor {
            label: Some("display 3D LUT"),
            layout: None,
            vertex: VertexState {
                module: &module,
                entry_point: Some("vs_fullscreen"),
                buffers: &[],
                compilation_options: Default::default(),
            },
            fragment: Some(FragmentState {
                module: &module,
                entry_point: Some("fs_grade"),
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
        let groups = display.map(|src| {
            d.create_bind_group(&BindGroupDescriptor {
                label: Some("3D grading inputs"),
                layout: &layout,
                entries: &[
                    BindGroupEntry {
                        binding: 0,
                        resource: BindingResource::TextureView(src),
                    },
                    BindGroupEntry {
                        binding: 1,
                        resource: BindingResource::TextureView(&view),
                    },
                    BindGroupEntry {
                        binding: 2,
                        resource: BindingResource::Sampler(&sampler),
                    },
                    BindGroupEntry {
                        binding: 3,
                        resource: params.as_entire_binding(),
                    },
                ],
            })
        });
        Self {
            key: asset.key(),
            pipeline,
            groups,
            params,
            amount_bits: AtomicU32::new(1f32.to_bits()),
        }
    }
    pub(super) fn set_intensity(&self, q: &Queue, intensity: f32) {
        let amount = if intensity.is_finite() {
            intensity.clamp(0., 1.)
        } else {
            0.
        };
        if self.amount_bits.swap(amount.to_bits(), Ordering::Relaxed) != amount.to_bits() {
            q.write_buffer(&self.params, 12, bytemuck::bytes_of(&amount));
        }
    }
    pub(super) fn draw(
        &self,
        enc: &mut CommandEncoder,
        src: usize,
        out: &TextureView,
        stamp: Option<RenderPassTimestampWrites<'_>>,
    ) {
        let mut pass = enc.begin_render_pass(&RenderPassDescriptor {
            label: Some("display 3D LUT"),
            color_attachments: &[Some(RenderPassColorAttachment {
                view: out,
                resolve_target: None,
                depth_slice: None,
                ops: Operations {
                    load: LoadOp::Clear(Color::BLACK),
                    store: StoreOp::Store,
                },
            })],
            timestamp_writes: stamp,
            ..Default::default()
        });
        pass.set_pipeline(&self.pipeline);
        pass.set_bind_group(0, &self.groups[src], &[]);
        pass.draw(0..3, 0..1);
    }
}
