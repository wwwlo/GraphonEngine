//! One independent VGSF channel per selected cube-atlas light (point/spot).
//! Half resolution keeps the six-light working set bounded. Lighting uses
//! the packed result only after receiver depth/normal validation.

use super::frame_init::{fullscreen_vertex_state, pipeline_layout};
use super::shadow_denoiser::{
    params_buffer, sampled, uniform, ShadowDenoiser, ShadowDenoiserInput,
};
use super::shadow_penumbra::FORMAT as GUIDE_FORMAT;
use super::FrameResources;
use crate::snapshot::{RenderSnapshot, ShadowDenoiserSettings};
use crate::stage::FrameContext;
use wgpu::*;

const MAX_LIGHTS: usize = crate::csm::POINT_SHADOW_LIGHTS;

fn fragment_entry(binding: u32, kind: TextureSampleType) -> BindGroupLayoutEntry {
    BindGroupLayoutEntry {
        visibility: ShaderStages::FRAGMENT,
        ..sampled(binding, kind)
    }
}

fn render_pipeline(
    device: &Device,
    frame: &BindGroupLayout,
    layout: &BindGroupLayout,
    source: &str,
    entry: &str,
    formats: &[TextureFormat],
) -> RenderPipeline {
    let module = super::shader(device, entry, source);
    let targets: Vec<_> = formats
        .iter()
        .map(|&format| {
            Some(ColorTargetState {
                format,
                blend: None,
                write_mask: ColorWrites::ALL,
            })
        })
        .collect();
    device.create_render_pipeline(&RenderPipelineDescriptor {
        label: Some(entry),
        layout: Some(&pipeline_layout(device, &[Some(frame), Some(layout)])),
        vertex: fullscreen_vertex_state(&module),
        fragment: Some(FragmentState {
            module: &module,
            entry_point: Some(entry),
            targets: &targets,
            compilation_options: Default::default(),
        }),
        primitive: PrimitiveState::default(),
        depth_stencil: None,
        multisample: MultisampleState::default(),
        multiview_mask: None,
        cache: None,
    })
}

fn attachment(view: &TextureView, color: Color) -> Option<RenderPassColorAttachment<'_>> {
    Some(RenderPassColorAttachment {
        view,
        resolve_target: None,
        depth_slice: None,
        ops: Operations {
            load: LoadOp::Clear(color),
            store: StoreOp::Store,
        },
    })
}

struct LocalChannel {
    denoiser: ShadowDenoiser,
    raw: TextureView,
    penumbra: TextureView,
    penumbra_tex: Texture,
    output: TextureView,
    output_tex: Texture,
    producer: BindGroup,
}

impl LocalChannel {
    fn new(
        device: &Device,
        resources: &FrameResources,
        layout: &BindGroupLayout,
        settings: ShadowDenoiserSettings,
        size: (u32, u32),
        index: usize,
        shared_raw: &TextureView,
        shared_scratch: Option<&[Texture; 2]>,
    ) -> Self {
        let rt = &resources.rt;
        let raw = shared_raw.clone();
        let (penumbra_tex, penumbra) = super::rt_texture(
            device,
            "local shadow penumbra",
            GUIDE_FORMAT,
            size,
            TextureUsages::COPY_SRC,
        );
        let (output_tex, output) = super::rt_texture(
            device,
            "local shadow resolved",
            TextureFormat::R8Unorm,
            size,
            TextureUsages::COPY_SRC,
        );
        let params = params_buffer(
            device,
            [
                index as u32,
                settings.local_source_radius.to_bits(),
                size.0,
                size.1,
            ],
        );
        let producer = device.create_bind_group(&BindGroupDescriptor {
            label: Some("local shadow producer"),
            layout,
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
                    resource: BindingResource::TextureView(&resources.point_shadow_atlas_view),
                },
                BindGroupEntry {
                    binding: 3,
                    resource: BindingResource::Sampler(&resources.comparison_sampler),
                },
                BindGroupEntry {
                    binding: 4,
                    resource: params.as_entire_binding(),
                },
            ],
        });
        let denoiser = ShadowDenoiser::new_channel(
            device,
            ShadowDenoiserInput {
                visibility: &raw,
                depth: &rt.depth,
                mask: &rt.mask,
                normal: &rt.gbuffer1,
                velocity: &rt.velocity,
                penumbra: &penumbra,
                shared_scratch,
                size,
            },
            settings,
            &resources.bgl_frame_compute,
        );
        Self {
            denoiser,
            raw,
            penumbra,
            penumbra_tex,
            output,
            output_tex,
            producer,
        }
    }
}

pub(crate) struct LocalShadows {
    settings: ShadowDenoiserSettings,
    // Both persistent ID and current uniform slot. Never carry a channel
    // across a remap to a different atlas light.
    selection: Vec<(usize, u64)>,
    channels: Vec<LocalChannel>,
    march: RenderPipeline,
    pack: RenderPipeline,
    pack_group: BindGroup,
    size: (u32, u32),
}

