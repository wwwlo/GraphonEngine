//! Separate full-resolution contact visibility, combined after CSM resolve.
use super::contact_filter::{ContactFilter, FilterTargets};
use super::contact_rt_queue::{self, ContactRtQueue, QueueTargets};
use super::depth_bounds::{BoundsGroups, BoundsPipelines};
use super::frame_init::{fullscreen_vertex_state, pipeline_layout};
use super::*;
use crate::stage::{fullscreen_draw, ComputeEncoder, FrameContext};
use wgpu::util::DeviceExt;

const FORMAT: TextureFormat = TextureFormat::R8Unorm;
const RAW_SUN_FORMAT: TextureFormat = TextureFormat::R32Uint;

pub(crate) struct ContactShadows {
    params: Buffer,
    excluded_casters: Buffer,
    trace_layout: BindGroupLayout,
    combine_layout: BindGroupLayout,
    trace_pipeline: RenderPipeline,
    hybrid: ContactRtQueue,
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
    vgsf: Option<super::contact_vgsf::Config>,
    tiles: TileList,
    hybrid: Option<QueueTargets>,
    async_ready: bool,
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
        hybrid: &ContactRtQueue,
        use_hybrid: bool,
        divisor: u32,
        hierarchical: bool,
        filter: &ContactFilter,
        blue_noise: &TextureView,
        vgsf: Option<super::contact_vgsf::Config>,
    ) -> Self {
        let bounds_texture = super::depth_bounds::DepthBounds::new(
            device,
            if hierarchical { rt.size } else { (1, 1) },
        );
        let raw_extent = super::contact_filter::raw_size(rt.size, divisor);
        let shared = use_hybrid && graphon_gfx::device_has_async_compute(device);
        let (texture, mask) = rt_texture_with_sharing(
            device,
            "contact shadow visibility",
            RAW_SUN_FORMAT,
            raw_extent,
            TextureUsages::empty(),
            shared,
        );
        let (_, raw_local) = rt_texture_with_sharing(
            device,
            "contact raw local",
            TextureFormat::Rgba32Uint,
            raw_extent,
            TextureUsages::empty(),
            shared,
        );
        let rt_visibility = contact_rt_queue::visibility_view(device, raw_extent, use_hybrid);
        let queue_targets = use_hybrid.then(|| {
            hybrid.targets(
                device,
                rt,
                params,
                proxies,
                &mask,
                &raw_local,
                &rt_visibility,
                raw_extent,
            )
        });
        let filter = filter.targets(
            device,
            rt,
            &mask,
            raw_local,
            &rt_visibility,
            raw_extent,
            vgsf,
        );
        let tiles = classifier.targets(device, &rt.depth, raw_extent);
        let dummy_budget = device.create_texture(&TextureDescriptor {
            label: Some("contact neutral tile budget"),
            size: Extent3d {
                width: 1,
                height: 1,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: TextureDimension::D2,
            format: TextureFormat::R32Uint,
            usage: TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        });
        let budget = super::shadow_tiles::array_view(
            filter
                .vgsf
                .as_ref()
                .and_then(|v| v.tile_budget())
                .unwrap_or(&dummy_budget),
        );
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
                    binding: 10,
                    resource: tiles.coords.as_entire_binding(),
                },
                BindGroupEntry {
                    binding: 11,
                    resource: BindingResource::TextureView(&budget),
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
            vgsf,
            tiles,
            hybrid: queue_targets,
            async_ready: false,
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
        frame_compute: &BindGroupLayout,
        native: Option<&BindGroupLayout>,
        rt: &RenderTargets,
        _blue_noise: &TextureView,
        _proxies: &Buffer,
    ) -> Self {
        let params = uniform_buffer_with_sharing(
            device,
            "contact shadow params",
            48,
            graphon_gfx::device_has_async_compute(device),
        );
        let excluded_casters = device.create_buffer(&BufferDescriptor {
            label: Some("contact shadow excluded casters"),
            size: (INITIAL_INSTANCE_CAPACITY as u64 + 1) * 4,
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
                        min_binding_size: BufferSize::new(48),
                    },
                    count: None,
                },
                texture_entry(4, TextureSampleType::Float { filterable: false }),
                texture_entry(6, TextureSampleType::Float { filterable: false }),
                texture_entry(7, TextureSampleType::Uint),
                BindGroupLayoutEntry {
                    ty: BindingType::Texture {
                        sample_type: TextureSampleType::Uint,
                        view_dimension: TextureViewDimension::D2Array,
                        multisampled: false,
                    },
                    ..texture_entry(11, TextureSampleType::Uint)
                },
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
            RAW_SUN_FORMAT,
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
            TextureFormat::Rgba32Uint,
        );
        let hybrid = ContactRtQueue::new(device, frame_compute, native);
        let bounds_pipelines = BoundsPipelines::new(device);
        let classifier = TileClassifier::new(device);
        let filter = ContactFilter::new(device, frame, frame_compute);
        let combine = combine_groups(device, rt, &combine_layout);
        let ssr_bounds = bounds_pipelines.groups(device, &rt.ssr_bounds, &rt.depth);
        Self {
            params,
            excluded_casters,
            trace_layout,
            combine_layout,
            trace_pipeline,
            hybrid,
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

    #[cfg(test)]
    pub(crate) fn hybrid_source() -> String {
        contact_rt_queue::hybrid_source()
    }

    pub(crate) fn prewarm_hybrid(&self, local: bool, sun: bool, terrain: bool) {
        if local || sun {
            self.hybrid.prewarm(terrain);
        }
    }

    pub(crate) fn params(&self) -> &Buffer {
        &self.params
    }

    /// Non-caster hash table grows with the scene, without truncating entries.
    pub(crate) fn ensure_excluded_capacity(&mut self, device: &Device, count: u64) {
        let bytes = (count + 1) * 4;
        if bytes <= self.excluded_casters.size() {
            return;
        }
        self.excluded_casters = device.create_buffer(&BufferDescriptor {
            label: Some("contact shadow excluded casters"),
            size: bytes,
            usage: BufferUsages::STORAGE | BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        // The old trace bind group references the previous buffer.
        self.targets = None;
        self.filter.invalidate();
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
        for inst in &snapshot.instances {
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
            .groups(device, &rt.ssr_bounds, &rt.depth);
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
        let use_hybrid = crate::stage::needs_contact_hybrid(snapshot);
        let d = snapshot.shadows.upstream_denoiser();
        let vgsf = (d.enabled && d.contact_shadows).then_some((d, settings.max_local_lights));
        if !active {
            if self.targets.take().is_some() {
                self.filter.invalidate();
            }
            return;
        }
        if self.targets.as_ref().is_some_and(|t| {
            t.divisor == settings.trace_divisor
                && t.hierarchical == settings.hierarchical
                && t.hybrid.is_some() == use_hybrid
                && t.vgsf == vgsf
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
            &self.hybrid,
            use_hybrid,
            settings.trace_divisor,
            settings.hierarchical,
            &self.filter,
            blue_noise,
            vgsf,
        ));
    }

    /// Initialize render-attachment masks on graphics before encoding the
    /// compute consumer, including after resize, mode changes and arena growth.
    pub(crate) fn init_async_targets(&mut self, device: &Device, queue: &Queue) -> bool {
        let Some(targets) = self.targets.as_mut() else {
            return false;
        };
        if targets.hybrid.is_none() || targets.async_ready {
            return false;
        }
        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("contact async shared init"),
        });
        for view in [&targets.mask, &targets.filter.raw_local] {
            let _pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("contact async mask init"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                        store: wgpu::StoreOp::Store,
                    },
                    depth_slice: None,
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
        }
        if let Some(vgsf) = &targets.filter.vgsf {
            vgsf.init_shared(device, &mut encoder);
        }
        queue.submit([encoder.finish()]);
        targets.async_ready = true;
        true
    }

    pub(crate) fn async_ready(&self) -> bool {
        self.targets
            .as_ref()
            .is_some_and(|targets| targets.async_ready)
    }

    pub(crate) fn trace(ctx: &mut FrameContext) {
        Self::trace_screen(ctx);
        Self::trace_rt(ctx);
    }

    pub(crate) fn trace_screen(ctx: &mut FrameContext) {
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
        Self::draw_tiles(ctx, true, local);
        Self::draw_tiles(ctx, false, has_sun);
    }

    pub(crate) fn trace_rt<E: ComputeEncoder>(ctx: &mut FrameContext<E>) {
        let contact = &ctx.resources.contact_shadows;
        if let Some(queue) = contact
            .targets
            .as_ref()
            .and_then(|targets| targets.hybrid.as_ref())
        {
            contact.hybrid.run(ctx, queue);
        }
    }

    fn draw_tiles(ctx: &mut FrameContext, local: bool, active: bool) {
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
            (
                "contact shadow trace",
                &targets.mask,
                wgpu::Color {
                    r: 255.0,
                    g: 0.0,
                    b: 0.0,
                    a: 0.0,
                },
            )
        };
        let pipeline = active.then(|| {
            if local {
                &c.local_pipeline
            } else {
                &c.trace_pipeline
            }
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
            pass.draw_indirect(&targets.tiles.args, 0);
        }
    }

    pub(crate) fn vgsf_async_ready(&self) -> bool {
        self.targets.as_ref().is_some_and(|t| {
            t.async_ready && t.vgsf.is_some_and(|(settings, _)| settings.async_compute)
        })
    }

    pub(crate) fn filter_async<E: ComputeEncoder>(ctx: &mut FrameContext<E>) {
        let contact = &ctx.resources.contact_shadows;
        if let Some(vgsf) = contact
            .targets
            .as_ref()
            .and_then(|t| t.filter.vgsf.as_ref())
        {
            vgsf.run(ctx);
        }
    }

    pub(crate) fn resolve(ctx: &mut FrameContext) {
        Self::resolve_inner(ctx, false);
    }

    pub(crate) fn resolve_after_async(ctx: &mut FrameContext, computed_async: bool) {
        Self::resolve_inner(ctx, computed_async);
    }

    fn resolve_inner(ctx: &mut FrameContext, computed_async: bool) {
        let contact = &ctx.resources.contact_shadows;
        if let Some(targets) = contact.targets.as_ref() {
            contact.filter.run(ctx, &targets.filter, computed_async);
        } else {
            ContactFilter::clear(ctx);
        }
        super::shadow_local::LocalShadows::run(ctx);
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
