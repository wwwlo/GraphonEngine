use super::CubeLut;
use crate::optical_mix::{OpticalViews, SLOTS, Samples};
use std::sync::atomic::{AtomicU32, Ordering};
use wgpu::{util::DeviceExt, *};

pub(crate) struct Lut3dGpu {
    keys: [Option<u64>; SLOTS],
    resident: OpticalViews,
    pipeline: RenderPipeline,
    display: [TextureView; 2],
    groups: [BindGroup; 2],
    sampler: Sampler,
    params: Buffer,
    amount_bits: [AtomicU32; SLOTS],
}
impl Lut3dGpu {
    pub(crate) fn asset_key(&self) -> u64 {
        self.keys[0].unwrap_or_default()
    }
    fn upload(d: &Device, q: &Queue, asset: &CubeLut) -> TextureView {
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
        volume.create_view(&Default::default())
    }
    #[cfg(test)]
    pub(super) fn for_views(
        d: &Device,
        q: &Queue,
        display: [&TextureView; 2],
        format: TextureFormat,
        asset: &CubeLut,
    ) -> Self {
        Self::for_mix(d, q, display, format, &Samples::from_pairs([(asset, 1.)]))
    }

    pub(crate) fn for_mix(
        d: &Device,
        q: &Queue,
        display: [&TextureView; 2],
        format: TextureFormat,
        assets: &Samples<'_, CubeLut>,
    ) -> Self {
        let sampler = d.create_sampler(&SamplerDescriptor {
            label: Some("3D LUT trilinear clamp"),
            min_filter: FilterMode::Linear,
            mag_filter: FilterMode::Linear,
            ..Default::default()
        });
        let initial = Self::uniforms(assets);
        let params = d.create_buffer_init(&util::BufferInitDescriptor {
            label: Some("3D LUT domains and profile weights"),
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
        let mut resident = OpticalViews::default();
        let display = display.map(Clone::clone);
        let groups = Self::groups(
            d,
            &pipeline,
            &params,
            &sampler,
            &display,
            resident.bind(assets, CubeLut::key, |a| Self::upload(d, q, a)),
        );
        Self {
            keys: assets.keys(CubeLut::key),
            resident,
            pipeline,
            display,
            groups,
            sampler,
            params,
            amount_bits: initial[0].map(|x| AtomicU32::new(x.to_bits())),
        }
    }

    fn uniforms(assets: &Samples<'_, CubeLut>) -> [[f32; 4]; 9] {
        let mut u = [[0.; 4]; 9];
        u[0] = assets.weights();
        for (i, s) in assets.entries.iter().enumerate() {
            if let Some((a, _)) = s {
                u[1 + i][..3].copy_from_slice(&a.min);
                u[5 + i][..3].copy_from_slice(&a.inv_span);
            }
        }
        u
    }
    fn groups(
        d: &Device,
        p: &RenderPipeline,
        params: &Buffer,
        sampler: &Sampler,
        display: &[TextureView; 2],
        views: [&TextureView; SLOTS],
    ) -> [BindGroup; 2] {
        let layout = p.get_bind_group_layout(0);
        std::array::from_fn(|i| {
            d.create_bind_group(&BindGroupDescriptor {
                label: Some("weighted 3D grading inputs"),
                layout: &layout,
                entries: &[
                    BindGroupEntry {
                        binding: 0,
                        resource: BindingResource::TextureView(&display[i]),
                    },
                    BindGroupEntry {
                        binding: 1,
                        resource: BindingResource::TextureView(views[0]),
                    },
                    BindGroupEntry {
                        binding: 2,
                        resource: BindingResource::Sampler(sampler),
                    },
                    BindGroupEntry {
                        binding: 3,
                        resource: params.as_entire_binding(),
                    },
                    BindGroupEntry {
                        binding: 4,
                        resource: BindingResource::TextureView(views[1]),
                    },
                    BindGroupEntry {
                        binding: 5,
                        resource: BindingResource::TextureView(views[2]),
                    },
                    BindGroupEntry {
                        binding: 6,
                        resource: BindingResource::TextureView(views[3]),
                    },
                ],
            })
        })
    }
    pub(crate) fn update_mix(
        &mut self,
        d: &Device,
        q: &Queue,
        assets: &Samples<'_, CubeLut>,
        intensity: f32,
    ) {
        let keys = assets.keys(CubeLut::key);
        if self.keys != keys {
            self.groups = Self::groups(
                d,
                &self.pipeline,
                &self.params,
                &self.sampler,
                &self.display,
                self.resident
                    .bind(assets, CubeLut::key, |a| Self::upload(d, q, a)),
            );
            self.keys = keys;
            q.write_buffer(
                &self.params,
                16,
                bytemuck::cast_slice(&Self::uniforms(assets)[1..]),
            );
        }
        self.set_weights(q, assets.weights().map(|w| w * intensity.clamp(0., 1.)));
    }
    fn set_weights(&self, q: &Queue, weights: [f32; 4]) {
        let mut changed = false;
        for (cached, amount) in self.amount_bits.iter().zip(weights) {
            changed |= cached.swap(amount.to_bits(), Ordering::Relaxed) != amount.to_bits();
        }
        if changed {
            q.write_buffer(&self.params, 0, bytemuck::cast_slice(&weights));
        }
    }
    #[cfg(test)]
    pub(super) fn set_intensity(&self, q: &Queue, intensity: f32) {
        self.set_weights(
            q,
            [
                if intensity.is_finite() {
                    intensity.clamp(0., 1.)
                } else {
                    0.
                },
                0.,
                0.,
                0.,
            ],
        );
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