impl LocalShadows {
    fn new(
        device: &Device,
        r: &FrameResources,
        settings: ShadowDenoiserSettings,
        selection: Vec<(usize, u64)>,
    ) -> Self {
        assert!(!selection.is_empty() && selection.len() <= MAX_LIGHTS);
        assert_eq!(MAX_LIGHTS, 6);
        let divisor = settings.local_resolution_divisor;
        let size = (r.rt.size.0.div_ceil(divisor), r.rt.size.1.div_ceil(divisor));
        let (_, raw) = super::rt_texture(
            device,
            "shared local shadow raw",
            TextureFormat::R8Unorm,
            size,
            TextureUsages::empty(),
        );
        let scratch = (settings.spatial && settings.atrous_iterations > 0).then(|| {
            super::shadow_denoiser_spatial::scratch_pair(device, size, settings.atrous_iterations)
        });
        let float = TextureSampleType::Float { filterable: false };
        let march_layout = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("local shadow march layout"),
            entries: &[
                fragment_entry(0, TextureSampleType::Depth),
                fragment_entry(1, float),
                fragment_entry(2, TextureSampleType::Depth),
                BindGroupLayoutEntry {
                    binding: 3,
                    visibility: ShaderStages::FRAGMENT,
                    ty: BindingType::Sampler(SamplerBindingType::Comparison),
                    count: None,
                },
                BindGroupLayoutEntry {
                    visibility: ShaderStages::FRAGMENT,
                    ..uniform(4)
                },
            ],
        });
        let march = render_pipeline(
            device,
            &r.bgl_frame,
            &march_layout,
            include_str!("../../../../shaders/shadow_local_march.wgsl"),
            "fs_local_march",
            &[TextureFormat::R8Unorm, GUIDE_FORMAT],
        );
        let channels: Vec<_> = selection
            .iter()
            .map(|&(index, _)| {
                LocalChannel::new(
                    device,
                    r,
                    &march_layout,
                    settings,
                    size,
                    index,
                    &raw,
                    scratch.as_ref(),
                )
            })
            .collect();

        let mut pack_entries: Vec<_> = (0..MAX_LIGHTS as u32)
            .map(|i| fragment_entry(i, float))
            .collect();
        pack_entries.extend([
            fragment_entry(6, TextureSampleType::Depth),
            fragment_entry(7, float),
            BindGroupLayoutEntry {
                visibility: ShaderStages::FRAGMENT,
                ..uniform(8)
            },
        ]);
        let pack_layout = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("local shadow pack layout"),
            entries: &pack_entries,
        });
        let pack = render_pipeline(
            device,
            &r.bgl_frame,
            &pack_layout,
            include_str!("../../../../shaders/shadow_local_pack.wgsl"),
            "fs_local_pack",
            &[TextureFormat::Rgba32Uint],
        );
        let params = params_buffer(device, [channels.len() as u32, 0, 0, 0]);
        let mut bindings: Vec<_> = (0..MAX_LIGHTS)
            .map(|i| BindGroupEntry {
                binding: i as u32,
                resource: BindingResource::TextureView(&channels[i.min(channels.len() - 1)].output),
            })
            .collect();
        bindings.extend([
            BindGroupEntry {
                binding: 6,
                resource: BindingResource::TextureView(&r.rt.depth),
            },
            BindGroupEntry {
                binding: 7,
                resource: BindingResource::TextureView(&r.rt.gbuffer1),
            },
            BindGroupEntry {
                binding: 8,
                resource: params.as_entire_binding(),
            },
        ]);
        let pack_group = device.create_bind_group(&BindGroupDescriptor {
            label: Some("local shadow pack"),
            layout: &pack_layout,
            entries: &bindings,
        });
        Self {
            settings,
            selection,
            channels,
            march,
            pack,
            pack_group,
            size,
        }
    }

    pub(crate) fn run(ctx: &mut FrameContext) {
        let r = ctx.resources;
        let Some(local) = &r.rt.local_shadow_channels else {
            if r.rt.local_shadow_clear {
                let _pass = ctx.encoder.begin_render_pass(&RenderPassDescriptor {
                    label: Some("local shadow mask neutral"),
                    color_attachments: &[attachment(&r.rt.local_shadow_mask, Color::TRANSPARENT)],
                    ..Default::default()
                });
            }
            return;
        };
        for (slot, channel) in local.channels.iter().enumerate() {
            let stamp = ctx.gpu_stamp(format!("local VGSF march {slot}"));
            {
                let mut pass = ctx.encoder.begin_render_pass(&RenderPassDescriptor {
                    label: Some("local shadow march"),
                    color_attachments: &[
                        attachment(&channel.raw, Color::WHITE),
                        attachment(
                            &channel.penumbra,
                            Color {
                                r: -1.0,
                                g: 0.0,
                                b: 0.0,
                                a: 0.0,
                            },
                        ),
                    ],
                    timestamp_writes: stamp,
                    ..Default::default()
                });
                pass.set_pipeline(&local.march);
                pass.set_bind_group(0, r.frame_group(), &[]);
                pass.set_bind_group(1, &channel.producer, &[]);
                pass.draw(0..3, 0..1);
            }
            let stamp = ctx.gpu_stamp_compute(format!("local VGSF temporal {slot}"));
            channel
                .denoiser
                .encode(ctx.encoder, r.frame_group_compute(), stamp);
            if channel.denoiser.iterations() > 0 && channel.denoiser.settings().adaptive_tiles {
                let stamp = ctx.gpu_stamp_compute(format!("local VGSF tile classify {slot}"));
                channel.denoiser.classify(ctx.encoder, stamp);
            }
            for iteration in 0..channel.denoiser.iterations() {
                let overhead = if channel.denoiser.settings().adaptive_tiles {
                    ["compact", "indirect args", "copy"].map(|part| {
                        ctx.gpu_stamp_compute(format!("local VGSF {part} {slot}/{}", iteration + 1))
                    })
                } else {
                    [None, None, None]
                };
                let stamp =
                    ctx.gpu_stamp_compute(format!("local VGSF atrous {slot}/{}", iteration + 1));
                channel.denoiser.filter(
                    ctx.encoder,
                    r.frame_group_compute(),
                    iteration,
                    stamp,
                    overhead,
                );
            }
            let stamp = ctx.gpu_stamp(format!("local VGSF resolve {slot}"));
            channel
                .denoiser
                .resolve(ctx.encoder, &channel.output, stamp);
        }
        let stamp = ctx.gpu_stamp("local VGSF pack");
        let mut pass = ctx.encoder.begin_render_pass(&RenderPassDescriptor {
            label: Some("local shadow pack"),
            color_attachments: &[attachment(&r.rt.local_shadow_mask, Color::TRANSPARENT)],
            timestamp_writes: stamp,
            ..Default::default()
        });
        pass.set_pipeline(&local.pack);
        pass.set_bind_group(0, r.frame_group(), &[]);
        pass.set_bind_group(1, &local.pack_group, &[]);
        pass.draw(0..3, 0..1);
    }

    pub(crate) fn readback_source(
        &self,
        label: &str,
    ) -> Option<(Texture, TextureFormat, (u32, u32))> {
        let (slot, field) = label.strip_prefix("shadow_local_")?.split_once('_')?;
        let channel = self.channels.get(slot.parse::<usize>().ok()?)?;
        if field == "resolved" {
            return Some((
                channel.output_tex.clone(),
                TextureFormat::R8Unorm,
                self.size,
            ));
        }
        if field == "penumbra" {
            return Some((channel.penumbra_tex.clone(), GUIDE_FORMAT, self.size));
        }
        channel.denoiser.readback_source(&format!("shadow_{field}"))
    }
}

