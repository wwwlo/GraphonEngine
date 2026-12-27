//! Universal Shader Graph volume runtime.
//! Local FogVolume nodes assigned to SgKind::Volume are rendered by a
//! depth-aware fullscreen raymarch. Row-major 2D slice atlases are repacked
//! to native texture_3d resources and cached by texture generation.

use super::*;
mod transport;
use std::collections::HashMap;

pub(crate) struct VolumeVariant {
    pub(crate) uid: u64,
    pub(crate) static_key: u64,
    pub(crate) identity_hash: u64,
    pub(crate) pipeline: Option<RenderPipeline>,
    segment: Option<transport::Pipelines>,
    pub(crate) error: Option<String>,
}

pub(crate) struct VolumeDraw {
    pub(crate) variant: usize,
    pub(crate) group: BindGroup,
    pub(crate) replay: bool,
}

struct VolumeTextureGpu {
    generation: u64,
    _texture: Texture,
    view: TextureView,
}

pub(crate) struct VolumeRuntime {
    pub(crate) variants: Vec<VolumeVariant>,
    pub(crate) draws: Vec<VolumeDraw>,
    // Draw slots retain their uniform buffers across frames; ordinary parameter
    // changes must not allocate new GPU buffers on every volume draw.
    buffer_pool: Vec<(Buffer, Buffer)>,
    layout: BindGroupLayout,
    sampler: Sampler,
    textures: HashMap<(u32, u32, u32), VolumeTextureGpu>,
    segment_cache: Option<transport::SegmentCache>,
}

