//! Shared spatial adapter for AO, RGB GI and SSR delta. History is never a
//! destination. The source is captured before the final consumer is written.
use super::frame_init::{fullscreen_vertex_state, pipeline_layout};
use super::shadow_denoiser::{params_buffer, sampled, storage, uniform};
use super::*;
use crate::snapshot::{DitheringSettings, RenderSnapshot};
use crate::stage::ComputeEncoder;
use wgpu::{
    Color, CommandEncoder, ComputePassDescriptor, LoadOp, Operations, RenderPassColorAttachment,
    RenderPassDescriptor, StoreOp,
};

type Target = (Texture, TextureView);
fn binding(binding: u32, resource: BindingResource<'_>) -> BindGroupEntry<'_> {
    BindGroupEntry { binding, resource }
}
const FORMAT: TextureFormat = TextureFormat::Rgba16Float;
const AO: u32 = 0;
const GI: u32 = 1;
const SSR: u32 = 2;

struct Dispatch {
    pipeline: ComputePipeline,
    groups: Vec<BindGroup>,
    extent: (u32, u32),
}

impl Dispatch {
    fn run<E: ComputeEncoder>(&self, encoder: &mut E, frame: Option<&BindGroup>) {
        for group in &self.groups {
            let mut pass = encoder.begin_compute_pass(&ComputePassDescriptor {
                label: Some("signal variance/atrous"),
                timestamp_writes: None,
            });
            pass.set_pipeline(&self.pipeline);
            if let Some(frame) = frame {
                pass.set_bind_group(0, frame, &[]);
            }
            pass.set_bind_group(1, group, &[]);
            pass.dispatch_workgroups(self.extent.0.div_ceil(8), self.extent.1.div_ceil(8), 1);
        }
    }
}

pub(crate) struct SignalSpatial {
    stats: Dispatch,
    classify: Dispatch,
    filter: Dispatch,
    ao_output: Option<Dispatch>,
    render_output: Option<(RenderPipeline, BindGroup)>,
    _scratch: [Target; 2],
    _budget: Target,
    pub(crate) size: (u32, u32),
}

impl SignalSpatial {
    fn new(
        device: &Device,
        resources: &FrameResources,
        source: &TextureView,
        output: &TextureView,
        size: (u32, u32),
        mode: u32,
        settings: DitheringSettings,
    ) -> Self {
        let rt = &resources.rt;
        let shared = mode == AO && graphon_gfx::device_has_async_compute(device);
        // These are compute-written and sampled only. A render-attachment
        // usage would force graphics-only lazy clears on native async AO.
        let target = |label, format, size: (u32, u32)| {
            let texture = graphon_gfx::create_texture_with_sharing(
                device,
                &TextureDescriptor {
                    label: Some(label),
                    size: Extent3d {
                        width: size.0.max(1),
                        height: size.1.max(1),
                        depth_or_array_layers: 1,
                    },
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: TextureDimension::D2,
                    format,
                    usage: TextureUsages::STORAGE_BINDING
                        | TextureUsages::TEXTURE_BINDING
                        | TextureUsages::COPY_DST,
                    view_formats: &[],
                },
                shared,
            );
            let view = texture.create_view(&Default::default());
            (texture, view)
        };
        let scratch = std::array::from_fn(|_| target("signal atrous scratch", FORMAT, size));
        let budget = target(
            "signal atrous budget",
            TextureFormat::R32Uint,
            (size.0.div_ceil(8), size.1.div_ceil(8)),
        );
        let module = shader(
            device,
            "signal atrous",
            include_str!("../../../../shaders/signal_atrous.wgsl"),
        );
        let float = TextureSampleType::Float { filterable: false };
        let uint = TextureSampleType::Uint;
        let guide_entries = [
            sampled(0, float),
            sampled(1, TextureSampleType::Depth),
            sampled(2, float),
            sampled(3, uint),
            sampled(4, float),
            uniform(5),
            storage(6, FORMAT),
        ];
        let layout = |label, entries: &[BindGroupLayoutEntry]| {
            device.create_bind_group_layout(&BindGroupLayoutDescriptor {
                label: Some(label),
                entries,
            })
        };
        let stats_layout = layout("signal stats", &guide_entries);
        let mut filter_entries = guide_entries.to_vec();
        filter_entries.push(sampled(8, uint));
        let filter_layout = layout("signal filter", &filter_entries);
        let classify_layout = layout(
            "signal classify",
            &[
                sampled(0, float),
                uniform(5),
                storage(7, TextureFormat::R32Uint),
            ],
        );
        let make_compute = |entry, layout: &BindGroupLayout, uses_frame: bool| {
            device.create_compute_pipeline(&ComputePipelineDescriptor {
                label: Some(entry),
                layout: Some(&pipeline_layout(
                    device,
                    &[
                        uses_frame.then_some(&resources.bgl_frame_compute),
                        Some(layout),
                    ],
                )),
                module: &module,
                entry_point: Some(entry),
                compilation_options: Default::default(),
                cache: None,
            })
        };
        let group = |layout: &BindGroupLayout, entries: &[BindGroupEntry]| {
            device.create_bind_group(&BindGroupDescriptor {
                label: Some("signal atrous group"),
                layout,
                entries,
            })
        };
        let params = |stride| {
            params_buffer(
                device,
                [
                    stride | if settings.adaptive_tiles { 256 } else { 0 },
                    mode,
                    settings.variance_sensitivity.to_bits(),
                    settings.normal_sharpness.to_bits(),
                ],
            )
        };
        let guide_group = |layout: &BindGroupLayout,
                           input: &TextureView,
                           dest: &TextureView,
                           stride: u32,
                           filter: bool| {
            let params = params(stride);
            let mut entries = vec![
                binding(0, BindingResource::TextureView(input)),
                binding(1, BindingResource::TextureView(&rt.depth)),
                binding(2, BindingResource::TextureView(&rt.gbuffer1)),
                binding(3, BindingResource::TextureView(&rt.mask)),
                binding(
                    4,
                    BindingResource::TextureView(if mode == AO {
                        &rt.gbuffer1
                    } else {
                        &rt.gbuffer0
                    }),
                ),
                binding(5, params.as_entire_binding()),
                binding(6, BindingResource::TextureView(dest)),
            ];
            if filter {
                entries.push(binding(8, BindingResource::TextureView(&budget.1)));
            }
            group(layout, &entries)
        };
        let stats = Dispatch {
            pipeline: make_compute("cs_signal_stats", &stats_layout, true),
            groups: vec![guide_group(&stats_layout, source, &scratch[0].1, 1, false)],
            extent: size,
        };
        let classify_params = params(1);
        let classify = Dispatch {
            pipeline: make_compute("cs_signal_classify", &classify_layout, false),
            groups: vec![group(
                &classify_layout,
                &[
                    binding(0, BindingResource::TextureView(&scratch[0].1)),
                    binding(5, classify_params.as_entire_binding()),
                    binding(7, BindingResource::TextureView(&budget.1)),
                ],
            )],
            extent: size,
        };
        let n = settings.atrous_iterations as usize;
        let filter = Dispatch {
            pipeline: make_compute("cs_signal_filter", &filter_layout, true),
            groups: (0..n)
                .map(|i| {
                    guide_group(
                        &filter_layout,
                        &scratch[i % 2].1,
                        &scratch[1 - i % 2].1,
                        1 << i,
                        true,
                    )
                })
                .collect(),
            extent: size,
        };
        let last = &scratch[n % 2].1;
        let (ao_output, render_output) = if mode == AO {
            let layout = layout(
                "signal AO output",
                &[sampled(0, float), storage(9, TextureFormat::Rgba8Unorm)],
            );
            (
                Some(Dispatch {
                    pipeline: make_compute("cs_ao_output", &layout, false),
                    groups: vec![group(
                        &layout,
                        &[
                            binding(0, BindingResource::TextureView(last)),
                            binding(9, BindingResource::TextureView(output)),
                        ],
                    )],
                    extent: size,
                }),
                None,
            )
        } else {
            // GI writes back to its consumer texture after history copy. The
            // original alpha is in the history texture when accumulation is
            // enabled; otherwise preserve it using a dedicated snapshot below.
            let entries = [
                sampled(0, float),
                uniform(5),
                sampled(10, float),
                sampled(11, float),
            ]
            .map(|e| BindGroupLayoutEntry {
                visibility: ShaderStages::FRAGMENT,
                ..e
            });
            let layout = layout("signal RGB output", &entries);
            let params = params(1);
            let meta = if mode == GI { &rt.gi_hist } else { source };
            let group = group(
                &layout,
                &[
                    binding(0, BindingResource::TextureView(last)),
                    binding(5, params.as_entire_binding()),
                    binding(10, BindingResource::TextureView(meta)),
                    binding(11, BindingResource::TextureView(&rt.light_buffer)),
                ],
            );
            let pipeline = device.create_render_pipeline(&RenderPipelineDescriptor {
                label: Some("signal RGB output"),
                layout: Some(&pipeline_layout(device, &[None, Some(&layout)])),
                vertex: fullscreen_vertex_state(&module),
                fragment: Some(FragmentState {
                    module: &module,
                    entry_point: Some("fs_signal_output"),
                    targets: &[Some(ColorTargetState {
                        format: if mode == GI {
                            rt.gi_tex.format()
                        } else {
                            crate::passes::gbuffer::light_buffer_format()
                        },
                        blend: None,
                        write_mask: ColorWrites::ALL,
                    })],
                    compilation_options: Default::default(),
                }),
                primitive: PrimitiveState::default(),
                depth_stencil: None,
                multisample: MultisampleState::default(),
                multiview_mask: None,
                cache: None,
            });
            (None, Some((pipeline, group)))
        };
        Self {
            stats,
            classify,
            filter,
            ao_output,
            render_output,
            _scratch: scratch,
            _budget: budget,
            size,
        }
    }

    fn filter<E: ComputeEncoder>(&self, encoder: &mut E, frame: &BindGroup) {
        self.stats.run(encoder, Some(frame));
        self.classify.run(encoder, None);
        self.filter.run(encoder, Some(frame));
    }
    pub(crate) fn run_ao<E: ComputeEncoder>(&self, encoder: &mut E, frame: &BindGroup) {
        self.filter(encoder, frame);
        self.ao_output
            .as_ref()
            .expect("AO output")
            .run(encoder, None);
    }
    pub(crate) fn run_rgb(
        &self,
        encoder: &mut CommandEncoder,
        frame: &BindGroup,
        out: &TextureView,
    ) {
        self.filter(encoder, frame);
        let (pipeline, group) = self.render_output.as_ref().expect("RGB output");
        let mut pass = encoder.begin_render_pass(&RenderPassDescriptor {
            label: Some("signal RGB output"),
            color_attachments: &[Some(RenderPassColorAttachment {
                view: out,
                resolve_target: None,
                ops: Operations {
                    load: LoadOp::Clear(Color::TRANSPARENT),
                    store: StoreOp::Store,
                },
                depth_slice: None,
            })],
            ..Default::default()
        });
        pass.set_pipeline(pipeline);
        pass.set_bind_group(1, group, &[]);
        pass.draw(0..3, 0..1);
    }
}

pub(crate) struct SignalFilters {
    pub(crate) ao: Option<SignalSpatial>,
    pub(crate) gi: Option<SignalSpatial>,
    pub(crate) ssr: [Option<SignalSpatial>; 2],
    pub(crate) fog: Option<super::fog_spatial::FogSpatial>,
    pub(crate) sh: Option<super::sh_adaptive::ShAdaptive>,
    key: (DitheringSettings, bool, bool, bool, (u32, u32, u32), bool),
}

impl SignalFilters {
    pub(crate) fn prepare(
        resources: &mut FrameResources,
        device: &Device,
        snapshot: &RenderSnapshot,
    ) {
        let settings = snapshot.shadows.dithering.sanitized();
        if !settings.strict_camera()
            || !settings.full_coverage
            || !settings.spatial
            || settings.atrous_iterations == 0
        {
            resources.rt.signal_filters = None;
            return;
        }
        // The adapter is opt-in with camera reconstruction. Stage-specific
        // switches still control whether the producers execute.
        let key = (
            settings,
            snapshot.has_froxel_fog() && snapshot.fog.spatial_filter,
            snapshot.gi_enabled,
            snapshot.ssr_enabled,
            resources.fog_grid,
            resources.rt.directional_sh().is_some(),
        );
        if resources
            .rt
            .signal_filters
            .as_ref()
            .is_some_and(|s| s.key == key)
        {
            return;
        }
        let rt = &resources.rt;
        let ao = Some(SignalSpatial::new(
            device, resources, &rt.ao_raw, &rt.ssao, rt.size, AO, settings,
        ));
        let gi = (key.2 && !key.5).then(|| {
            SignalSpatial::new(
                device,
                resources,
                &rt.gi,
                &rt.gi,
                (rt.gi_tex.width(), rt.gi_tex.height()),
                GI,
                settings,
            )
        });
        let ssr = std::array::from_fn(|i| {
            key.3.then(|| {
                SignalSpatial::new(
                    device,
                    resources,
                    resources.ssr_acc_delta_out_view(i as u32),
                    resources.ssr_acc_out_view(i as u32),
                    rt.size,
                    SSR,
                    settings,
                )
            })
        });
        let fog = key
            .1
            .then(|| super::fog_spatial::FogSpatial::new(device, resources, settings));
        let sh = rt
            .directional_sh()
            .filter(|sh| sh.temporal().is_some())
            .map(|sh| super::sh_adaptive::ShAdaptive::new(device, sh, settings));
        resources.rt.signal_filters = Some(Self {
            ao,
            gi,
            ssr,
            fog,
            sh,
            key,
        });
    }
}
