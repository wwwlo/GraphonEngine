//! Half-resolution trace resolve with independent sun/local temporal history.
use super::contact_vgsf::{Config, ContactVgsf};
use super::frame_init::{fullscreen_vertex_state, pipeline_layout};
use super::*;
use crate::snapshot::RenderSnapshot;
use crate::stage::FrameContext;
use std::hash::{Hash, Hasher};

const SUN: TextureFormat = TextureFormat::R8Unorm;
const LOCAL: TextureFormat = TextureFormat::Rgba16Uint;
const GEOMETRY: TextureFormat = TextureFormat::Rgba32Uint;
const STAMP_PERIOD: u64 = 65_535;

pub(super) fn raw_size(size: (u32, u32), divisor: u32) -> (u32, u32) {
    (
        size.0.max(1).div_ceil(divisor),
        size.1.max(1).div_ceil(divisor),
    )
}

pub(super) struct ContactFilter {
    params: Buffer,
    layout: BindGroupLayout,
    pipeline: RenderPipeline,
    guided_pipeline: RenderPipeline,
    previous_key: Option<u64>,
    frame_compute: BindGroupLayout,
}

pub(super) struct FilterTargets {
    pub(super) raw_local: TextureView,
    pub(super) history: [History; 2],
    groups: [BindGroup; 2],
    pub(super) vgsf: Option<ContactVgsf>,
}

pub(super) struct History {
    pub(super) sun: TextureView,
    sun_tex: Texture,
    local: TextureView,
    local_tex: Texture,
    geometry: TextureView,
}

