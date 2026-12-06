//! Separate full-resolution contact visibility, combined after CSM resolve.
use super::contact_filter::{ContactFilter, FilterTargets};
use super::depth_bounds::{BoundsGroups, BoundsPipelines};
use super::frame_init::{fullscreen_vertex_state, pipeline_layout};
use super::*;
use crate::stage::{fullscreen_draw, FrameContext};
use wgpu::util::DeviceExt;

const FORMAT: TextureFormat = TextureFormat::R8Unorm;

pub(crate) struct ContactShadows {
    params: Buffer,
    excluded_casters: Buffer,
    trace_layout: BindGroupLayout,
    combine_layout: BindGroupLayout,
    trace_pipeline: RenderPipeline,
    hybrid_sun: RayPipeline<RenderPipeline>,
    hybrid_local: RayPipeline<RenderPipeline>,
    combine_pipeline: RenderPipeline,
    targets: Option<Targets>,
    combine: [BindGroup; 2],
    ssr_bounds: BoundsGroups,
    local_pipeline: RenderPipeline,
    bounds_pipelines: BoundsPipelines,
    filter: ContactFilter,
    classifier: TileClassifier,
}

struct Targets {
    _texture: Texture,
    mask: TextureView,
    trace: BindGroup,
    contact_bounds: BoundsGroups,
    bounds_size: (u32, u32),
    divisor: u32,
    hierarchical: bool,
    filter: FilterTargets,
    tiles: TileList,
}

fn texture_entry(binding: u32, sample_type: TextureSampleType) -> BindGroupLayoutEntry {
    BindGroupLayoutEntry {
        binding,
        visibility: ShaderStages::FRAGMENT,
        ty: BindingType::Texture {
            sample_type,
            view_dimension: TextureViewDimension::D2,
            multisampled: false,
        },
        count: None,
    }
}

impl Targets {
    fn new(
        device: &Device,
        rt: &RenderTargets,
        params: &Buffer,
        excluded_casters: &Buffer,
        proxies: &Buffer,
        trace: &BindGroupLayout,
        bounds: &BoundsPipelines,
        classifier: &TileClassifier,
        divisor: u32,
        hierarchical: bool,
        filter: &ContactFilter,
        blue_noise: &TextureView,
    ) -> Self {
        let bounds_texture = super::depth_bounds::DepthBounds::new(
            device,
            if hierarchical { rt.size } else { (1, 1) },
        );
        let raw_extent = super::contact_filter::raw_size(rt.size, divisor);
        let (texture, mask) = rt_texture(
            device,
            "contact shadow visibility",
            FORMAT,
            raw_extent,
            TextureUsages::empty(),
        );
        let filter = filter.targets(device, rt, &mask, raw_extent);
        let tiles = classifier.targets(device, &rt.depth, raw_extent);
        let trace = device.create_bind_group(&BindGroupDescriptor {
            label: Some("contact shadow trace inputs"),
            layout: trace,
            entries: &[
                BindGroupEntry {
                    binding: 0,
                    resource: BindingResource::TextureView(&rt.depth),
                },
                BindGroupEntry {
                    binding: 1,
                    resource: BindingResource::TextureView(&rt.gbuffer1),
                },
                BindGroupEntry {
                    binding: 2,
                    resource: params.as_entire_binding(),
                },
                BindGroupEntry {
                    binding: 4,
                    resource: BindingResource::TextureView(&bounds_texture.view),
                },
                BindGroupEntry {
                    binding: 6,
                    resource: BindingResource::TextureView(blue_noise),
                },
                BindGroupEntry {
                    binding: 7,
                    resource: BindingResource::TextureView(&rt.mask),
                },
                BindGroupEntry {
                    binding: 8,
                    resource: excluded_casters.as_entire_binding(),
                },
                BindGroupEntry {
                    binding: 9,
                    resource: proxies.as_entire_binding(),
                },
                BindGroupEntry {
                    binding: 10,
                    resource: tiles.coords.as_entire_binding(),
                },
            ],
        });
        Self {
            _texture: texture,
            mask,
            trace,
            contact_bounds: bounds.groups(device, &bounds_texture, &rt.depth),
            bounds_size: bounds_texture.size,
            divisor,
            hierarchical,
            filter,
            tiles,
        }
    }
}

