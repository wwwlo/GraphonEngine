//! Spatial HDR compression, independent of global eye adaptation. This filter
//! reads the final linear HDR chain, writes distinct scratch, and keeps no
//! persistent frame history. Allocation is lazy in the post chain.
use serde::{Deserialize, Serialize};
use wgpu::*;

const TILE: u32 = 32;
const ANALYSIS: &str = include_str!("local_exposure/analysis.wgsl");
const RESOLVE: &str = include_str!("local_exposure/resolve.wgsl");

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct LocalExposureSettings {
    /// Master strength; zero bypasses all GPU work.
    pub strength: f32,
    /// Lift for regions darker than the geometric mean.
    pub shadows: f32,
    /// Compression for regions brighter than the geometric mean.
    pub highlights: f32,
    /// Fraction of fine-scale contrast to retain (one is unchanged).
    pub detail: f32,
    /// Maximum absolute correction in log2 stops.
    pub max_ev: f32,
}

impl Default for LocalExposureSettings {
    fn default() -> Self {
        Self {
            strength: 0.0,
            shadows: 0.6,
            highlights: 0.6,
            detail: 1.0,
            max_ev: 2.0,
        }
    }
}

impl LocalExposureSettings {
    pub fn enabled(self) -> bool {
        self.strength.is_finite()
            && self.strength > 0.0
            && self.max_ev.is_finite()
            && self.max_ev > 0.0
            && (self.shadows > 0.0 || self.highlights > 0.0 || self.detail < 1.0)
    }

    fn controls(self, format: TextureFormat) -> [f32; 8] {
        let clamped = |v: f32, fallback: f32, hi: f32| {
            if v.is_finite() {
                v.clamp(0.0, hi)
            } else {
                fallback
            }
        };
        [
            clamped(self.strength, 0.0, 1.0),
            clamped(self.shadows, 0.6, 1.0),
            clamped(self.highlights, 0.6, 1.0),
            clamped(self.detail, 1.0, 1.0),
            clamped(self.max_ev, 0.0, 4.0),
            if format == TextureFormat::Rg11b10Ufloat {
                64512.0
            } else {
                65504.0
            },
            0.0,
            0.0,
        ]
    }
}

/// Resolution-dependent resources. The only image-shaped allocation is one
/// 16-byte record per 32x32 tile (57,600 bytes at 1440p). All estimates are
/// overwritten each invocation, including the first frame after a cut.
pub(crate) struct LocalExposureGpu {
    grid: [u32; 2],
    format: TextureFormat,
    controls: Buffer,
    tiles: ComputePipeline,
    reference: ComputePipeline,
    resolve: RenderPipeline,
    tile_groups: [BindGroup; 4],
    reference_group: BindGroup,
    resolve_groups: [BindGroup; 4],
}

impl LocalExposureGpu {
    pub(crate) fn new(
        device: &Device,
        rt: &crate::resources::RenderTargets,
        format: TextureFormat,
    ) -> Self {
        Self::from_views(
            device,
            rt.size,
            [&rt.taa_b, &rt.taa_a, &rt.post_a, &rt.post_b],
            format,
        )
    }

