//! Compute work recorded at the head of sky_bake, before IBL and probe capture.
use super::cloud_thickness::{Consumer, GpuMap, Variant};
use crate::resources::{SKY_BAKE_HEIGHT, SKY_BAKE_WIDTH};
use crate::stage::FrameContext;
use wgpu::*;

pub(crate) const SOURCE: &str = concat!(
    include_str!("../../../../shaders/atmosphere.wgsl"),
    "\n",
    include_str!("../../../../shaders/aurora.wgsl"),
    include_str!("../../../../shaders/cloud_layer.wgsl")
);
pub(crate) type Inputs = [[f32; 4]; 10];

struct Kernel {
    pipeline: ComputePipeline,
    group: BindGroup,
    size: [u32; 3],
    thickness: Option<Variant>,
}
impl Kernel {
    fn run(
        &self,
        encoder: &mut CommandEncoder,
        map: Option<&GpuMap>,
        timestamp_writes: Option<ComputePassTimestampWrites<'_>>,
    ) {
        let mut pass = encoder.begin_compute_pass(&ComputePassDescriptor {
            timestamp_writes,
            ..Default::default()
        });
        if let Some(variant) = &self.thickness {
            variant.bind(&mut pass, &self.pipeline, map);
        } else {
            pass.set_pipeline(&self.pipeline);
        }
        pass.set_bind_group(0, &self.group, &[]);
        pass.dispatch_workgroups(
            self.size[0].div_ceil(8),
            self.size[1].div_ceil(8),
            self.size[2],
        );
    }
}

fn table(
    d: &Device,
    label: &str,
    [width, height, depth_or_array_layers]: [u32; 3],
    volume: bool,
) -> TextureView {
    d.create_texture(&TextureDescriptor {
        label: Some(label),
        size: Extent3d {
            width,
            height,
            depth_or_array_layers,
        },
        dimension: if volume {
            TextureDimension::D3
        } else {
            TextureDimension::D2
        },
        mip_level_count: 1,
        sample_count: 1,
        format: TextureFormat::Rgba16Float,
        usage: TextureUsages::STORAGE_BINDING
            | TextureUsages::TEXTURE_BINDING
            | TextureUsages::COPY_SRC,
        view_formats: &[],
    })
    .create_view(&Default::default())
}
pub(crate) fn aerial_layout(d: &Device) -> BindGroupLayout {
    let mut entries: Vec<BindGroupLayoutEntry> = [0, 1]
        .map(|binding| BindGroupLayoutEntry {
            binding,
            visibility: ShaderStages::FRAGMENT,
            ty: BindingType::Texture {
                sample_type: TextureSampleType::Float { filterable: true },
                view_dimension: TextureViewDimension::D3,
                multisampled: false,
            },
            count: None,
        })
        .into_iter()
        .collect();
    entries.push(BindGroupLayoutEntry {
        binding: 2,
        visibility: ShaderStages::FRAGMENT,
        ty: BindingType::Texture {
            sample_type: TextureSampleType::Float { filterable: false },
            view_dimension: TextureViewDimension::D2,
            multisampled: false,
        },
        count: None,
    });
    entries.push(BindGroupLayoutEntry {
        binding: 3,
        visibility: ShaderStages::FRAGMENT,
        ty: BindingType::Buffer {
            ty: BufferBindingType::Uniform,
            has_dynamic_offset: false,
            min_binding_size: BufferSize::new(64),
        },
        count: None,
    });
    for binding in [4, 5] {
        let mut entry = entries[2];
        entry.binding = binding;
        entry.ty = BindingType::Texture {
            sample_type: TextureSampleType::Float { filterable: true },
            view_dimension: TextureViewDimension::D2,
            multisampled: false,
        };
        entries.push(entry);
    }
    d.create_bind_group_layout(&BindGroupLayoutDescriptor {
        label: Some("aerial perspective"),
        entries: &entries,
    })
}

fn uniform_zeroed(d: &Device, label: &str, size: u64) -> Buffer {
    // WebGPU guarantees zero-initialization of buffers before first GPU read.
    d.create_buffer(&BufferDescriptor {
        label: Some(label),
        size,
        usage: BufferUsages::UNIFORM | BufferUsages::COPY_DST,
        mapped_at_creation: false,
    })
}