impl VolumeRuntime {
    pub(crate) fn new(device: &Device) -> Self {
        let layout = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("sg volume group"),
            entries: &[
                BindGroupLayoutEntry {
                    binding: 0,
                    visibility: ShaderStages::FRAGMENT,
                    ty: BindingType::Texture {
                        sample_type: TextureSampleType::Depth,
                        view_dimension: TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                BindGroupLayoutEntry {
                    binding: 1,
                    visibility: ShaderStages::FRAGMENT,
                    ty: BindingType::Texture {
                        sample_type: TextureSampleType::Float { filterable: true },
                        view_dimension: TextureViewDimension::D3,
                        multisampled: false,
                    },
                    count: None,
                },
                BindGroupLayoutEntry {
                    binding: 2,
                    visibility: ShaderStages::FRAGMENT,
                    ty: BindingType::Sampler(SamplerBindingType::Filtering),
                    count: None,
                },
                BindGroupLayoutEntry {
                    binding: 3,
                    visibility: ShaderStages::FRAGMENT,
                    ty: BindingType::Buffer {
                        ty: BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: BufferSize::new(96),
                    },
                    count: None,
                },
                BindGroupLayoutEntry {
                    binding: 4,
                    visibility: ShaderStages::FRAGMENT,
                    ty: BindingType::Buffer {
                        ty: BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: BufferSize::new(SG_PARAMS_PAGE_BYTES as u64),
                    },
                    count: None,
                },
                BindGroupLayoutEntry {
                    binding: 5,
                    visibility: ShaderStages::FRAGMENT,
                    ty: BindingType::Texture {
                        sample_type: TextureSampleType::Depth,
                        view_dimension: TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                BindGroupLayoutEntry {
                    binding: 6,
                    visibility: ShaderStages::FRAGMENT,
                    ty: BindingType::Sampler(SamplerBindingType::Comparison),
                    count: None,
                },
                BindGroupLayoutEntry {
                    binding: 7,
                    visibility: ShaderStages::FRAGMENT,
                    ty: BindingType::Texture {
                        sample_type: TextureSampleType::Depth,
                        view_dimension: TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
            ],
        });
        let sampler = device.create_sampler(&SamplerDescriptor {
            label: Some("sg volume sampler"),
            address_mode_u: AddressMode::ClampToEdge,
            address_mode_v: AddressMode::ClampToEdge,
            address_mode_w: AddressMode::ClampToEdge,
            mag_filter: FilterMode::Linear,
            min_filter: FilterMode::Linear,
            mipmap_filter: wgpu::MipmapFilterMode::Nearest,
            ..Default::default()
        });
        Self {
            variants: Vec::new(),
            draws: Vec::new(),
            buffer_pool: Vec::new(),
            layout,
            sampler,
            textures: HashMap::new(),
            segment_cache: transport::SegmentCache::new(device),
        }
    }

    fn ensure_variant(
        &mut self,
        device: &Device,
        frame_layout: &BindGroupLayout,
        entry: &crate::snapshot::SgFrameGraph,
        fns: &[crate::snapshot::SgFnGraph],
        custom: &crate::shader_graph::SgCustomParams,
    ) -> usize {
        let static_key = crate::shader_graph::ShaderGraph::static_hash_of(&entry.statics);
        if let Some(i) = self.variants.iter().position(|v| {
            v.uid == entry.uid
                && v.static_key == static_key
                && v.identity_hash == entry.identity_hash
        }) {
            return i;
        }
        let label = format!("sg volume {}@{static_key:x}", entry.uid);
        let mut error = None;
        let mut pipeline = None;
        let mut segment = None;
        let fns = crate::snapshot::FrameFnSource(fns);
        match crate::shader_graph::template_for(crate::shader_graph::SgKind::Volume).and_then(
            |(template, _)| {
                crate::shader_graph::fragment_source_with(
                    template,
                    &entry.graph,
                    &entry.statics,
                    &fns,
                    custom,
                )
                .map_err(|e| e.to_string())
            },
        ) {
            Ok(source) => match crate::shader_code::parse_and_validate(&source) {
                Err(e) => error = Some(e),
                Ok(ir) => {
                    let module = device.create_shader_module(ShaderModuleDescriptor {
                        label: Some(&label),
                        source: ShaderSource::Wgsl(resolve_imports(&source).into()),
                    });
                    let guard = device.push_error_scope(wgpu::ErrorFilter::Validation);
                    let color_blend = BlendState {
                        color: BlendComponent {
                            src_factor: BlendFactor::One,
                            dst_factor: BlendFactor::OneMinusSrcAlpha,
                            operation: BlendOperation::Add,
                        },
                        alpha: BlendComponent {
                            src_factor: BlendFactor::One,
                            dst_factor: BlendFactor::OneMinusSrcAlpha,
                            operation: BlendOperation::Add,
                        },
                    };
                    let mask_blend = BlendState {
                        color: BlendComponent {
                            src_factor: BlendFactor::One,
                            dst_factor: BlendFactor::One,
                            operation: BlendOperation::Max,
                        },
                        alpha: BlendComponent {
                            src_factor: BlendFactor::One,
                            dst_factor: BlendFactor::One,
                            operation: BlendOperation::Max,
                        },
                    };
                    let targets = &[
                        Some(ColorTargetState {
                            format: gbuffer_spec::light_buffer_format(),
                            blend: Some(color_blend),
                            write_mask: ColorWrites::ALL,
                        }),
                        Some(ColorTargetState {
                            format: TextureFormat::R8Unorm,
                            blend: Some(mask_blend),
                            write_mask: ColorWrites::RED,
                        }),
                    ];
                    let p = device.create_render_pipeline(&RenderPipelineDescriptor {
                        label: Some(&label),
                        layout: Some(&super::frame_init::pipeline_layout(
                            device,
                            &[Some(frame_layout), Some(&self.layout)],
                        )),
                        vertex: super::frame_init::fullscreen_vertex_state(&module),
                        fragment: Some(FragmentState {
                            module: &module,
                            entry_point: Some("fs_volume"),
                            targets,
                            compilation_options: Default::default(),
                        }),
                        primitive: PrimitiveState::default(),
                        depth_stencil: None,
                        multisample: MultisampleState::default(),
                        multiview_mask: None,
                        cache: None,
                    });
                    if let Some(e) = captured_validation_error(device, guard) {
                        error = Some(e);
                    } else {
                        pipeline = Some(p);
                        segment = self.segment_cache.as_ref().and_then(|cache| {
                            cache.pipelines(
                                device,
                                frame_layout,
                                &self.layout,
                                &source,
                                &ir,
                                targets,
                            )
                        });
                    }
                }
            },
            Err(e) => error = Some(e),
        }
        if let Some(e) = &error {
            log::warn!("{label}: {e}");
        }
        let variant = VolumeVariant {
            uid: entry.uid,
            static_key,
            identity_hash: entry.identity_hash,
            pipeline,
            segment,
            error,
        };
        // One active identity per graph UID. Replace the stale pipeline when
        // graph structure/statics change rather than growing an unbounded
        // history of pipelines on each edit in the Shader Graph editor.
        if let Some(i) = self.variants.iter().position(|v| v.uid == entry.uid) {
            self.variants[i] = variant;
            i
        } else {
            self.variants.push(variant);
            self.variants.len() - 1
        }
    }

    fn ensure_texture<'a>(
        textures: &'a mut HashMap<(u32, u32, u32), VolumeTextureGpu>,
        device: &Device,
        queue: &Queue,
        library: &crate::textures::TextureLibrary,
        layer: u32,
        atlas: [u32; 2],
    ) -> &'a TextureView {
        let layer = if (layer as usize) < library.len() {
            layer
        } else {
            0
        };
        let cols = atlas[0].clamp(1, 64).min(crate::textures::TEXTURE_SIZE);
        let rows = atlas[1]
            .clamp(1, 64)
            .min(crate::textures::TEXTURE_SIZE)
            .min((256 / cols).max(1));
        let key = (layer, cols, rows);
        let generation = library.generation(layer as usize);
        let stale = textures
            .get(&key)
            .is_none_or(|t| t.generation != generation);
        if stale {
            let asset = library.asset(layer as usize);
            let tile_w = crate::textures::TEXTURE_SIZE / cols;
            let tile_h = crate::textures::TEXTURE_SIZE / rows;
            let depth = cols * rows;
            // Keep every RGBA channel: VolumeTexture exposes R, G, B and A
            // independently in Shader Graph, not just the density R channel.
            let (packed, stride) =
                pack_rgba_volume_atlas(&asset.rgba, crate::textures::TEXTURE_SIZE, cols, rows);
            let size = Extent3d {
                width: tile_w,
                height: tile_h,
                depth_or_array_layers: depth,
            };
            let texture = device.create_texture(&TextureDescriptor {
                label: Some("sg volume texture3d"),
                size,
                mip_level_count: 1,
                sample_count: 1,
                dimension: TextureDimension::D3,
                format: TextureFormat::Rgba8Unorm,
                usage: TextureUsages::TEXTURE_BINDING | TextureUsages::COPY_DST,
                view_formats: &[],
            });
            queue.write_texture(
                TexelCopyTextureInfo {
                    texture: &texture,
                    mip_level: 0,
                    origin: Origin3d::ZERO,
                    aspect: TextureAspect::All,
                },
                &packed,
                TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(stride as u32),
                    rows_per_image: Some(tile_h),
                },
                size,
            );
            let view = texture.create_view(&TextureViewDescriptor {
                label: Some("sg volume texture3d view"),
                dimension: Some(TextureViewDimension::D3),
                ..Default::default()
            });
            textures.insert(
                key,
                VolumeTextureGpu {
                    generation,
                    _texture: texture,
                    view,
                },
            );
        }
        &textures.get(&key).expect("volume texture inserted").view
    }

    fn prepare(
        &mut self,
        device: &Device,
        queue: &Queue,
        frame_layout: &BindGroupLayout,
        depth: &TextureView,
        sun_shadow_atlas: &TextureView,
        point_shadow_atlas: &TextureView,
        shadow_sampler: &Sampler,
        size: (u32, u32),
        full_size: (u32, u32),
        snapshot: &crate::snapshot::RenderSnapshot,
    ) {
        self.draws.clear();
        for volume in snapshot
            .fog_volumes
            .iter()
            .filter(|v| snapshot.local_fog_enabled && v.shader != 0)
            .take(crate::snapshot::MAX_FOG_VOLUMES)
        {
            let Some(graph) = snapshot
                .volume_graphs
                .iter()
                .find(|g| g.uid == volume.shader)
            else {
                continue;
            };
            let variant = self.ensure_variant(
                device,
                frame_layout,
                graph,
                &snapshot.fn_graphs,
                &snapshot.custom_params.layout,
            );
            if self.variants[variant].pipeline.is_none() {
                continue;
            }
            let layer = volume.texture_layer.unwrap_or(0);
            let atlas = if volume.texture_layer.is_some() {
                volume.atlas
            } else {
                [1, 1]
            };
            let view = Self::ensure_texture(
                &mut self.textures,
                device,
                queue,
                &snapshot.textures,
                layer,
                atlas,
            );
            let slot = self.draws.len();
            if self.buffer_pool.len() == slot {
                self.buffer_pool.push((
                    uniform_buffer(device, "sg volume params", 96),
                    uniform_buffer(
                        device,
                        "sg volume graph params",
                        SG_PARAMS_PAGE_BYTES as u64,
                    ),
                ));
            }
            let (params, sg_params) = &self.buffer_pool[slot];
            let mut words = [0.0f32; 24];
            words[0..16].copy_from_slice(&volume.world_to_local.to_cols_array());
            words[16..20].copy_from_slice(&[
                volume.tint.x,
                volume.tint.y,
                volume.tint.z,
                volume.density.max(0.0),
            ]);
            words[20..24].copy_from_slice(&[
                volume.steps.clamp(4, 64) as f32,
                match volume.shape {
                    crate::snapshot::VolumeShape::Sphere => 0.0,
                    crate::snapshot::VolumeShape::Box => 1.0,
                },
                volume.shadow_steps.min(8) as f32,
                volume.shadow_distance.clamp(0.1, 100.0),
            ]);
            queue.write_buffer(&params, 0, &f32_bytes(&words));
            queue.write_buffer(sg_params, 0, &f32_bytes(&graph.params_page));
            let group = device.create_bind_group(&BindGroupDescriptor {
                label: Some("sg volume draw"),
                layout: &self.layout,
                entries: &[
                    BindGroupEntry {
                        binding: 0,
                        resource: BindingResource::TextureView(depth),
                    },
                    BindGroupEntry {
                        binding: 1,
                        resource: BindingResource::TextureView(view),
                    },
                    BindGroupEntry {
                        binding: 2,
                        resource: BindingResource::Sampler(&self.sampler),
                    },
                    BindGroupEntry {
                        binding: 3,
                        resource: params.as_entire_binding(),
                    },
                    BindGroupEntry {
                        binding: 4,
                        resource: sg_params.as_entire_binding(),
                    },
                    BindGroupEntry {
                        binding: 5,
                        resource: BindingResource::TextureView(sun_shadow_atlas),
                    },
                    BindGroupEntry {
                        binding: 6,
                        resource: BindingResource::Sampler(shadow_sampler),
                    },
                    BindGroupEntry {
                        binding: 7,
                        resource: BindingResource::TextureView(point_shadow_atlas),
                    },
                ],
            });
            // At most one full-resolution segment cache per renderer. Later draws
            // retain the original blend order and never allocate a cache per volume.
            let replay = slot == 0
                && self.variants[variant].segment.is_some()
                && self.segment_cache.as_mut().is_some_and(|cache| {
                    cache.ready(
                        device,
                        queue,
                        snapshot,
                        graph,
                        volume,
                        &words,
                        snapshot.textures.generation(
                            if (layer as usize) < snapshot.textures.len() {
                                layer as usize
                            } else {
                                0
                            },
                        ),
                        self.variants[variant].static_key,
                        size,
                        full_size,
                    )
                });
            self.draws.push(VolumeDraw {
                variant,
                group,
                replay,
            });
        }
        if self
            .draws
            .first()
            .is_none_or(|d| self.variants[d.variant].segment.is_none())
        {
            if let Some(cache) = &mut self.segment_cache {
                cache.reset();
            }
        }
    }

    pub(crate) fn readback(&self, label: &str) -> Option<(Texture, TextureFormat, (u32, u32))> {
        self.segments()?.0.readback(label)
    }

    pub(crate) fn segments(
        &self,
    ) -> Option<(
        &transport::SegmentTextures,
        &RenderPipeline,
        &RenderPipeline,
    )> {
        let first = self.draws.first().filter(|d| d.replay)?;
        let p = self.variants.get(first.variant)?.segment.as_ref()?;
        let images = self.segment_cache.as_ref()?.images.as_ref()?;
        Some((images, &p.record, &p.apply))
    }
}

// Row-major RGBA atlas to row-padded Texture3D upload. Each 2D tile becomes
// one Z slice, with the original four channels preserved byte-for-byte.
fn pack_rgba_volume_atlas(
    source: &[u8],
    atlas_side: u32,
    cols: u32,
    rows: u32,
) -> (Vec<u8>, usize) {
    let tile_w = atlas_side / cols;
    let tile_h = atlas_side / rows;
    let row_bytes = tile_w as usize * 4;
    let align = wgpu::COPY_BYTES_PER_ROW_ALIGNMENT as usize;
    let stride = row_bytes.div_ceil(align) * align;
    let image_stride = stride * tile_h as usize;
    let mut packed = vec![0u8; image_stride * (cols * rows) as usize];
    for z in 0..cols * rows {
        let sx = (z % cols) * tile_w;
        let sy = (z / cols) * tile_h;
        for y in 0..tile_h {
            let src = (((sy + y) * atlas_side + sx) * 4) as usize;
            let dst = z as usize * image_stride + y as usize * stride;
            packed[dst..dst + row_bytes].copy_from_slice(&source[src..src + row_bytes]);
        }
    }
    (packed, stride)
}

#[cfg(test)]
mod volume_atlas_tests {
    use super::pack_rgba_volume_atlas;

