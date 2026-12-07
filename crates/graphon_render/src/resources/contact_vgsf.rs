//! Raw-resolution VGSF for the sun and the four ranked local contacts.
//! ID matching, not rank matching, protects temporal and spatial samples.
use super::frame_init::pipeline_layout;
use super::shadow_denoiser::{
    params_buffer, sampled, storage, uniform, GUIDE_FORMAT, MOMENTS_FORMAT, WORKGROUP,
};
use super::shadow_tiles::{self, ShadowTiles};
use super::{shader, RenderTargets};
use crate::{
    snapshot::ShadowDenoiserSettings,
    stage::{ComputeEncoder, FrameContext},
};
use wgpu::*;

pub(super) type Config = (ShadowDenoiserSettings, u32);
const FILTER: TextureFormat = TextureFormat::Rgba16Float;

fn array_entry(mut e: BindGroupLayoutEntry) -> BindGroupLayoutEntry {
    match &mut e.ty {
        BindingType::Texture { view_dimension, .. }
        | BindingType::StorageTexture { view_dimension, .. } => {
            *view_dimension = TextureViewDimension::D2Array
        }
        _ => unreachable!(),
    }
    e
}
fn make_texture(device: &Device, size: (u32, u32), layers: u32, format: TextureFormat) -> Texture {
    graphon_gfx::create_texture_with_sharing(
        device,
        &TextureDescriptor {
            label: Some("contact VGSF array"),
            size: Extent3d {
                width: size.0,
                height: size.1,
                depth_or_array_layers: layers,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: TextureDimension::D2,
            format,
            usage: TextureUsages::TEXTURE_BINDING
                | TextureUsages::STORAGE_BINDING
                | TextureUsages::COPY_DST,
            view_formats: &[],
        },
        graphon_gfx::device_has_async_compute(device),
    )
}
fn view(binding: u32, v: &TextureView) -> BindGroupEntry<'_> {
    BindGroupEntry {
        binding,
        resource: BindingResource::TextureView(v),
    }
}
fn buffer(binding: u32, b: &Buffer) -> BindGroupEntry<'_> {
    BindGroupEntry {
        binding,
        resource: b.as_entire_binding(),
    }
}

pub(super) struct ContactVgsf {
    pub(super) sun: TextureView,
    pub(super) local: TextureView,
    temporal: ComputePipeline,
    temporal_groups: [BindGroup; 2],
    spatial: ComputePipeline,
    copy: ComputePipeline,
    sparse: ComputePipeline,
    tiles: Option<ShadowTiles>,
    spatial_groups: [Vec<BindGroup>; 2],
    pack: ComputePipeline,
    pack_groups: [BindGroup; 2],
    size: (u32, u32),
    layers: u32,
    textures: Vec<Texture>,
}