fn sampled(binding: u32, sample_type: TextureSampleType) -> BindGroupLayoutEntry {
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

impl ContactFilter {
    pub(super) fn new(
        device: &Device,
        frame: &BindGroupLayout,
        frame_compute: &BindGroupLayout,
    ) -> Self {
        let params = uniform_buffer_with_sharing(
            device,
            "contact resolve params",
            16,
            graphon_gfx::device_has_async_compute(device),
        );
        let float = TextureSampleType::Float { filterable: false };
        let layout = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("contact resolve layout"),
            entries: &[
                sampled(0, TextureSampleType::Depth),
                sampled(1, float),
                sampled(2, TextureSampleType::Uint),
                sampled(3, float),
                sampled(4, TextureSampleType::Uint),
                sampled(5, TextureSampleType::Uint),
                sampled(6, float),
                sampled(7, TextureSampleType::Uint),
                sampled(8, TextureSampleType::Uint),
                BindGroupLayoutEntry {
                    binding: 10,
                    ty: BindingType::Texture {
                        sample_type: TextureSampleType::Uint,
                        view_dimension: TextureViewDimension::D2Array,
                        multisampled: false,
                    },
                    ..sampled(10, TextureSampleType::Uint)
                },
                BindGroupLayoutEntry {
                    binding: 9,
                    visibility: ShaderStages::FRAGMENT,
                    ty: BindingType::Buffer {
                        ty: BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: BufferSize::new(16),
                    },
                    count: None,
                },
            ],
        });
        let module = shader(
            device,
            "contact filter",
            include_str!("../../../../shaders/contact_filter.wgsl"),
        );
        let targets = [SUN, LOCAL, GEOMETRY].map(|format| {
            Some(ColorTargetState {
                format,
                blend: None,
                write_mask: ColorWrites::ALL,
            })
        });
        let make_pipeline = |entry, targets: &[Option<ColorTargetState>]| {
            device.create_render_pipeline(&RenderPipelineDescriptor {
                label: Some(entry),
                layout: Some(&pipeline_layout(device, &[Some(frame), Some(&layout)])),
                vertex: fullscreen_vertex_state(&module),
                fragment: Some(FragmentState {
                    module: &module,
                    entry_point: Some(entry),
                    targets,
                    compilation_options: Default::default(),
                }),
                primitive: PrimitiveState::default(),
                depth_stencil: None,
                multisample: MultisampleState::default(),
                multiview_mask: None,
                cache: None,
            })
        };
        let pipeline = make_pipeline("fs_contact_resolve", &targets);
        let guided_pipeline = make_pipeline("fs_contact_guided_resolve", &targets[..2]);
        Self {
            params,
            layout,
            pipeline,
            guided_pipeline,
            previous_key: None,
            frame_compute: frame_compute.clone(),
        }
    }

    pub(super) fn params(&self) -> &Buffer {
        &self.params
    }

    pub(super) fn invalidate(&mut self) {
        self.previous_key = None;
    }

    pub(super) fn prepare(
        &mut self,
        snapshot: &RenderSnapshot,
        frame: u64,
        reset: bool,
        exclusions: &[u32],
    ) -> [f32; 4] {
        let settings = snapshot.shadows.contact.sanitized();
        let key = history_key(snapshot, exclusions);
        let reset = reset || self.previous_key != Some(key);
        self.previous_key = Some(key);
        let d = snapshot.shadows.upstream_denoiser();
        let guided = d.enabled && d.contact_shadows;
        let reactive = guided && super::shadow_denoiser::reactive_casters(snapshot);
        let flags =
            u32::from(settings.spatial) | (u32::from(guided) << 1) | (u32::from(reactive) << 2);
        [
            flags as f32,
            if !snapshot.shadows.dithering.strict_camera()
                && settings.temporal
                && (!guided || d.temporal)
            {
                1.0
            } else {
                0.0
            },
            if reset { 1.0 } else { 0.0 },
            frame_stamp(frame) as f32,
        ]
    }

    pub(super) fn targets(
        &self,
        device: &Device,
        rt: &RenderTargets,
        raw_sun: &TextureView,
        raw_local: TextureView,
        rt_visibility: &TextureView,
        raw_extent: (u32, u32),
        config: Option<Config>,
    ) -> FilterTargets {
        let vgsf = config.map(|c| {
            ContactVgsf::new(
                device,
                &self.frame_compute,
                rt,
                raw_sun,
                &raw_local,
                rt_visibility,
                &self.params,
                raw_extent,
                c,
            )
        });
        // VGSF never samples the legacy history. Bind tiny placeholders.
        let history_size = if vgsf.is_some() { (1, 1) } else { rt.size };
        let history: [History; 2] = std::array::from_fn(|_| {
            let (sun_tex, sun) = rt_texture(
                device,
                "contact history sun",
                SUN,
                history_size,
                TextureUsages::COPY_SRC,
            );
            let (local_tex, local) = rt_texture(
                device,
                "contact history local",
                LOCAL,
                history_size,
                TextureUsages::COPY_SRC,
            );
            let (_, geometry) = rt_texture(
                device,
                "contact history geometry",
                GEOMETRY,
                history_size,
                TextureUsages::empty(),
            );
            History {
                sun,
                sun_tex,
                local,
                local_tex,
                geometry,
            }
        });
        let groups = std::array::from_fn(|i| {
            let prev = &history[1 - i];
            let textures = [
                &rt.depth,
                &rt.gbuffer1,
                &rt.mask,
                &rt.velocity,
                vgsf.as_ref().map_or(raw_sun, |v| &v.sun),
                vgsf.as_ref().map_or(&raw_local, |v| &v.local),
                &prev.sun,
                &prev.local,
                &prev.geometry,
            ];
            let mut entries: Vec<_> = textures
                .iter()
                .enumerate()
                .map(|(binding, view)| BindGroupEntry {
                    binding: binding as u32,
                    resource: BindingResource::TextureView(view),
                })
                .collect();
            entries.push(BindGroupEntry {
                binding: 9,
                resource: self.params.as_entire_binding(),
            });
            entries.push(BindGroupEntry {
                binding: 10,
                resource: BindingResource::TextureView(rt_visibility),
            });
            device.create_bind_group(&BindGroupDescriptor {
                label: Some("contact resolve group"),
                layout: &self.layout,
                entries: &entries,
            })
        });
        FilterTargets {
            raw_local,
            history,
            groups,
            vgsf,
        }
    }

    fn resolve_guided(&self, ctx: &mut FrameContext, targets: &FilterTargets) {
        let parity = (ctx.frame_index % 2) as usize;
        let rt = &ctx.resources.rt;
        let stamp = ctx.gpu_stamp("contact VGSF bilateral upsample");
        let mut pass = ctx.encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("contact VGSF bilateral upsample"),
            color_attachments: &[
                attachment(&rt.contact_sun, wgpu::Color::WHITE),
                attachment(&rt.contact_local, wgpu::Color::TRANSPARENT),
            ],
            timestamp_writes: stamp,
            ..Default::default()
        });
        pass.set_pipeline(&self.guided_pipeline);
        pass.set_bind_group(0, ctx.resources.frame_group(), &[]);
        pass.set_bind_group(1, &targets.groups[parity], &[]);
        pass.draw(0..3, 0..1);
    }

    pub(super) fn clear(ctx: &mut FrameContext) {
        let rt = &ctx.resources.rt;
        let _pass = ctx.encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("contact resolve neutral"),
            color_attachments: &[
                attachment(&rt.contact_sun, wgpu::Color::WHITE),
                attachment(&rt.contact_local, wgpu::Color::TRANSPARENT),
            ],
            depth_stencil_attachment: None,
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
    }

    pub(super) fn run(
        &self,
        ctx: &mut FrameContext,
        targets: &FilterTargets,
        computed_async: bool,
    ) {
        if let Some(vgsf) = &targets.vgsf {
            if !computed_async {
                vgsf.run(ctx);
            }
            self.resolve_guided(ctx, targets);
            return;
        }
        let parity = (ctx.frame_index % 2) as usize;
        let current = &targets.history[parity];
        let rt = &ctx.resources.rt;
        let stamp = ctx.gpu_stamp("contact spatial temporal resolve");
        {
            let mut pass = ctx.encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("contact spatial temporal resolve"),
                color_attachments: &[
                    attachment(&current.sun, wgpu::Color::WHITE),
                    attachment(&current.local, wgpu::Color::TRANSPARENT),
                    attachment(&current.geometry, wgpu::Color::TRANSPARENT),
                ],
                depth_stencil_attachment: None,
                timestamp_writes: stamp,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            pass.set_pipeline(&self.pipeline);
            pass.set_bind_group(0, ctx.resources.frame_group(), &[]);
            pass.set_bind_group(1, &targets.groups[parity], &[]);
            pass.draw(0..3, 0..1);
        }
        // Consumers retain fixed views; the history itself remains ping-pong.
        for (src, dst) in [
            (&current.sun_tex, &rt.contact_sun_tex),
            (&current.local_tex, &rt.contact_local_tex),
        ] {
            ctx.encoder.copy_texture_to_texture(
                wgpu::TexelCopyTextureInfo {
                    texture: src,
                    mip_level: 0,
                    origin: wgpu::Origin3d::ZERO,
                    aspect: wgpu::TextureAspect::All,
                },
                wgpu::TexelCopyTextureInfo {
                    texture: dst,
                    mip_level: 0,
                    origin: wgpu::Origin3d::ZERO,
                    aspect: wgpu::TextureAspect::All,
                },
                wgpu::Extent3d {
                    width: rt.size.0.max(1),
                    height: rt.size.1.max(1),
                    depth_or_array_layers: 1,
                },
            );
        }
    }
}