    #[test]
    fn rgba_atlas_to_3d_preserves_all_channels_and_slice_order() {
        let side = 4u32;
        let cols = 2u32;
        let rows = 2u32;
        let mut atlas = vec![0u8; (side * side * 4) as usize];
        for y in 0..side {
            for x in 0..side {
                let at = ((y * side + x) * 4) as usize;
                atlas[at..at + 4].copy_from_slice(&[
                    x as u8,
                    y as u8,
                    (x ^ y) as u8,
                    255 - (x + y) as u8,
                ]);
            }
        }

        let (packed, stride) = pack_rgba_volume_atlas(&atlas, side, cols, rows);
        assert_eq!(stride, 256);
        let tile = side / cols;
        for z in 0..cols * rows {
            for y in 0..tile {
                for x in 0..tile {
                    let source_x = (z % cols) * tile + x;
                    let source_y = (z / cols) * tile + y;
                    let src = ((source_y * side + source_x) * 4) as usize;
                    let dst =
                        z as usize * stride * tile as usize + y as usize * stride + x as usize * 4;
                    assert_eq!(&packed[dst..dst + 4], &atlas[src..src + 4]);
                }
            }
        }
    }
}

fn f32_bytes(values: &[f32]) -> Vec<u8> {
    let mut out = Vec::with_capacity(values.len() * 4);
    for v in values {
        out.extend_from_slice(&v.to_ne_bytes());
    }
    out
}

pub(crate) fn prepare_volume_runtime(
    resources: &mut FrameResources,
    device: &Device,
    queue: &Queue,
    snapshot: &crate::snapshot::RenderSnapshot,
) {
    let FrameResources {
        volume_runtime,
        bgl_frame,
        rt,
        shadow_atlas_view,
        point_shadow_atlas_view,
        comparison_sampler,
        ..
    } = resources;
    volume_runtime.prepare(
        device,
        queue,
        bgl_frame,
        &rt.depth,
        shadow_atlas_view,
        point_shadow_atlas_view,
        comparison_sampler,
        rt.size,
        rt.full_size,
        snapshot,
    );
}