impl ContactVgsf {
    pub(super) fn new(
        device: &Device,
        frame: &BindGroupLayout,
        rt: &RenderTargets,
        raw_sun: &TextureView,
        raw_local: &TextureView,
        rt_visibility: &TextureView,
        frame_params: &Buffer,
        size: (u32, u32),
        config: Config,
    ) -> Self {
        let (settings, locals) = config;
        let layers = 1 + locals.min(4);
        let float = TextureSampleType::Float { filterable: false };
        let uint = TextureSampleType::Uint;
        let module = shader(
            device,
            "contact VGSF",
            include_str!("../../../../shaders/contact_vgsf.wgsl"),
        );
        let layout = |entries: &[BindGroupLayoutEntry]| {
            device.create_bind_group_layout(&BindGroupLayoutDescriptor {
                label: Some("contact VGSF"),
                entries,
            })
        };
        let pipeline = |entry, l: &BindGroupLayout| {
            device.create_compute_pipeline(&ComputePipelineDescriptor {
                label: Some(entry),
                layout: Some(&pipeline_layout(device, &[Some(frame), Some(l)])),
                module: &module,
                entry_point: Some(entry),
                compilation_options: Default::default(),
                cache: None,
            })
        };
        let group = |layout: &BindGroupLayout, entries: &[BindGroupEntry]| {
            device.create_bind_group(&BindGroupDescriptor {
                label: Some("contact VGSF"),
                layout,
                entries,
            })
        };
        let temporal_layout = layout(&[
            sampled(0, TextureSampleType::Depth),
            sampled(1, float),
            sampled(2, uint),
            sampled(3, float),
            sampled(4, uint),
            sampled(5, uint),
            array_entry(sampled(6, uint)),
            array_entry(sampled(7, float)),
            array_entry(sampled(8, uint)),
            array_entry(storage(9, MOMENTS_FORMAT)),
            array_entry(storage(10, GUIDE_FORMAT)),
            uniform(11),
            uniform(12),
        ]);
        let spatial_layout = layout(&[
            uniform(12),
            array_entry(sampled(13, float)),
            array_entry(sampled(14, uint)),
            array_entry(storage(15, FILTER)),
            uniform(16),
            shadow_tiles::list_entry(19, true),
        ]);
        let pack_layout = layout(&[
            uniform(12),
            array_entry(sampled(13, float)),
            array_entry(sampled(14, uint)),
            uniform(16),
            storage(17, TextureFormat::R32Uint),
            storage(18, TextureFormat::Rgba32Uint),
        ]);
        let temporal = pipeline("cs_contact_temporal", &temporal_layout);
        let spatial = pipeline("cs_contact_atrous", &spatial_layout);
        let copy = pipeline("cs_contact_copy", &spatial_layout);
        let sparse = pipeline("cs_contact_sparse", &spatial_layout);
        let pack = pipeline("cs_contact_pack", &pack_layout);
        let mut textures = Vec::new();
        let mut allocate = |format, layers, array| {
            let texture = make_texture(device, size, layers, format);
            let view = if array {
                shadow_tiles::array_view(&texture)
            } else {
                texture.create_view(&Default::default())
            };
            textures.push(texture);
            view
        };
        let moments: [TextureView; 2] =
            std::array::from_fn(|_| allocate(MOMENTS_FORMAT, layers, true));
        let guides: [TextureView; 2] =
            std::array::from_fn(|_| allocate(GUIDE_FORMAT, layers, true));
        let iterations = if settings.spatial {
            settings.atrous_iterations as usize
        } else {
            0
        };
        let tiles = (settings.adaptive_tiles && iterations > 0).then(|| {
            ShadowTiles::new(
                device,
                size,
                layers,
                iterations as u32,
                true,
                true,
                settings.max_history == 2,
                &moments,
            )
        });
        let dummy = graphon_gfx::create_buffer_with_sharing(
            device,
            &BufferDescriptor {
                label: Some("contact VGSF dense dummy list"),
                size: 16,
                usage: BufferUsages::STORAGE,
                mapped_at_creation: true,
            },
            graphon_gfx::device_has_async_compute(device),
        );
        dummy.unmap();
        let filtered: Vec<_> = (0..iterations.min(2))
            .map(|_| allocate(FILTER, layers, true))
            .collect();
        let sun = allocate(TextureFormat::R32Uint, 1, false);
        let local = allocate(TextureFormat::Rgba32Uint, 1, false);
        let config = params_buffer(
            device,
            [
                settings.max_history,
                layers,
                settings.local_source_radius.to_bits(),
                u32::from(settings.penumbra_aware),
            ],
        );
        let temporal_groups = std::array::from_fn(|i| {
            group(
                &temporal_layout,
                &[
                    view(0, &rt.depth),
                    view(1, &rt.gbuffer1),
                    view(2, &rt.mask),
                    view(3, &rt.velocity),
                    view(4, raw_sun),
                    view(5, raw_local),
                    view(6, rt_visibility),
                    view(7, &moments[1 - i]),
                    view(8, &guides[1 - i]),
                    view(9, &moments[i]),
                    view(10, &guides[i]),
                    buffer(11, frame_params),
                    buffer(12, &config),
                ],
            )
        });
        let spatial_groups = std::array::from_fn(|i| {
            (0..iterations)
                .map(|k| {
                    let params = params_buffer(
                        device,
                        [
                            1 << k,
                            u32::from(k == 0),
                            settings.variance_sensitivity.to_bits(),
                            settings.normal_sharpness.to_bits(),
                        ],
                    );
                    let input = if k == 0 {
                        &moments[i]
                    } else {
                        &filtered[(k - 1) % 2]
                    };
                    group(
                        &spatial_layout,
                        &[
                            buffer(12, &config),
                            view(13, input),
                            view(14, &guides[i]),
                            view(15, &filtered[k % 2]),
                            buffer(16, &params),
                            buffer(19, tiles.as_ref().map_or(&dummy, |t| t.list(k))),
                        ],
                    )
                })
                .collect()
        });
        let pack_params = params_buffer(device, [0, u32::from(iterations == 0), 0, 0]);
        let pack_groups = std::array::from_fn(|i| {
            let input = if iterations == 0 {
                &moments[i]
            } else {
                &filtered[(iterations - 1) % 2]
            };
            group(
                &pack_layout,
                &[
                    buffer(12, &config),
                    view(13, input),
                    view(14, &guides[i]),
                    buffer(16, &pack_params),
                    view(17, &sun),
                    view(18, &local),
                ],
            )
        });
        Self {
            sun,
            local,
            temporal,
            temporal_groups,
            spatial,
            copy,
            sparse,
            tiles,
            spatial_groups,
            pack,
            pack_groups,
            size,
            layers,
            textures,
        }
    }
    // Native compute may not encode lazy texture initialization. Seed all
    // subresources on graphics before the first C0 submission.
    pub(super) fn tile_budget(&self) -> Option<&Texture> {
        self.tiles.as_ref().map(|t| t.budget_texture())
    }

