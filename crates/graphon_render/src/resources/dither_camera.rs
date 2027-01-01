//! Opt-in nonrecursive camera resolve and two-layer geometry replay.
use super::dither_spatial::DitherSpatial;
use super::frame_init::{fullscreen_vertex_state, pipeline_layout};
use super::*;
use crate::passes::gbuffer::{self, NormalsMode};
use crate::snapshot::DitheringSettings;
use graphon_runtime_config::Key as RuntimeKey;
use wgpu::{Color, LoadOp, Operations, RenderPassColorAttachment, RenderPassDescriptor, StoreOp};

type Target = (Texture, TextureView);

struct Layer {
    normal: Target,
    velocity: Target,
    mask: Target,
    depth: Target,
}

impl Layer {
    fn new(device: &Device, size: (u32, u32), normal: TextureFormat) -> Self {
        let shared =
            graphon_gfx::device_has_async_compute(device) && RuntimeKey::DitherAsync.enabled();
        let target = |label, format| {
            rt_texture_with_sharing(device, label, format, size, TextureUsages::COPY_SRC, shared)
        };
        Self {
            normal: target("dither world normal", normal),
            velocity: target("dither motion", gbuffer::VELOCITY_FORMAT),
            mask: target("dither coverage mask", TextureFormat::R32Uint),
            depth: target("dither layer depth", gbuffer::DEPTH_FORMAT),
        }
    }
}

pub(crate) struct GuideReplay<'a> {
    pub colors: [&'a TextureView; 7],
    pub depth: &'a TextureView,
    pub frame: &'a BindGroup,
}

pub(crate) struct DitherCamera {
    size: (u32, u32),
    layers: [[Layer; 2]; 2],
    scratch: [Target; 4],
    raw: Target,
    diagnostics: Target,
    spatial: DitherSpatial,
    settings: DitheringSettings,
    pub guide_uniforms: [Buffer; 2],
    guide_groups: Option<[BindGroup; 2]>,
    resolve_layout: BindGroupLayout,
    resolve_group: Option<BindGroup>,
    frame_group: BindGroup,
    pipeline: RenderPipeline,
    last_frame: Option<u64>,
    pub history_valid: bool,
    native_initialized: bool,
}