fn combine_groups(
    device: &Device,
    rt: &RenderTargets,
    combine: &BindGroupLayout,
) -> [BindGroup; 2] {
    std::array::from_fn(|i| {
        let csm = if i == 0 {
            &rt.csm_hist_a
        } else {
            &rt.csm_hist_b
        };
        device.create_bind_group(&BindGroupDescriptor {
            label: Some("contact shadow combine input"),
            layout: combine,
            entries: &[
                BindGroupEntry {
                    binding: 3,
                    resource: BindingResource::TextureView(&rt.contact_sun),
                },
                BindGroupEntry {
                    binding: 5,
                    resource: BindingResource::TextureView(csm),
                },
            ],
        })
    })
}

impl ContactShadows {
    pub(crate) fn new(
        device: &Device,
        frame: &BindGroupLayout,
        native: Option<&BindGroupLayout>,
        rt: &RenderTargets,
        _blue_noise: &TextureView,
        _proxies: &Buffer,
    ) -> Self {
        let params = uniform_buffer(device, "contact shadow params", 32);
        let excluded_casters = device.create_buffer(&BufferDescriptor {
            label: Some("contact shadow excluded casters"),
            size: ((MAX_INSTANCES + 1) * 4) as u64,
            usage: BufferUsages::STORAGE | BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let trace_layout = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("contact shadow trace layout"),
            entries: &[
                texture_entry(0, TextureSampleType::Depth),
                texture_entry(1, TextureSampleType::Float { filterable: false }),
                BindGroupLayoutEntry {
                    binding: 2,
                    visibility: ShaderStages::FRAGMENT,
                    ty: BindingType::Buffer {
                        ty: BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: BufferSize::new(32),
                    },
                    count: None,
                },
                texture_entry(4, TextureSampleType::Float { filterable: false }),
                texture_entry(6, TextureSampleType::Float { filterable: false }),
                texture_entry(7, TextureSampleType::Uint),
                BindGroupLayoutEntry {
                    binding: 8,
                    visibility: ShaderStages::FRAGMENT,
                    ty: BindingType::Buffer {
                        ty: BufferBindingType::Storage { read_only: true },
                        has_dynamic_offset: false,
                        min_binding_size: BufferSize::new(4),
                    },
                    count: None,
                },
                BindGroupLayoutEntry {
                    binding: 9,
                    visibility: ShaderStages::FRAGMENT,
                    ty: BindingType::Buffer {
                        ty: BufferBindingType::Storage { read_only: true },
                        has_dynamic_offset: false,
                        min_binding_size: BufferSize::new(16),
                    },
                    count: None,
                },
                BindGroupLayoutEntry {
                    binding: 10,
                    visibility: ShaderStages::VERTEX,
                    ty: BindingType::Buffer {
                        ty: BufferBindingType::Storage { read_only: true },
                        has_dynamic_offset: false,
                        min_binding_size: BufferSize::new(8),
                    },
                    count: None,
                },
            ],
        });
        let combine_layout = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("contact shadow combine layout"),
            entries: &[
                texture_entry(3, TextureSampleType::Float { filterable: false }),
                texture_entry(5, TextureSampleType::Float { filterable: false }),
            ],
        });
        let module = shader(
            device,
            "contact shadows",
            include_str!("../../../../shaders/contact_shadows.wgsl"),
        );
        let pipeline = |label, entry, layout, blend, format| {
            device.create_render_pipeline(&RenderPipelineDescriptor {
                label: Some(label),
                layout: Some(&pipeline_layout(device, &[Some(frame), Some(layout)])),
                vertex: VertexState {
                    entry_point: Some(if entry == "fs_contact_combine" {
                        "vs_fullscreen"
                    } else {
                        "vs_contact_tile"
                    }),
                    ..fullscreen_vertex_state(&module)
                },
                fragment: Some(FragmentState {
                    module: &module,
                    entry_point: Some(entry),
                    targets: &[Some(ColorTargetState {
                        format,
                        blend,
                        write_mask: ColorWrites::ALL,
                    })],
                    compilation_options: Default::default(),
                }),
                primitive: PrimitiveState::default(),
                depth_stencil: None,
                multisample: MultisampleState::default(),
                multiview_mask: None,
                cache: None,
            })
        };
        let trace_pipeline = pipeline(
            "contact shadow trace",
            "fs_contact_trace",
            &trace_layout,
            None,
            FORMAT,
        );
        let combine_pipeline = pipeline(
            "contact shadow combine",
            "fs_contact_combine",
            &combine_layout,
            None,
            FORMAT,
        );
        let local_pipeline = pipeline(
            "local contact shadows",
            "fs_contact_local",
            &trace_layout,
            None,
            TextureFormat::Rgba16Uint,
        );
        // Compile the triangle/native variant lazily, using the common RT
        // shader cache and the same scene arena as GI/SSR/PT.
        let ray_shader = RayShader::new(device, "hybrid contact shadows", &Self::hybrid_source());
        let ray_layout = pipeline_layout(
            device,
            &crate::raytracing::hardware::trace_layouts(frame, &trace_layout, native),
        );
        let hybrid_sun = RayPipeline::fullscreen_with_vertex(
            device,
            "hybrid contact sun",
            ray_shader.clone(),
            ray_layout.clone(),
            "fs_contact_trace",
            "vs_contact_tile",
            &[FORMAT],
        );
        let hybrid_local = RayPipeline::fullscreen_with_vertex(
            device,
            "hybrid contact local",
            ray_shader,
            ray_layout,
            "fs_contact_local",
            "vs_contact_tile",
            &[TextureFormat::Rgba16Uint],
        );
        let bounds_pipelines = BoundsPipelines::new(device);
        let classifier = TileClassifier::new(device);
        let filter = ContactFilter::new(device, frame);
        let combine = combine_groups(device, rt, &combine_layout);
        let ssr_bounds = bounds_pipelines.groups(device, &rt.ssr_bounds, &rt.depth_merged);
        Self {
            params,
            excluded_casters,
            trace_layout,
            combine_layout,
            trace_pipeline,
            hybrid_sun,
            hybrid_local,
            combine_pipeline,
            targets: None,
            combine,
            ssr_bounds,
            local_pipeline,
            bounds_pipelines,
            filter,
            classifier,
        }
    }

    pub(crate) fn hybrid_source() -> String {
        let src = include_str!("../../../../shaders/contact_shadows.wgsl");
        let fallback = include_str!("../../../../shaders/contact_hybrid.wgsl");
        format!(
            "#import \"triangle_query.wgsl\"\n{}",
            src.replace(
                "@group(0) @binding(1) var<uniform> contact_lights: array<PointLight, CONTACT_LIGHT_CAP>;",
                "",
            )
            .replace("contact_lights[", "point_lights[")
            .replace(
                "fn contact_rt_miss(_p: vec3f, _n: vec3f, _l: vec3f, _length: f32, _strength: f32) -> f32 { return 1.0; }",
                fallback,
            )
        )
    }

    pub(crate) fn prewarm_hybrid(&self, local: bool, sun: bool) {
        if sun {
            let _ = self.hybrid_sun.prewarm(true);
        }
        if local {
            let _ = self.hybrid_local.prewarm(true);
        }
    }

    pub(crate) fn params(&self) -> &Buffer {
        &self.params
    }

    pub(crate) fn excluded_casters(&self) -> &Buffer {
        &self.excluded_casters
    }

    /// The G-buffer object hash is 24 bits. If two IDs collide, a casting
    /// object takes precedence so a collision never removes its shadow.
    pub(crate) fn exclusion_words(snapshot: &crate::snapshot::RenderSnapshot) -> Vec<u32> {
        if !snapshot.shadows_enabled || !snapshot.shadows.contact.enabled {
            return vec![0];
        }
        let mut flags = std::collections::BTreeMap::new();
        for inst in snapshot.instances.iter().take(MAX_INSTANCES) {
            let hash = crate::stage::object_id_hash(inst.object_id);
            flags
                .entry(hash)
                .and_modify(|casts| *casts |= inst.cast_shadows)
                .or_insert(inst.cast_shadows);
        }
        let mut words = vec![0];
        words.extend(
            flags
                .into_iter()
                .filter_map(|(id, casts)| (!casts).then_some(id)),
        );
        words[0] = (words.len() - 1) as u32;
        words
    }

    pub(crate) fn filter_params(&self) -> &Buffer {
        self.filter.params()
    }

    pub(crate) fn prepare_filter(
        &mut self,
        snapshot: &crate::snapshot::RenderSnapshot,
        frame_index: u64,
        reset: bool,
        exclusions: &[u32],
    ) -> [f32; 4] {
        self.filter
            .prepare(snapshot, frame_index, reset, exclusions)
    }

    pub(crate) fn rebuild_targets(
        &mut self,
        device: &Device,
        rt: &RenderTargets,
        _blue_noise: &TextureView,
        _proxies: &Buffer,
    ) {
        self.filter.invalidate();
        self.targets = None;
        self.combine = combine_groups(device, rt, &self.combine_layout);
        self.ssr_bounds = self
            .bounds_pipelines
            .groups(device, &rt.ssr_bounds, &rt.depth_merged);
    }

    pub(crate) fn ensure_active(
        &mut self,
        device: &Device,
        rt: &RenderTargets,
        blue_noise: &TextureView,
        proxies: &Buffer,
        snapshot: &crate::snapshot::RenderSnapshot,
    ) {
        let settings = snapshot.shadows.contact.sanitized();
        let active = settings.active(snapshot);
        if !active {
            if self.targets.take().is_some() {
                self.filter.invalidate();
            }
            return;
        }
        if self.targets.as_ref().is_some_and(|t| {
            t.divisor == settings.trace_divisor && t.hierarchical == settings.hierarchical
        }) {
            return;
        }
        self.filter.invalidate();
        self.targets = Some(Targets::new(
            device,
            rt,
            &self.params,
            &self.excluded_casters,
            proxies,
            &self.trace_layout,
            &self.bounds_pipelines,
            &self.classifier,
            settings.trace_divisor,
            settings.hierarchical,
            &self.filter,
            blue_noise,
        ));
    }

    pub(crate) fn trace(ctx: &mut FrameContext) {
        let resources = ctx.resources;
        let contact = &resources.contact_shadows;
        let Some(targets) = contact.targets.as_ref() else {
            return;
        };
        let has_sun = ctx.snapshot.sun.is_some_and(|sun| sun.intensity > 0.0);
        let local = ctx.snapshot.shadows.contact.max_local_lights > 0
            && ctx
                .snapshot
                .lights
                .iter()
                .any(|light| light.contact[0] > 0.0);
        if ctx.snapshot.shadows.contact.hierarchical && (has_sun || local) {
            contact
                .bounds_pipelines
                .run(ctx.encoder, &targets.contact_bounds, targets.bounds_size);
        }
        let stamp = ctx.gpu_stamp_compute("contact tile classification");
        contact.classifier.run(ctx.encoder, &targets.tiles, stamp);
        let hybrid = crate::stage::needs_contact_hybrid(ctx.snapshot);
        Self::draw_tiles(ctx, true, local, hybrid);
        Self::draw_tiles(ctx, false, has_sun, hybrid);
    }

    fn draw_tiles(ctx: &mut FrameContext, local: bool, active: bool, hybrid: bool) {
        let r = ctx.resources;
        let c = &r.contact_shadows;
        let Some(targets) = c.targets.as_ref() else {
            return;
        };
        let (label, view, clear) = if local {
            (
                "local contact shadows",
                &targets.filter.raw_local,
                wgpu::Color::TRANSPARENT,
            )
        } else {
            ("contact shadow trace", &targets.mask, wgpu::Color::WHITE)
        };
        let pipeline = active.then(|| match (local, hybrid) {
            (true, true) => c.hybrid_local.get(true),
            (false, true) => c.hybrid_sun.get(true),
            (true, false) => &c.local_pipeline,
            (false, false) => &c.trace_pipeline,
        });
        let stamp = ctx.gpu_stamp(label);
        let mut pass = ctx.encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some(label),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(clear),
                    store: wgpu::StoreOp::Store,
                },
                depth_slice: None,
            })],
            depth_stencil_attachment: None,
            timestamp_writes: stamp,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        if let Some(pipeline) = pipeline {
            pass.set_pipeline(pipeline);
            pass.set_bind_group(0, r.frame_group(), &[]);
            pass.set_bind_group(1, &targets.trace, &[]);
            if hybrid {
                if let Some(native) = &r.native_rt {
                    pass.set_bind_group(2, &native.group, &[]);
                }
            }
            pass.draw_indirect(&targets.tiles.args, 0);
        }
    }

    pub(crate) fn resolve(ctx: &mut FrameContext) {
        let contact = &ctx.resources.contact_shadows;
        if let Some(targets) = contact.targets.as_ref() {
            contact.filter.run(ctx, &targets.filter);
        } else {
            ContactFilter::clear(ctx);
        }
    }

    pub(crate) fn build_ssr_bounds(ctx: &mut FrameContext) {
        let contact = &ctx.resources.contact_shadows;
        contact.bounds_pipelines.run(
            ctx.encoder,
            &contact.ssr_bounds,
            ctx.resources.rt.ssr_bounds.size,
        );
    }

    pub(crate) fn combine(ctx: &mut FrameContext) {
        let resources = ctx.resources;
        let contact = &resources.contact_shadows;
        let parity = (ctx.frame_index % 2) as usize;
        let target = if parity == 0 {
            &resources.rt.shadow_hist_a
        } else {
            &resources.rt.shadow_hist_b
        };
        let stamp = ctx.gpu_stamp("contact shadow combine");
        fullscreen_draw(
            ctx.encoder,
            resources,
            "contact shadow combine",
            &contact.combine_pipeline,
            &contact.combine[parity],
            target,
            wgpu::LoadOp::Clear(wgpu::Color::WHITE),
            stamp,
        );
    }
}