fn attachment(
    view: &TextureView,
    clear: wgpu::Color,
) -> Option<wgpu::RenderPassColorAttachment<'_>> {
    Some(wgpu::RenderPassColorAttachment {
        view,
        resolve_target: None,
        ops: wgpu::Operations {
            load: wgpu::LoadOp::Clear(clear),
            store: wgpu::StoreOp::Store,
        },
        depth_slice: None,
    })
}

fn frame_stamp(frame: u64) -> u32 {
    (frame % STAMP_PERIOD + 1) as u32
}

fn history_key(snapshot: &RenderSnapshot, exclusions: &[u32]) -> u64 {
    let mut hash = std::collections::hash_map::DefaultHasher::new();
    let settings = snapshot.shadows.contact.sanitized();
    snapshot.scene_serial.hash(&mut hash);
    snapshot.scene_version.hash(&mut hash);
    format!("{:?}", snapshot.ray_backend).hash(&mut hash);
    let d = snapshot.shadows.upstream_denoiser();
    snapshot.shadows.dithering.strict_camera().hash(&mut hash);
    d.enabled.hash(&mut hash);
    d.contact_shadows.hash(&mut hash);
    d.temporal.hash(&mut hash);
    d.max_history.hash(&mut hash);
    d.local_source_radius.to_bits().hash(&mut hash);
    exclusions.hash(&mut hash);
    snapshot.shadows_enabled.hash(&mut hash);
    settings.spatial.hash(&mut hash);
    settings.trace_divisor.hash(&mut hash);
    crate::stage::needs_contact_hybrid(snapshot).hash(&mut hash);
    settings
        .uniform_words(snapshot.shadows_enabled)
        .map(f32::to_bits)
        .hash(&mut hash);
    snapshot.camera.near.to_bits().hash(&mut hash);
    snapshot.camera.far.to_bits().hash(&mut hash);
    snapshot
        .camera
        .proj
        .to_cols_array()
        .map(f32::to_bits)
        .hash(&mut hash);
    snapshot.sun.is_some().hash(&mut hash);
    if let Some(sun) = snapshot.sun {
        sun.dir_to_light
            .to_array()
            .map(f32::to_bits)
            .hash(&mut hash);
        sun.intensity.to_bits().hash(&mut hash);
        sun.sun_size.to_bits().hash(&mut hash);
    }
    // Packed indices are frame-local: invalidate on slot remaps and moving lights.
    for light in snapshot
        .lights
        .iter()
        .take(crate::snapshot::MAX_POINT_LIGHTS)
    {
        light.id.hash(&mut hash);
        light.position.to_array().map(f32::to_bits).hash(&mut hash);
        light.color.to_array().map(f32::to_bits).hash(&mut hash);
        light.radius.to_bits().hash(&mut hash);
        light.contact.map(f32::to_bits).hash(&mut hash);
        light.cast_shadows.hash(&mut hash);
        light.spot.is_some().hash(&mut hash);
        if let Some(spot) = light.spot {
            spot.dir.to_array().map(f32::to_bits).hash(&mut hash);
            spot.angle_deg.to_bits().hash(&mut hash);
            spot.softness.to_bits().hash(&mut hash);
        }
    }
    hash.finish()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn raw_extent_and_history_stamp() {
        assert_eq!(raw_size((1921, 1081), 2), (961, 541));
        assert_eq!(raw_size((1, 1), 4), (1, 1));
        assert_eq!(raw_size((1921, 1081), 1), (1921, 1081));
        assert_eq!(raw_size((1921, 1081), 4), (481, 271));
        assert_eq!(frame_stamp(0), 1);
        assert_eq!(frame_stamp(STAMP_PERIOD - 1), STAMP_PERIOD as u32);
        assert_eq!(frame_stamp(STAMP_PERIOD), 1);
    }
}