impl DitherCamera {
    fn new(
        device: &Device,
        resources: &FrameResources,
        normals: NormalsMode,
        settings: DitheringSettings,
    ) -> Self {
        let size = resources.rt.size;
        let formats = gbuffer::gbuffer_formats(normals);
        let hdr = gbuffer::light_buffer_format();
        let layers =
            std::array::from_fn(|_| std::array::from_fn(|_| Layer::new(device, size, formats[1])));
        let scratch = [hdr, formats[0], formats[2], TextureFormat::Rgba32Uint].map(|format| {
            rt_texture(
                device,
                "dither replay scratch",
                format,
                size,
                TextureUsages::empty(),
            )
        });
        let raw = rt_texture(
            device,
            "dither previous raw HDR",
            hdr,
            size,
            TextureUsages::COPY_DST | TextureUsages::COPY_SRC,
        );
        let diagnostics = rt_texture_with_sharing(
            device,
            "dither diagnostics",
            TextureFormat::Rgba16Float,
            size,
            TextureUsages::COPY_SRC,
            graphon_gfx::device_has_async_compute(device) && RuntimeKey::DitherAsync.enabled(),
        );
        let guide_uniforms = std::array::from_fn(|_| {
            uniform_buffer(device, "dither guide Frame", FRAME_UNIFORM_SIZE)
        });
        // A minimal frame layout avoids the main frame group's two material
        // textures; the resolve itself uses sixteen sampled inputs.
        let frame_layout = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("dither resolve frame"),
            entries: &[BindGroupLayoutEntry {
                binding: 0,
                visibility: ShaderStages::FRAGMENT | ShaderStages::COMPUTE,
                ty: BindingType::Buffer {
                    ty: BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: BufferSize::new(FRAME_UNIFORM_SIZE),
                },
                count: None,
            }],
        });
        let frame_group = device.create_bind_group(&BindGroupDescriptor {
            label: Some("dither resolve frame"),
            layout: &frame_layout,
            entries: &[BindGroupEntry {
                binding: 0,
                resource: resources.frame_buffer.as_entire_binding(),
            }],
        });
        let float = TextureSampleType::Float { filterable: false };
        let uint = TextureSampleType::Uint;
        let depth = TextureSampleType::Depth;
        let types = [
            float, float, uint, uint, uint, uint, depth, depth, float, float, float, uint, uint,
            depth, depth, depth,
        ];
        let entries: Vec<_> = types
            .into_iter()
            .enumerate()
            .map(|(binding, sample_type)| BindGroupLayoutEntry {
                binding: binding as u32,
                visibility: ShaderStages::FRAGMENT,
                ty: BindingType::Texture {
                    sample_type,
                    view_dimension: TextureViewDimension::D2,
                    multisampled: false,
                },
                count: None,
            })
            .collect();
        let resolve_layout = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("dither resolve inputs"),
            entries: &entries,
        });
        let module = shader(
            device,
            "dither camera resolve",
            include_str!("../../../../shaders/dither_camera.wgsl"),
        );
        let target = |format| {
            Some(ColorTargetState {
                format,
                blend: None,
                write_mask: ColorWrites::ALL,
            })
        };
        let pipeline = device.create_render_pipeline(&RenderPipelineDescriptor {
            label: Some("dither camera resolve"),
            layout: Some(&pipeline_layout(
                device,
                &[Some(&frame_layout), Some(&resolve_layout)],
            )),
            vertex: fullscreen_vertex_state(&module),
            fragment: Some(FragmentState {
                module: &module,
                entry_point: Some(if settings.full_coverage {
                    "fs_dither_camera"
                } else {
                    "fs_dither_stable"
                }),
                targets: &[
                    target(hdr),
                    target(TextureFormat::Rgba16Float),
                    target(TextureFormat::Rgba16Float),
                ],
                compilation_options: Default::default(),
            }),
            primitive: PrimitiveState::default(),
            depth_stencil: None,
            multisample: MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });
        let spatial = DitherSpatial::new(
            device,
            &frame_layout,
            size,
            hdr,
            DitheringSettings {
                spatial: settings.spatial && settings.full_coverage,
                ..settings
            },
        );
        Self {
            size,
            layers,
            scratch,
            raw,
            diagnostics,
            spatial,
            settings,
            guide_uniforms,
            guide_groups: None,
            resolve_layout,
            resolve_group: None,
            frame_group,
            pipeline,
            last_frame: None,
            history_valid: false,
            native_initialized: false,
        }
    }

    pub(crate) fn prepare(
        resources: &mut FrameResources,
        device: &Device,
        normals: NormalsMode,
        active: bool,
        settings: DitheringSettings,
        frame: u64,
        reset: bool,
    ) {
        if !active {
            if resources.rt.dither_camera.take().is_some() {
                resources.rebuild_post_groups(device);
            }
            return;
        }
        let settings = settings.sanitized();
        let rebind_post = resources
            .rt
            .dither_camera
            .as_ref()
            .is_none_or(|state| state.settings != settings);
        let mut state = resources
            .rt
            .dither_camera
            .take()
            .filter(|state| state.settings == settings)
            .unwrap_or_else(|| Self::new(device, resources, normals, settings));
        state.history_valid = !reset
            && settings.temporal
            && settings.max_history >= 2
            && state
                .last_frame
                .is_some_and(|last| last.checked_add(1) == Some(frame));
        state.last_frame = Some(frame);
        resources.rt.dither_camera = Some(state);
        if rebind_post {
            resources.rebuild_post_groups(device);
        }
    }

    pub(crate) fn full_coverage(&self) -> bool {
        self.settings.full_coverage
    }

    pub(crate) fn coverage_view(&self) -> &TextureView {
        self.spatial.coverage_view()
    }

    pub(crate) fn bind(
        resources: &mut FrameResources,
        device: &Device,
        frame: u64,
        pre_active: bool,
    ) {
        let Some(mut state) = resources.rt.dither_camera.take() else {
            return;
        };
        state.guide_groups = state.full_coverage().then(|| {
            std::array::from_fn(|i| {
                FrameResources::build_frame_group(
                    &resources.cloud_shadow_view,
                    device,
                    &resources.bgl_frame,
                    &state.guide_uniforms[i],
                    &resources.lights_buffer,
                    &resources.cluster_buffer,
                    &resources.material_sampler,
                    &resources.post_params_buffer,
                    &resources.material_sampler_clamp,
                    &resources.gpu_texture_descriptors,
                )
            })
        });
        let i = (frame & 1) as usize;
        let [front, back] = &state.layers[i];
        let [old_front, old_back] = &state.layers[1 - i];
        let rt = &resources.rt;
        let current = if pre_active { &rt.post_a } else { &rt.fogged };
        let views = if state.full_coverage() {
            [
                current,
                &state.raw.1,
                &rt.mask,
                &rt.taa_id_hist,
                &front.mask.1,
                &old_front.mask.1,
                &front.depth.1,
                &old_front.depth.1,
                &front.normal.1,
                &old_front.normal.1,
                &front.velocity.1,
                &back.mask.1,
                &old_back.mask.1,
                &back.depth.1,
                &old_back.depth.1,
                &rt.depth,
            ]
        } else {
            // Fast path reads only already-rasterized visible surfaces.
            // Fill unused bindings with existing compatible views.
            [
                current,
                &state.raw.1,
                &rt.mask,
                &rt.taa_id_hist,
                &rt.mask,
                &rt.taa_id_hist,
                &rt.depth,
                &rt.taa_depth_hist,
                &rt.gbuffer1,
                &rt.gbuffer1,
                &rt.velocity,
                &rt.mask,
                &rt.taa_id_hist,
                &rt.depth,
                &rt.taa_depth_hist,
                &rt.depth,
            ]
        };
        let entries: Vec<_> = views
            .iter()
            .enumerate()
            .map(|(i, view)| BindGroupEntry {
                binding: i as u32,
                resource: BindingResource::TextureView(view),
            })
            .collect();
        state.resolve_group = Some(device.create_bind_group(&BindGroupDescriptor {
            label: Some("dither resolve inputs"),
            layout: &state.resolve_layout,
            entries: &entries,
        }));
        if state.full_coverage() {
            state.spatial.bind(
                device,
                &state.diagnostics.1,
                [
                    &front.mask.1,
                    &front.depth.1,
                    &front.normal.1,
                    &back.mask.1,
                    &back.depth.1,
                ],
                &rt.mask,
            );
        }
        resources.rt.dither_camera = Some(state);
    }

    pub(crate) fn replay(&self, frame: u64, layer: usize) -> GuideReplay<'_> {
        let guide = &self.layers[(frame & 1) as usize][layer];
        GuideReplay {
            colors: [
                &self.scratch[0].1,
                &self.scratch[1].1,
                &guide.normal.1,
                &self.scratch[2].1,
                &guide.velocity.1,
                &guide.mask.1,
                &self.scratch[3].1,
            ],
            depth: &guide.depth.1,
            frame: &self.guide_groups.as_ref().expect("prepared guide groups")[layer],
        }
    }

    pub(crate) fn init_native(&mut self, device: &Device, queue: &Queue) -> bool {
        if self.native_initialized {
            return false;
        }
        let mut encoder = device.create_command_encoder(&Default::default());
        for layer in self.layers.iter().flatten() {
            for target in [&layer.normal, &layer.velocity, &layer.mask] {
                clear_shared_attachment(&mut encoder, &target.1, false);
            }
            clear_shared_attachment(&mut encoder, &layer.depth.1, true);
        }
        clear_shared_attachment(&mut encoder, &self.diagnostics.1, false);
        self.spatial.init_native(device, &mut encoder);
        queue.submit([encoder.finish()]);
        self.native_initialized = true;
        true
    }

    fn resolve_raw(&self, ctx: &mut crate::stage::FrameContext, output: Option<&TextureView>) {
        let attachment = |view| {
            Some(RenderPassColorAttachment {
                view,
                resolve_target: None,
                ops: Operations {
                    load: LoadOp::Clear(Color::TRANSPARENT),
                    store: StoreOp::Store,
                },
                depth_slice: None,
            })
        };
        {
            let stamp = ctx.gpu_stamp("strict two-frame camera resolve");
            let mut pass = ctx.encoder.begin_render_pass(&RenderPassDescriptor {
                label: Some("strict two-frame camera resolve"),
                color_attachments: &[
                    attachment(output.unwrap_or(&self.spatial.resolved.1)),
                    attachment(&self.diagnostics.1),
                    attachment(if self.full_coverage() {
                        &self.spatial.pair.1
                    } else {
                        &self.spatial.coverage_seed.1
                    }),
                ],
                depth_stencil_attachment: None,
                timestamp_writes: stamp,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            pass.set_pipeline(&self.pipeline);
            pass.set_bind_group(0, &self.frame_group, &[]);
            pass.set_bind_group(
                1,
                self.resolve_group.as_ref().expect("prepared resolve group"),
                &[],
            );
            pass.draw(0..3, 0..1);
        }
    }

    pub(crate) fn resolve(&self, ctx: &mut crate::stage::FrameContext, out: &TextureView) {
        if self.full_coverage() {
            self.resolve_raw(ctx, None);
            self.spatial.run(ctx, &self.frame_group, out);
        } else {
            self.resolve_raw(ctx, Some(out));
        }
        self.copy_raw_history(ctx);
    }

    pub(crate) fn prepare_native(&self, ctx: &mut crate::stage::FrameContext) {
        self.resolve_raw(ctx, None);
    }

    pub(crate) fn run_native(
        &self,
        ctx: &mut crate::stage::FrameContext<wgpu::ComputeCommandEncoder>,
    ) {
        self.spatial.run_native(ctx, &self.frame_group);
    }

    pub(crate) fn finish_native(&self, ctx: &mut crate::stage::FrameContext, out: &TextureView) {
        self.spatial.finish_native(ctx, &self.frame_group, out);
        self.copy_raw_history(ctx);
    }

    fn copy_raw_history(&self, ctx: &mut crate::stage::FrameContext) {
        let rt = &ctx.resources.rt;
        // Crucially, copy the input, never the resolved TAA output.
        let (source, _, _) = rt
            .readback_source(if ctx.post_plan.before_taa.is_empty() {
                "fogged"
            } else {
                "post graph a"
            })
            .expect("raw HDR source");
        ctx.gpu_region("dither raw history copy", |encoder| {
            encoder.copy_texture_to_texture(
                source.as_image_copy(),
                self.raw.0.as_image_copy(),
                Extent3d {
                    width: self.size.0,
                    height: self.size.1,
                    depth_or_array_layers: 1,
                },
            );
        });
    }

    pub(crate) fn readback_source(
        &self,
        label: &str,
    ) -> Option<(Texture, TextureFormat, (u32, u32))> {
        let [front, back] = &self.layers[(self.last_frame? & 1) as usize];
        let target = match label {
            "dither foreground mask" => &front.mask,
            "dither foreground depth" => &front.depth,
            "dither foreground normal" => &front.normal,
            "dither foreground motion" => &front.velocity,
            "dither background mask" => &back.mask,
            "dither background depth" => &back.depth,
            "dither raw history" => &self.raw,
            "dither diagnostics" => &self.diagnostics,
            _ => return self.spatial.readback_source(label),
        };
        Some((target.0.clone(), target.0.format(), self.size))
    }
}

pub(super) fn clear_shared_attachment(
    encoder: &mut wgpu::CommandEncoder,
    view: &TextureView,
    depth: bool,
) {
    let color = Some(RenderPassColorAttachment {
        view,
        resolve_target: None,
        ops: Operations {
            load: LoadOp::Clear(Color::TRANSPARENT),
            store: StoreOp::Store,
        },
        depth_slice: None,
    });
    let _pass = encoder.begin_render_pass(&RenderPassDescriptor {
        label: Some("dither shared init"),
        color_attachments: if depth {
            &[]
        } else {
            std::slice::from_ref(&color)
        },
        depth_stencil_attachment: depth.then_some(wgpu::RenderPassDepthStencilAttachment {
            view,
            depth_ops: Some(Operations {
                load: LoadOp::Clear(1.0),
                store: StoreOp::Store,
            }),
            stencil_ops: None,
        }),
        timestamp_writes: None,
        occlusion_query_set: None,
        multiview_mask: None,
    });
}