    fn from_views(
        device: &Device,
        size: (u32, u32),
        inputs: [&TextureView; 4],
        format: TextureFormat,
    ) -> Self {
        let grid = [size.0.div_ceil(TILE).max(1), size.1.div_ceil(TILE).max(1)];
        let buffer = |label, size, usage| {
            device.create_buffer(&BufferDescriptor {
                label: Some(label),
                size,
                usage,
                mapped_at_creation: false,
            })
        };
        let guide = buffer(
            "local exposure: dual-population tiles",
            u64::from(grid[0]) * u64::from(grid[1]) * 16,
            BufferUsages::STORAGE,
        );
        let reference_ev = buffer(
            "local exposure: geometric mean EV",
            4,
            BufferUsages::STORAGE,
        );
        let controls = buffer(
            "local exposure: parameters",
            32,
            BufferUsages::UNIFORM | BufferUsages::COPY_DST,
        );
        let module = |label, source: &'static str| {
            device.create_shader_module(ShaderModuleDescriptor {
                label: Some(label),
                source: ShaderSource::Wgsl(source.into()),
            })
        };
        let analysis = module("local exposure: tile analysis", ANALYSIS);
        let resolve_shader = module("local exposure: edge-aware resolve", RESOLVE);
        let compute = |entry| {
            device.create_compute_pipeline(&ComputePipelineDescriptor {
                label: Some(entry),
                layout: None,
                module: &analysis,
                entry_point: Some(entry),
                compilation_options: Default::default(),
                cache: None,
            })
        };
        let tiles = compute("tiles");
        let reference = compute("reference");
        let resolve = device.create_render_pipeline(&RenderPipelineDescriptor {
            label: Some("local exposure: HDR compression"),
            layout: None,
            vertex: VertexState {
                module: &resolve_shader,
                entry_point: Some("vs"),
                buffers: &[],
                compilation_options: Default::default(),
            },
            fragment: Some(FragmentState {
                module: &resolve_shader,
                entry_point: Some("resolve"),
                compilation_options: Default::default(),
                targets: &[Some(ColorTargetState {
                    format,
                    blend: None,
                    write_mask: ColorWrites::ALL,
                })],
            }),
            primitive: Default::default(),
            depth_stencil: None,
            multisample: Default::default(),
            multiview_mask: None,
            cache: None,
        });
        let group = |label, layout: &BindGroupLayout, entries: &[BindGroupEntry<'_>]| {
            device.create_bind_group(&BindGroupDescriptor {
                label: Some(label),
                layout,
                entries,
            })
        };
        let tile_layout = tiles.get_bind_group_layout(0);
        let resolve_layout = resolve.get_bind_group_layout(0);
        let tile_groups = inputs.map(|v| {
            group(
                "local exposure: statistics source",
                &tile_layout,
                &[
                    BindGroupEntry {
                        binding: 0,
                        resource: BindingResource::TextureView(v),
                    },
                    BindGroupEntry {
                        binding: 1,
                        resource: guide.as_entire_binding(),
                    },
                ],
            )
        });
        let reference_group = group(
            "local exposure: global reference",
            &reference.get_bind_group_layout(0),
            &[
                BindGroupEntry {
                    binding: 2,
                    resource: guide.as_entire_binding(),
                },
                BindGroupEntry {
                    binding: 3,
                    resource: reference_ev.as_entire_binding(),
                },
            ],
        );
        let resolve_groups = inputs.map(|v| {
            group(
                "local exposure: HDR source",
                &resolve_layout,
                &[
                    BindGroupEntry {
                        binding: 0,
                        resource: BindingResource::TextureView(v),
                    },
                    BindGroupEntry {
                        binding: 1,
                        resource: guide.as_entire_binding(),
                    },
                    BindGroupEntry {
                        binding: 2,
                        resource: reference_ev.as_entire_binding(),
                    },
                    BindGroupEntry {
                        binding: 3,
                        resource: controls.as_entire_binding(),
                    },
                ],
            )
        });
        Self {
            grid,
            format,
            controls,
            tiles,
            reference,
            resolve,
            tile_groups,
            reference_group,
            resolve_groups,
        }
    }

    pub(crate) fn prepare(&self, queue: &Queue, snapshot: &crate::RenderSnapshot) {
        self.update(queue, snapshot.post.local_exposure);
    }

    fn update(&self, q: &Queue, settings: LocalExposureSettings) {
        q.write_buffer(
            &self.controls,
            0,
            bytemuck::cast_slice(&settings.controls(self.format)),
        );
    }

    pub(crate) fn encode(
        &self,
        ctx: &mut crate::stage::FrameContext<'_>,
        source: usize,
        dst: &TextureView,
    ) {
        let tiles = ctx.gpu_stamp_compute("local exposure: tiles");
        let reference = ctx.gpu_stamp_compute("local exposure: reference");
        let resolve = ctx.gpu_stamp("local exposure: resolve");
        self.record(ctx.encoder, source, dst, tiles, reference, resolve);
    }

    fn record(
        &self,
        enc: &mut CommandEncoder,
        source: usize,
        dst: &TextureView,
        tiles: Option<ComputePassTimestampWrites<'_>>,
        reference: Option<ComputePassTimestampWrites<'_>>,
        resolve: Option<RenderPassTimestampWrites<'_>>,
    ) {
        {
            let mut pass = enc.begin_compute_pass(&ComputePassDescriptor {
                label: Some("local exposure: tiles"),
                timestamp_writes: tiles,
            });
            pass.set_pipeline(&self.tiles);
            pass.set_bind_group(0, &self.tile_groups[source], &[]);
            pass.dispatch_workgroups(self.grid[0], self.grid[1], 1);
        }
        {
            let mut pass = enc.begin_compute_pass(&ComputePassDescriptor {
                label: Some("local exposure: reference"),
                timestamp_writes: reference,
            });
            pass.set_pipeline(&self.reference);
            pass.set_bind_group(0, &self.reference_group, &[]);
            pass.dispatch_workgroups(1, 1, 1);
        }
        let mut pass = enc.begin_render_pass(&RenderPassDescriptor {
            label: Some("local exposure: HDR resolve"),
            color_attachments: &[Some(RenderPassColorAttachment {
                view: dst,
                depth_slice: None,
                resolve_target: None,
                ops: Operations {
                    load: LoadOp::Clear(Color::BLACK),
                    store: StoreOp::Store,
                },
            })],
            timestamp_writes: resolve,
            ..Default::default()
        });
        pass.set_pipeline(&self.resolve);
        pass.set_bind_group(0, &self.resolve_groups[source], &[]);
        pass.draw(0..3, 0..1);
    }
}

#[cfg(test)]
#[path = "local_exposure/tests.rs"]
mod tests;