    pub(super) fn init_shared(&self, device: &Device, encoder: &mut CommandEncoder) {
        let textures = self
            .textures
            .iter()
            .chain(self.tiles.iter().map(|t| t.budget_texture()));
        super::shadow_tiles::zero_textures(device, encoder, textures);
    }

    pub(super) fn run<E: ComputeEncoder>(&self, ctx: &mut FrameContext<E>) {
        let i = (ctx.frame_index % 2) as usize;
        let frame = ctx.resources.frame_group_compute();
        let dispatch = |ctx: &mut FrameContext<E>,
                        label: &str,
                        pipeline: &ComputePipeline,
                        group: &BindGroup,
                        layers: u32| {
            let stamp = ctx.gpu_stamp_compute(label);
            let mut pass = ctx.encoder.begin_compute_pass(&ComputePassDescriptor {
                label: Some(label),
                timestamp_writes: stamp,
            });
            pass.set_pipeline(pipeline);
            pass.set_bind_group(0, frame, &[]);
            pass.set_bind_group(1, group, &[]);
            pass.dispatch_workgroups(
                self.size.0.div_ceil(WORKGROUP),
                self.size.1.div_ceil(WORKGROUP),
                layers,
            );
        };
        dispatch(
            ctx,
            "contact VGSF temporal",
            &self.temporal,
            &self.temporal_groups[i],
            self.layers,
        );
        if let Some(tiles) = &self.tiles {
            let stamp = ctx.gpu_stamp_compute("contact VGSF tile classify");
            tiles.classify(ctx.encoder, i, stamp);
        }
        for (iteration, group) in self.spatial_groups[i].iter().enumerate() {
            if let Some(tiles) = &self.tiles {
                let compact_stamp = ctx.gpu_stamp_compute("contact VGSF tile compact");
                let args_stamp = ctx.gpu_stamp_compute("contact VGSF tile indirect args");
                tiles.compact(ctx.encoder, iteration, compact_stamp, args_stamp);
                dispatch(
                    ctx,
                    "contact VGSF copy inactive tiles",
                    &self.copy,
                    group,
                    self.layers,
                );
                let stamp = ctx.gpu_stamp_compute("contact VGSF sparse atrous");
                let mut pass = ctx.encoder.begin_compute_pass(&ComputePassDescriptor {
                    label: Some("contact VGSF sparse atrous"),
                    timestamp_writes: stamp,
                });
                pass.set_pipeline(&self.sparse);
                pass.set_bind_group(0, frame, &[]);
                pass.set_bind_group(1, group, &[]);
                pass.dispatch_workgroups_indirect(tiles.args(iteration), 0);
            } else {
                dispatch(
                    ctx,
                    "contact VGSF atrous",
                    &self.spatial,
                    group,
                    self.layers,
                );
            }
        }
        dispatch(
            ctx,
            "contact VGSF pack",
            &self.pack,
            &self.pack_groups[i],
            1,
        );
    }
}