impl FrameResources {
    pub(crate) fn prepare_local_shadows(
        &mut self,
        device: &Device,
        snapshot: &RenderSnapshot,
        frame: u64,
        shadow_stage: bool,
        point_stage: bool,
        reset: bool,
    ) {
        let settings = snapshot.shadows.denoiser.sanitized();
        let selection: Vec<_> = if shadow_stage
            && point_stage
            && settings.enabled
            && settings.local_shadows
            && snapshot.shadows_enabled
        {
            crate::stage::point_shadow_selection(snapshot)
                .into_iter()
                .map(|i| (i, snapshot.lights[i].id))
                .collect()
        } else {
            Vec::new()
        };
        self.rt.local_shadow_clear = false;
        if selection.is_empty() {
            self.rt.local_shadow_dirty |= self.rt.local_shadow_channels.take().is_some();
            if shadow_stage && self.rt.local_shadow_dirty {
                self.rt.local_shadow_clear = true;
                self.rt.local_shadow_dirty = false;
            }
            return;
        }
        let rebuild = !self
            .rt
            .local_shadow_channels
            .as_ref()
            .is_some_and(|local| local.settings == settings && local.selection == selection);
        if rebuild {
            self.rt.local_shadow_channels =
                Some(LocalShadows::new(device, self, settings, selection));
        }
        if let Some(local) = &mut self.rt.local_shadow_channels {
            for ((index, _), channel) in local.selection.iter().zip(&mut local.channels) {
                channel
                    .denoiser
                    .prepare_local(snapshot, frame, reset, *index);
            }
        }
        self.rt.local_shadow_dirty = true;
    }
}
