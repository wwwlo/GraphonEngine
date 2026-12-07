//! Multi-scale à-trous filtering and the existing R8 CSM consumer ABI.

use super::frame_init::{fullscreen_vertex_state, pipeline_layout};
use super::shadow_denoiser::{
    entries, params_buffer, sampled, storage, texture, uniform, WORKGROUP,
};
use super::shadow_tiles::{self, ShadowTiles};
use crate::snapshot::ShadowDenoiserSettings;
use wgpu::*;

const FILTER_FORMAT: TextureFormat = TextureFormat::Rgba16Float;

pub(super) fn scratch_pair(device: &Device, size: (u32, u32), iterations: u32) -> [Texture; 2] {
    let ping = texture(device, "shadow filter ping", FILTER_FORMAT, size);
    let pong = if iterations > 1 {
        texture(device, "shadow filter pong", FILTER_FORMAT, size)
    } else {
        ping.clone()
    };
    [ping, pong]
}

struct Atrous {
    pipeline: ComputePipeline,
    copy: ComputePipeline,
    sparse: ComputePipeline,
    tiles: Option<ShadowTiles>,
    groups: [Vec<BindGroup>; 2],
    scratch: [Texture; 2],
}

impl Atrous {
    fn new(
        device: &Device,
        frame: &BindGroupLayout,
        size: (u32, u32),
        settings: ShadowDenoiserSettings,
        moments: &[TextureView; 2],
        moment_arrays: &[TextureView; 2],
        guides: &[TextureView; 2],
        penumbra: &TextureView,
        shared_scratch: Option<&[Texture; 2]>,
    ) -> Self {
        let tiles = settings.adaptive_tiles.then(|| {
            ShadowTiles::new(
                device,
                size,
                1,
                settings.atrous_iterations,
                true,
                false,
                moment_arrays,
            )
        });
        let dummy = device.create_buffer(&BufferDescriptor {
            label: Some("VGSF dense dummy list"),
            size: 16,
            usage: BufferUsages::STORAGE,
            mapped_at_creation: false,
        });
        let float = TextureSampleType::Float { filterable: false };
        let layout = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("shadow VGSF atrous layout"),
            entries: &[
                sampled(0, float),
                sampled(1, TextureSampleType::Uint),
                storage(2, FILTER_FORMAT),
                uniform(3),
                sampled(4, float),
                shadow_tiles::list_entry(5, true),
            ],
        });
        let module = super::shader(
            device,
            "shadow VGSF atrous",
            include_str!("../../../../shaders/shadow_denoise_atrous.wgsl"),
        );
        let make_pipeline = |entry| {
            device.create_compute_pipeline(&ComputePipelineDescriptor {
                label: Some(entry),
                layout: Some(&pipeline_layout(device, &[Some(frame), Some(&layout)])),
                module: &module,
                entry_point: Some(entry),
                compilation_options: Default::default(),
                cache: None,
            })
        };
        let pipeline = make_pipeline("cs_atrous");
        let copy = make_pipeline("cs_copy");
        let sparse = make_pipeline("cs_sparse");
        let scratch = shared_scratch
            .cloned()
            .unwrap_or_else(|| scratch_pair(device, size, settings.atrous_iterations));
        let views = scratch
            .each_ref()
            .map(|t| t.create_view(&Default::default()));
        let groups = std::array::from_fn(|parity| {
            (0..settings.atrous_iterations as usize)
                .map(|i| {
                    let source = if i == 0 {
                        &moments[parity]
                    } else {
                        &views[(i - 1) % 2]
                    };
                    let params = params_buffer(
                        device,
                        [
                            1u32 << i,
                            u32::from(i == 0) | (u32::from(settings.penumbra_aware) << 1),
                            settings.variance_sensitivity.to_bits(),
                            settings.normal_sharpness.to_bits(),
                        ],
                    );
                    let bindings = [source, &guides[parity], &views[i % 2]];
                    let mut entries = entries(&bindings);
                    entries.push(BindGroupEntry {
                        binding: 3,
                        resource: params.as_entire_binding(),
                    });
                    entries.push(BindGroupEntry {
                        binding: 4,
                        resource: BindingResource::TextureView(penumbra),
                    });
                    entries.push(BindGroupEntry {
                        binding: 5,
                        resource: tiles
                            .as_ref()
                            .map_or(&dummy, |t| t.list(i))
                            .as_entire_binding(),
                    });
                    device.create_bind_group(&BindGroupDescriptor {
                        label: Some("shadow VGSF atrous iteration"),
                        layout: &layout,
                        entries: &entries,
                    })
                })
                .collect()
        });
        Self {
            pipeline,
            copy,
            sparse,
            tiles,
            groups,
            scratch,
        }
    }

    fn output(&self) -> &Texture {
        &self.scratch[(self.groups[0].len() - 1) % 2]
    }
}

pub(super) struct ShadowSpatial {
    atrous: Option<Atrous>,
    shared_scratch: bool,
    resolve: RenderPipeline,
    groups: [BindGroup; 2],
    size: (u32, u32),
}