fn aerial_group(
    d: &Device,
    pipeline: &RenderPipeline,
    l: &TextureView,
    t: &TextureView,
    cloud_s: &TextureView,
    sky: &TextureView,
    aux: &TextureView,
    cloud_fog: &Buffer,
) -> BindGroup {
    d.create_bind_group(&BindGroupDescriptor {
        label: Some("aerial transport"),
        layout: &pipeline.get_bind_group_layout(2),
        entries: &[
            BindGroupEntry {
                binding: 0,
                resource: BindingResource::TextureView(l),
            },
            BindGroupEntry {
                binding: 1,
                resource: BindingResource::TextureView(t),
            },
            BindGroupEntry {
                binding: 2,
                resource: BindingResource::TextureView(cloud_s),
            },
            BindGroupEntry {
                binding: 3,
                resource: cloud_fog.as_entire_binding(),
            },
            BindGroupEntry {
                binding: 4,
                resource: BindingResource::TextureView(sky),
            },
            BindGroupEntry {
                binding: 5,
                resource: BindingResource::TextureView(aux),
            },
        ],
    })
}
pub(crate) fn neutral(d: &Device, pipeline: &RenderPipeline) -> BindGroup {
    let v = table(d, "inactive air", [1; 3], true);
    let dummy_cloud = d
        .create_texture(&TextureDescriptor {
            label: Some("neutral cloud scatter"),
            size: Extent3d {
                width: 1,
                height: 1,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: TextureDimension::D2,
            format: TextureFormat::Rgba16Float,
            usage: TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        })
        .create_view(&Default::default());
    let zero_params = uniform_zeroed(d, "neutral cloud fog", 64);
    aerial_group(
        d,
        pipeline,
        &v,
        &v,
        &dummy_cloud,
        &dummy_cloud,
        &dummy_cloud,
        &zero_params,
    )
}

fn neutral_cloud_placeholder(d: &Device) -> TextureView {
    d.create_texture(&TextureDescriptor {
        label: Some("initial cloud scatter placeholder"),
        size: Extent3d {
            width: 1,
            height: 1,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: TextureDimension::D2,
        format: TextureFormat::Rgba16Float,
        usage: TextureUsages::TEXTURE_BINDING,
        view_formats: &[],
    })
    .create_view(&Default::default())
}

pub(crate) struct Atmosphere {
    uniform: Buffer,
    kernels: [Kernel; 5],
    pub(crate) group: BindGroup,
    pub(crate) optical: TextureView,
    pub(super) cover: [TextureView; 2],
    pub(crate) sky_lut: TextureView,
    l_view: TextureView,
    t_view: TextureView,
    fog_cloud_buf: Buffer,
    dummy_cloud: TextureView,
    last_fog_cloud: Option<[[f32; 4]; 4]>,
    pending: Inputs,
    committed: Option<Inputs>,
}
impl Atmosphere {
    pub(crate) fn new(d: &Device, target: &TextureView, fog: &RenderPipeline) -> Self {
        let module = d.create_shader_module(ShaderModuleDescriptor {
            label: Some("atmosphere"),
            source: ShaderSource::Wgsl(super::cloud_thickness::shader(SOURCE, false).into()),
        });
        let uniform = d.create_buffer(&BufferDescriptor {
            label: Some("atmosphere inputs"),
            size: std::mem::size_of::<Inputs>() as u64,
            usage: BufferUsages::UNIFORM | BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let sampler = d.create_sampler(&SamplerDescriptor {
            mag_filter: FilterMode::Linear,
            min_filter: FilterMode::Linear,
            ..Default::default()
        });
        let optical = table(d, "sun transmittance", [256, 64, 1], false);
        let multi = table(d, "multiple scattering", [32, 32, 1], false);
        let sky = table(d, "sky view", [192, 108, 1], false);
        let size = [64, 32, 32];
        let l = table(d, "air radiance", size, true);
        let t = table(d, "air transmission", size, true);
        let kernel = |name: &str, size, views: &[(u32, &TextureView)]| {
            let (pipeline, thickness) = if name == "panorama" {
                let (pipeline, variant) = Variant::new(d, Consumer::Panorama);
                (pipeline, Some(variant))
            } else {
                let pipeline = d.create_compute_pipeline(&ComputePipelineDescriptor {
                    label: Some(name),
                    layout: None,
                    module: &module,
                    entry_point: Some(name),
                    compilation_options: Default::default(),
                    cache: None,
                });
                (pipeline, None)
            };
            let mut entries = vec![BindGroupEntry {
                binding: 0,
                resource: uniform.as_entire_binding(),
            }];
            if name != "transmittance" {
                entries.push(BindGroupEntry {
                    binding: 2,
                    resource: BindingResource::Sampler(&sampler),
                });
            }
            for &(binding, view) in views {
                entries.push(BindGroupEntry {
                    binding,
                    resource: BindingResource::TextureView(view),
                });
            }
            let group = d.create_bind_group(&BindGroupDescriptor {
                label: Some(name),
                layout: &pipeline.get_bind_group_layout(0),
                entries: &entries,
            });
            Kernel {
                thickness,
                pipeline,
                group,
                size,
            }
        };
        let cover =
            std::array::from_fn(|_| table(d, "secondary cloud cover", [512, 256, 1], false));
        let kernels = [
            kernel("transmittance", [256, 64, 1], &[(1, &optical)]),
            kernel("multiple", [32, 32, 1], &[(1, &multi), (3, &optical)]),
            kernel(
                "sky_lut",
                [192, 108, 1],
                &[(1, &sky), (3, &optical), (4, &multi)],
            ),
            kernel(
                "aerial",
                size,
                &[(3, &optical), (4, &multi), (6, &l), (7, &t)],
            ),
            kernel(
                "panorama",
                [SKY_BAKE_WIDTH, SKY_BAKE_HEIGHT, 1],
                &[
                    (1, target),
                    (3, &optical),
                    (5, &sky),
                    (8, &cover[0]),
                    (9, &cover[1]),
                ],
            ),
        ];
        let fog_cloud_buf = uniform_zeroed(d, "atmosphere cloud fog params", 64);
        let dummy_cloud = neutral_cloud_placeholder(d);
        let group = aerial_group(
            d,
            fog,
            &l,
            &t,
            &dummy_cloud,
            &sky,
            &dummy_cloud,
            &fog_cloud_buf,
        );
        Self {
            uniform,
            kernels,
            group,
            optical,
            cover,
            sky_lut: sky,
            l_view: l,
            t_view: t,
            fog_cloud_buf,
            dummy_cloud,
            last_fog_cloud: Some([[0.0; 4]; 4]),
            pending: Default::default(),
            committed: None,
        }
    }
    pub(crate) fn prepare(&mut self, q: &Queue, inputs: Inputs, d: &Device, map: Option<&GpuMap>) {
        self.kernels[4].thickness.as_mut().unwrap().prepare(d, map);
        self.pending = inputs;
        if self.committed != Some(inputs) {
            q.write_buffer(&self.uniform, 0, bytemuck::bytes_of(&inputs));
        }
    }
    pub(crate) fn rebind_clouds(
        &mut self,
        d: &Device,
        fog: &RenderPipeline,
        cloud_s: Option<(&TextureView, &TextureView)>,
    ) {
        let (cs, aux) = cloud_s.unwrap_or((&self.dummy_cloud, &self.dummy_cloud));
        self.group = aerial_group(
            d,
            fog,
            &self.l_view,
            &self.t_view,
            cs,
            &self.sky_lut,
            aux,
            &self.fog_cloud_buf,
        );
    }

    pub(crate) fn write_fog_cloud(
        &mut self,
        q: &Queue,
        air: crate::atmosphere::AtmosphereSnapshot,
        active: bool,
    ) {
        let (base, thickness, limit) = air.volume();
        let data = [
            [
                base,
                thickness,
                air.sea_level_m,
                if active { 1.0 } else { 0.0 },
            ],
            [limit, air.moisture, 0., 0.],
            self.pending[8],
            self.pending[9],
        ];
        if self.last_fog_cloud != Some(data) {
            q.write_buffer(&self.fog_cloud_buf, 0, bytemuck::bytes_of(&data));
            self.last_fog_cloud = Some(data);
        }
    }

    pub(crate) fn invalidate(&mut self) {
        self.committed = None;
    }
    pub(crate) fn commit(&mut self) {
        self.committed = Some(self.pending);
    }
}
pub(super) fn bake(ctx: &mut FrameContext) {
    let a = ctx.resources.atmosphere.as_ref().unwrap();
    if ctx.resources.sky_bake_hash == Some(ctx.resources.sky_plan.panorama_key)
        && a.committed == Some(a.pending)
    {
        ctx.note_skip("atmosphere unchanged");
        return;
    }
    if a.committed.is_none_or(|old| old[0] != a.pending[0]) {
        let stamp = ctx.gpu_stamp_compute("atmosphere transmittance");
        a.kernels[0].run(ctx.encoder, None, stamp);
        let stamp = ctx.gpu_stamp_compute("atmosphere multiple scattering");
        a.kernels[1].run(ctx.encoder, None, stamp);
    }
    if a.committed.is_none_or(|old| old[..4] != a.pending[..4]) {
        let stamp = ctx.gpu_stamp_compute("atmosphere directional sky");
        a.kernels[2].run(ctx.encoder, None, stamp);
        let stamp = ctx.gpu_stamp_compute("atmosphere aerial perspective");
        a.kernels[3].run(ctx.encoder, None, stamp);
    }
    let map = ctx.resources.cloud_thickness.as_ref();
    if let Some(clouds) = &ctx.resources.clouds {
        let n = clouds.panorama_updates();
        if n > 0 {
            let stamp = ctx.gpu_stamp_compute(if n == 1 {
                "cloud panorama: 1 sample"
            } else {
                "cloud panorama: 2 samples"
            });
            clouds.panorama(ctx.encoder, map, stamp);
        }
    }
    let stamp = ctx.gpu_stamp_compute("sky panorama composite");
    a.kernels[4].run(ctx.encoder, map.filter(|_| a.pending[5][3] < 2.5), stamp);
    ctx.side_effects.sky_bake_hash = Some(ctx.resources.sky_plan.panorama_key);
}
