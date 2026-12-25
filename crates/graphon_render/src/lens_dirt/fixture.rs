use half::f16;
use wgpu::{util::DeviceExt, *};

pub(super) struct Fixture {
    pub d: Device,
    pub q: Queue,
    pub stock: RenderPipeline,
    pub g0: BindGroup,
    pub g1: BindGroup,
    pub low: Texture,
    pub same: Texture,
    pub dst: Texture,
}
impl Fixture {
    pub fn new(w: u32, h: u32, format: TextureFormat, timing: bool) -> Self {
        let inst = Instance::new(InstanceDescriptor {
            backends: Backends::VULKAN,
            ..InstanceDescriptor::new_without_display_handle()
        });
        let a = pollster::block_on(inst.request_adapter(&RequestAdapterOptions {
            power_preference: PowerPreference::HighPerformance,
            force_fallback_adapter: false,
            ..Default::default()
        }))
        .unwrap();
        let info = a.get_info();
        assert_ne!(info.device_type, DeviceType::Cpu);
        println!("adapter={} {:?} {}", info.name, info.backend, info.driver);
        let mut features = Features::empty();
        if timing {
            features |= Features::TIMESTAMP_QUERY;
        }
        if format == TextureFormat::Rg11b10Ufloat {
            features |= Features::RG11B10UFLOAT_RENDERABLE;
        }
        let (d, q) = pollster::block_on(a.request_device(&DeviceDescriptor {
            required_features: features,
            ..Default::default()
        }))
        .unwrap();
        let make = |width, height| {
            d.create_texture(&TextureDescriptor {
                label: None,
                size: Extent3d {
                    width,
                    height,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: TextureDimension::D2,
                format,
                usage: TextureUsages::TEXTURE_BINDING
                    | TextureUsages::RENDER_ATTACHMENT
                    | TextureUsages::COPY_SRC
                    | TextureUsages::COPY_DST,
                view_formats: &[],
            })
        };
        let low = make((w / 2).max(1), (h / 2).max(1));
        let same = make(w, h);
        let dst = make(w, h);
        let stock_src =
            crate::resources::resolve_imports(include_str!("../../../../shaders/bloom.wgsl"));
        let m = d.create_shader_module(ShaderModuleDescriptor {
            label: Some("stock bloom reference"),
            source: ShaderSource::Wgsl(stock_src.into()),
        });
        let mut post = [0f32; 256];
        post[3] = 1.;
        let buf = d.create_buffer_init(&util::BufferInitDescriptor {
            label: None,
            contents: bytemuck::cast_slice(&post),
            usage: BufferUsages::UNIFORM,
        });
        // Explicit layouts are shareable with the fused variant, unlike auto layouts.
        let frame_layout = d.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: None,
            entries: &[BindGroupLayoutEntry {
                binding: 5,
                visibility: ShaderStages::FRAGMENT,
                ty: BindingType::Buffer {
                    ty: BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            }],
        });
        let texture_entry = |binding| BindGroupLayoutEntry {
            binding,
            visibility: ShaderStages::FRAGMENT,
            ty: BindingType::Texture {
                sample_type: TextureSampleType::Float { filterable: true },
                view_dimension: TextureViewDimension::D2,
                multisampled: false,
            },
            count: None,
        };
        let bloom_layout = d.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: None,
            entries: &[
                texture_entry(0),
                texture_entry(1),
                BindGroupLayoutEntry {
                    binding: 2,
                    visibility: ShaderStages::FRAGMENT,
                    ty: BindingType::Sampler(SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });
        let pl = d.create_pipeline_layout(&PipelineLayoutDescriptor {
            label: None,
            bind_group_layouts: &[Some(&frame_layout), Some(&bloom_layout)],
            immediate_size: 0,
        });
        let stock = d.create_render_pipeline(&RenderPipelineDescriptor {
            label: None,
            layout: Some(&pl),
            vertex: VertexState {
                module: &m,
                entry_point: Some("vs_fullscreen"),
                buffers: &[],
                compilation_options: Default::default(),
            },
            fragment: Some(FragmentState {
                module: &m,
                entry_point: Some("fs_bloom_up"),
                targets: &[Some(ColorTargetState {
                    format,
                    blend: None,
                    write_mask: ColorWrites::ALL,
                })],
                compilation_options: Default::default(),
            }),
            primitive: PrimitiveState::default(),
            depth_stencil: None,
            multisample: Default::default(),
            multiview_mask: None,
            cache: None,
        });
        let g0 = d.create_bind_group(&BindGroupDescriptor {
            label: None,
            layout: &frame_layout,
            entries: &[BindGroupEntry {
                binding: 5,
                resource: buf.as_entire_binding(),
            }],
        });
        let lv = low.create_view(&Default::default());
        let sv = same.create_view(&Default::default());
        let s = d.create_sampler(&SamplerDescriptor {
            min_filter: FilterMode::Linear,
            mag_filter: FilterMode::Linear,
            ..Default::default()
        });
        let g1 = d.create_bind_group(&BindGroupDescriptor {
            label: None,
            layout: &bloom_layout,
            entries: &[
                BindGroupEntry {
                    binding: 0,
                    resource: BindingResource::TextureView(&lv),
                },
                BindGroupEntry {
                    binding: 1,
                    resource: BindingResource::TextureView(&sv),
                },
                BindGroupEntry {
                    binding: 2,
                    resource: BindingResource::Sampler(&s),
                },
            ],
        });
        Self {
            d,
            q,
            stock,
            g0,
            g1,
            low,
            same,
            dst,
        }
    }
    pub fn fill(&self, t: &Texture, c: [f32; 4]) {
        let packed = t.format() == TextureFormat::Rg11b10Ufloat;
        let v = c.map(|f| f16::from_f32(f).to_bits());
        let px = if packed {
            (u32::from(v[0] >> 4) | u32::from(v[1] >> 4) << 11 | u32::from(v[2] >> 5) << 22)
                .to_le_bytes()
                .to_vec()
        } else {
            bytemuck::cast_slice(&v).to_vec()
        };
        self.q.write_texture(
            t.as_image_copy(),
            &px.repeat((t.width() * t.height()) as usize),
            TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(t.width() * px.len() as u32),
                rows_per_image: None,
            },
            t.size(),
        );
    }
    pub fn stock_draw(
        &self,
        e: &mut CommandEncoder,
        t: &TextureView,
        stamp: Option<RenderPassTimestampWrites<'_>>,
    ) {
        let mut p = e.begin_render_pass(&RenderPassDescriptor {
            label: None,
            color_attachments: &[Some(RenderPassColorAttachment {
                view: t,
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
        p.set_pipeline(&self.stock);
        p.set_bind_group(0, &self.g0, &[]);
        p.set_bind_group(1, &self.g1, &[]);
        p.draw(0..3, 0..1);
    }
    pub fn buffer(&self, size: u64, usage: BufferUsages) -> Buffer {
        self.d.create_buffer(&BufferDescriptor {
            label: None,
            size,
            usage,
            mapped_at_creation: false,
        })
    }
    pub fn bytes(&self, b: &Buffer) -> Vec<u8> {
        let (tx, rx) = std::sync::mpsc::channel();
        b.slice(..)
            .map_async(MapMode::Read, move |r| tx.send(r).unwrap());
        self.d.poll(PollType::wait_indefinitely()).unwrap();
        rx.recv().unwrap().unwrap();
        let v = b.slice(..).get_mapped_range().unwrap().to_vec();
        b.unmap();
        v
    }
    pub fn read(&self) -> Vec<[f32; 4]> {
        let t = &self.dst;
        let n = t.format().block_copy_size(None).unwrap();
        let pitch = (t.width() * n).div_ceil(256) * 256;
        let buf = self.buffer(
            u64::from(t.height() * pitch),
            BufferUsages::MAP_READ | BufferUsages::COPY_DST,
        );
        let mut e = self.d.create_command_encoder(&Default::default());
        e.copy_texture_to_buffer(
            t.as_image_copy(),
            TexelCopyBufferInfo {
                buffer: &buf,
                layout: TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(pitch),
                    rows_per_image: None,
                },
            },
            t.size(),
        );
        self.q.submit([e.finish()]);
        self.bytes(&buf)
            .chunks_exact(pitch as usize)
            .flat_map(|r| {
                r[..(t.width() * n) as usize]
                    .chunks_exact(n as usize)
                    .map(|p| {
                        if n == 4 {
                            let w = u32::from_le_bytes(p.try_into().unwrap());
                            return [
                                ((w & 2047) << 4) as u16,
                                (((w >> 11) & 2047) << 4) as u16,
                                ((w >> 22) << 5) as u16,
                                f16::ONE.to_bits(),
                            ]
                            .map(|v| f16::from_bits(v).to_f32());
                        }
                        std::array::from_fn(|i| {
                            f16::from_le_bytes([p[2 * i], p[2 * i + 1]]).to_f32()
                        })
                    })
            })
            .collect()
    }
}