impl ShadowSpatial {
    pub(super) fn new(
        device: &Device,
        frame: &BindGroupLayout,
        size: (u32, u32),
        settings: ShadowDenoiserSettings,
        moments: &[TextureView; 2],
        moment_arrays: &[TextureView; 2],
        guides: &[TextureView; 2],
        penumbra: &TextureView,
        shared_scratch: Option<&[Texture; 2]>,
    ) -> Self {
        let atrous = (settings.spatial && settings.atrous_iterations > 0).then(|| {
            Atrous::new(
                device,
                frame,
                size,
                settings,
                moments,
                moment_arrays,
                guides,
                penumbra,
                shared_scratch,
            )
        });
        let layout = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("shadow VGSF resolve layout"),
            entries: &[
                BindGroupLayoutEntry {
                    visibility: ShaderStages::FRAGMENT,
                    ..sampled(0, TextureSampleType::Float { filterable: false })
                },
                BindGroupLayoutEntry {
                    visibility: ShaderStages::FRAGMENT,
                    ..sampled(1, TextureSampleType::Uint)
                },
            ],
        });
        let module = super::shader(
            device,
            "shadow VGSF resolve",
            include_str!("../../../../shaders/shadow_denoise_resolve.wgsl"),
        );
        let resolve = device.create_render_pipeline(&RenderPipelineDescriptor {
            label: Some("shadow VGSF resolve"),
            layout: Some(&pipeline_layout(device, &[Some(&layout)])),
            vertex: fullscreen_vertex_state(&module),
            fragment: Some(FragmentState {
                module: &module,
                entry_point: Some(if atrous.is_some() {
                    "fs_spatial"
                } else {
                    "fs_temporal"
                }),
                targets: &[Some(ColorTargetState {
                    format: TextureFormat::R8Unorm,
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
        let output = atrous
            .as_ref()
            .map(|a| a.output().create_view(&Default::default()));
        let groups = std::array::from_fn(|parity| {
            let bindings = [output.as_ref().unwrap_or(&moments[parity]), &guides[parity]];
            device.create_bind_group(&BindGroupDescriptor {
                label: Some("shadow VGSF resolve group"),
                layout: &layout,
                entries: &entries(&bindings),
            })
        });
        Self {
            atrous,
            shared_scratch: shared_scratch.is_some(),
            resolve,
            groups,
            size,
        }
    }

    pub(super) fn classify(
        &self,
        encoder: &mut CommandEncoder,
        parity: usize,
        stamp: Option<ComputePassTimestampWrites<'_>>,
    ) {
        if let Some(tiles) = self.atrous.as_ref().and_then(|a| a.tiles.as_ref()) {
            tiles.classify(encoder, parity, stamp);
        }
    }

    pub(super) fn tile_source(&self) -> Option<(Texture, TextureFormat, (u32, u32))> {
        Some(self.atrous.as_ref()?.tiles.as_ref()?.readback_source())
    }

    pub(super) fn iterations(&self) -> usize {
        self.atrous.as_ref().map_or(0, |a| a.groups[0].len())
    }

    pub(super) fn filter(
        &self,
        encoder: &mut CommandEncoder,
        frame: &BindGroup,
        parity: usize,
        iteration: usize,
        stamp: Option<ComputePassTimestampWrites<'_>>,
        overhead: [Option<ComputePassTimestampWrites<'_>>; 3],
    ) {
        let Some(atrous) = &self.atrous else {
            return;
        };
        if let Some(tiles) = &atrous.tiles {
            let [compact_stamp, args_stamp, copy_stamp] = overhead;
            tiles.compact(encoder, iteration, compact_stamp, args_stamp);
            let mut pass = encoder.begin_compute_pass(&ComputePassDescriptor {
                label: Some("shadow VGSF copy inactive tiles"),
                timestamp_writes: copy_stamp,
            });
            pass.set_pipeline(&atrous.copy);
            pass.set_bind_group(0, frame, &[]);
            pass.set_bind_group(1, &atrous.groups[parity][iteration], &[]);
            pass.dispatch_workgroups(
                self.size.0.div_ceil(WORKGROUP),
                self.size.1.div_ceil(WORKGROUP),
                1,
            );
        }
        let mut pass = encoder.begin_compute_pass(&ComputePassDescriptor {
            label: Some("shadow VGSF atrous"),
            timestamp_writes: stamp,
        });
        pass.set_bind_group(0, frame, &[]);
        pass.set_bind_group(1, &atrous.groups[parity][iteration], &[]);
        if let Some(tiles) = &atrous.tiles {
            pass.set_pipeline(&atrous.sparse);
            pass.dispatch_workgroups_indirect(tiles.args(iteration), 0);
        } else {
            pass.set_pipeline(&atrous.pipeline);
            pass.dispatch_workgroups(
                self.size.0.div_ceil(WORKGROUP),
                self.size.1.div_ceil(WORKGROUP),
                1,
            );
        }
    }

    pub(super) fn resolve(
        &self,
        encoder: &mut CommandEncoder,
        target: &TextureView,
        parity: usize,
        stamp: Option<RenderPassTimestampWrites<'_>>,
    ) {
        let mut pass = encoder.begin_render_pass(&RenderPassDescriptor {
            label: Some("shadow VGSF resolve"),
            color_attachments: &[Some(RenderPassColorAttachment {
                view: target,
                resolve_target: None,
                depth_slice: None,
                ops: Operations {
                    load: LoadOp::Clear(Color::WHITE),
                    store: StoreOp::Store,
                },
            })],
            timestamp_writes: stamp,
            ..Default::default()
        });
        pass.set_pipeline(&self.resolve);
        pass.set_bind_group(0, &self.groups[parity], &[]);
        pass.draw(0..3, 0..1);
    }

    pub(super) fn readback_source(&self) -> Option<(Texture, TextureFormat, (u32, u32))> {
        if self.shared_scratch {
            return None;
        }
        Some((
            self.atrous.as_ref()?.output().clone(),
            FILTER_FORMAT,
            self.size,
        ))
    }
}