const TILE: u32 = 8;

struct TileClassifier {
    layout: BindGroupLayout,
    pipeline: ComputePipeline,
}

struct TileList {
    coords: Buffer,
    args: Buffer,
    group: BindGroup,
    dispatch: (u32, u32),
}

impl TileClassifier {
    fn new(device: &Device) -> Self {
        let storage = |binding, size| BindGroupLayoutEntry {
            binding,
            visibility: ShaderStages::COMPUTE,
            ty: BindingType::Buffer {
                ty: BufferBindingType::Storage { read_only: false },
                has_dynamic_offset: false,
                min_binding_size: BufferSize::new(size),
            },
            count: None,
        };
        let layout = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("contact tile classification"),
            entries: &[
                BindGroupLayoutEntry {
                    visibility: ShaderStages::COMPUTE,
                    ..texture_entry(0, TextureSampleType::Depth)
                },
                storage(1, 8),
                storage(2, 16),
            ],
        });
        let module = shader(
            device,
            "contact tile classification",
            include_str!("../../../../shaders/contact_tiles.wgsl"),
        );
        let pipeline = device.create_compute_pipeline(&ComputePipelineDescriptor {
            label: Some("contact tile classification"),
            layout: Some(&pipeline_layout(device, &[Some(&layout)])),
            module: &module,
            entry_point: Some("cs_contact_tiles"),
            compilation_options: Default::default(),
            cache: None,
        });
        Self { layout, pipeline }
    }

    fn targets(&self, device: &Device, depth: &TextureView, size: (u32, u32)) -> TileList {
        let dispatch = (size.0.div_ceil(TILE), size.1.div_ceil(TILE));
        // Header stores raw resolution; at most one entry per workgroup.
        let mut words = vec![0u32; ((dispatch.0 * dispatch.1 + 1) * 2) as usize];
        words[0] = size.0;
        words[1] = size.1;
        let coords = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("contact compact tile coordinates"),
            contents: &words
                .iter()
                .flat_map(|word| word.to_le_bytes())
                .collect::<Vec<_>>(),
            usage: BufferUsages::STORAGE,
        });
        let args = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("contact tile draw indirect args"),
            contents: &[6, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0],
            usage: BufferUsages::STORAGE | BufferUsages::INDIRECT | BufferUsages::COPY_DST,
        });
        let group = device.create_bind_group(&BindGroupDescriptor {
            label: Some("contact tile classification"),
            layout: &self.layout,
            entries: &[
                BindGroupEntry {
                    binding: 0,
                    resource: BindingResource::TextureView(depth),
                },
                BindGroupEntry {
                    binding: 1,
                    resource: coords.as_entire_binding(),
                },
                BindGroupEntry {
                    binding: 2,
                    resource: args.as_entire_binding(),
                },
            ],
        });
        TileList {
            coords,
            args,
            group,
            dispatch,
        }
    }

    fn run(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        tiles: &TileList,
        stamp: Option<wgpu::ComputePassTimestampWrites<'_>>,
    ) {
        // Reset instance count, retain the six vertices per tile.
        encoder.clear_buffer(&tiles.args, 4, Some(4));
        let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
            label: Some("contact tile classification"),
            timestamp_writes: stamp,
        });
        pass.set_pipeline(&self.pipeline);
        pass.set_bind_group(0, &tiles.group, &[]);
        pass.dispatch_workgroups(tiles.dispatch.0, tiles.dispatch.1, 1);
    }
}
