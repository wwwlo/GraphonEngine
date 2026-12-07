//! Camera adapter for the shared variance-guided spatial filter.
use super::frame_init::{fullscreen_vertex_state, pipeline_layout};
use super::shadow_denoiser::{params_buffer, sampled, storage, uniform};
use super::shadow_tiles::{array_view, list_entry, ShadowTiles};
use super::*;
use crate::snapshot::DitheringSettings;
use wgpu::{
    Color, ComputePassDescriptor, LoadOp, Operations, RenderPassColorAttachment,
    RenderPassDescriptor, StoreOp,
};

type Target = (Texture, TextureView);
const FORMAT: TextureFormat = TextureFormat::Rgba16Float;

pub(super) struct DitherSpatial {
    pub resolved: Target,
    pub pair: Target,
    stats: Target,
    scratch: Vec<Target>,
    pub(super) coverage_seed: Target,
    coverage_scratch: Vec<Target>,
    coverage_tiles: ShadowTiles,
    coverage_seed_pipeline: RenderPipeline,
    coverage_filter_pipeline: RenderPipeline,
    coverage_groups: Vec<BindGroup>,
    coverage_params: Vec<Buffer>,
    tiles: ShadowTiles,
    layout: BindGroupLayout,
    variance_pipeline: RenderPipeline,
    filter_pipeline: RenderPipeline,
    output_pipeline: RenderPipeline,
    params: Vec<Buffer>,
    groups: Vec<BindGroup>,
    sparse: Option<SparseFilters>,
    native: Option<NativeFilters>,
}

struct NativeFilters {
    variance: ComputePipeline,
    seed: ComputePipeline,
    copy: ComputePipeline,
    variance_group: BindGroup,
    seed_group: BindGroup,
    use_sparse: bool,
    hdr: ComputePipeline,
    coverage: ComputePipeline,
    hdr_groups: Vec<BindGroup>,
    coverage_groups: Vec<BindGroup>,
}

struct SparseFilters {
    hdr: ComputePipeline,
    coverage: ComputePipeline,
    hdr_groups: Vec<BindGroup>,
    coverage_groups: Vec<BindGroup>,
}

impl DitherSpatial {
    pub(super) fn new(
        device: &Device,
        frame: &BindGroupLayout,
        size: (u32, u32),
        hdr: TextureFormat,
        settings: DitheringSettings,
    ) -> Self {
        let shared = graphon_gfx::device_has_async_compute(device)
            && std::env::var("GRAPHON_DITHER_ASYNC").as_deref() == Ok("1");
        let target = |label, format| {
            rt_texture_with_sharing(device, label, format, size, TextureUsages::COPY_SRC, shared)
        };
        let resolved = target("dither resolved HDR", hdr);
        let pair = target("dither paired raw luminance", FORMAT);
        let shared_output = |label| {
            rt_texture_with_sharing(
                device,
                label,
                FORMAT,
                size,
                TextureUsages::COPY_SRC | TextureUsages::STORAGE_BINDING,
                shared,
            )
        };
        let stats = shared_output("dither variance stats");
        let iterations = if settings.spatial {
            settings.atrous_iterations
        } else {
            0
        };
        let use_sparse = settings.adaptive_tiles
            && iterations > 0
            && std::env::var("GRAPHON_DITHER_DENSE_REFERENCE").as_deref() != Ok("1");
        let scratch_target = |label| {
            rt_texture_with_sharing(
                device,
                label,
                FORMAT,
                size,
                TextureUsages::COPY_SRC | TextureUsages::COPY_DST | TextureUsages::STORAGE_BINDING,
                shared,
            )
        };
        let scratch: Vec<_> = (0..iterations.min(2))
            .map(|_| scratch_target("dither atrous scratch"))
            .collect();
        let coverage_seed = shared_output("dither coverage resolved");
        let coverage_scratch: Vec<_> = (0..iterations.min(2))
            .map(|_| scratch_target("dither coverage scratch"))
            .collect();
        let coverage_arrays = [array_view(&coverage_seed.0), array_view(&coverage_seed.0)];
        let coverage_tiles = ShadowTiles::new_with_sharing(
            device,
            size,
            1,
            iterations,
            settings.adaptive_tiles,
            false,
            true,
            &coverage_arrays,
            shared,
        );
        let stats_arrays = [array_view(&stats.0), array_view(&stats.0)];
        let tiles = ShadowTiles::new_with_sharing(
            device,
            size,
            1,
            iterations,
            settings.adaptive_tiles,
            false,
            true,
            &stats_arrays,
            shared,
        );
        let float = TextureSampleType::Float { filterable: false };
        let uint = TextureSampleType::Uint;
        let depth = TextureSampleType::Depth;
        let types = [
            float, float, float, uint, depth, float, uint, depth, float, uint,
        ];
        let mut entries: Vec<_> = types
            .into_iter()
            .enumerate()
            .map(|(i, ty)| BindGroupLayoutEntry {
                visibility: ShaderStages::FRAGMENT | ShaderStages::COMPUTE,
                ..sampled(i as u32, ty)
            })
            .collect();
        entries.push(BindGroupLayoutEntry {
            visibility: ShaderStages::FRAGMENT | ShaderStages::COMPUTE,
            ..uniform(10)
        });
        entries.push(BindGroupLayoutEntry {
            visibility: ShaderStages::FRAGMENT | ShaderStages::COMPUTE,
            ..sampled(11, uint)
        });
        let layout = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("dither spatial inputs"),
            entries: &entries,
        });
        let module = shader(
            device,
            "dither spatial",
            include_str!("../../../../shaders/dither_spatial.wgsl"),
        );
        let make_pipeline = |entry, format| {
            device.create_render_pipeline(&RenderPipelineDescriptor {
                label: Some(entry),
                layout: Some(&pipeline_layout(device, &[Some(frame), Some(&layout)])),
                vertex: fullscreen_vertex_state(&module),
                fragment: Some(FragmentState {
                    module: &module,
                    entry_point: Some(entry),
                    targets: &[Some(ColorTargetState {
                        format,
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
            })
        };
        let variance_pipeline = make_pipeline("fs_variance", FORMAT);
        let filter_pipeline = make_pipeline("fs_atrous", FORMAT);
        let output_pipeline = make_pipeline("fs_output", hdr);
        let coverage_seed_pipeline = make_pipeline("fs_coverage_seed", FORMAT);
        let coverage_filter_pipeline = make_pipeline("fs_coverage_atrous", FORMAT);
        let sparse = use_sparse.then(|| {
            let sparse_layout = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
                label: Some("dither sparse outputs"),
                entries: &[storage(0, FORMAT), list_entry(1, true)],
            });
            let pipeline = |entry| {
                device.create_compute_pipeline(&ComputePipelineDescriptor {
                    label: Some(entry),
                    layout: Some(&pipeline_layout(
                        device,
                        &[Some(frame), Some(&layout), Some(&sparse_layout)],
                    )),
                    module: &module,
                    entry_point: Some(entry),
                    compilation_options: Default::default(),
                    cache: None,
                })
            };
            let groups = |targets: &[Target], tiles: &ShadowTiles| {
                targets
                    .iter()
                    .map(|target| {
                        device.create_bind_group(&BindGroupDescriptor {
                            label: Some("dither sparse output"),
                            layout: &sparse_layout,
                            entries: &[
                                BindGroupEntry {
                                    binding: 0,
                                    resource: BindingResource::TextureView(&target.1),
                                },
                                BindGroupEntry {
                                    binding: 1,
                                    resource: tiles.list(0).as_entire_binding(),
                                },
                            ],
                        })
                    })
                    .collect()
            };
            SparseFilters {
                hdr: pipeline("cs_hdr_sparse"),
                coverage: pipeline("cs_coverage_sparse"),
                hdr_groups: groups(&scratch, &tiles),
                coverage_groups: groups(&coverage_scratch, &coverage_tiles),
            }
        });
        let native = (shared && iterations > 0).then(|| {
            let outputs = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
                label: Some("native dither output"),
                entries: &[storage(0, FORMAT)],
            });
            let pipeline = |entry| {
                device.create_compute_pipeline(&ComputePipelineDescriptor {
                    label: Some(entry),
                    layout: Some(&pipeline_layout(
                        device,
                        &[Some(frame), Some(&layout), Some(&outputs)],
                    )),
                    module: &module,
                    entry_point: Some(entry),
                    compilation_options: Default::default(),
                    cache: None,
                })
            };
            let group = |target: &Target| {
                device.create_bind_group(&BindGroupDescriptor {
                    label: Some("native dither destination"),
                    layout: &outputs,
                    entries: &[BindGroupEntry {
                        binding: 0,
                        resource: BindingResource::TextureView(&target.1),
                    }],
                })
            };
            let groups = |targets: &[Target]| targets.iter().map(group).collect();
            NativeFilters {
                variance: pipeline("cs_variance"),
                seed: pipeline("cs_coverage_seed"),
                copy: pipeline("cs_copy"),
                variance_group: group(&stats),
                seed_group: group(&coverage_seed),
                use_sparse: use_sparse
                    && std::env::var("GRAPHON_DITHER_NATIVE_SPARSE").as_deref() == Ok("1"),
                hdr: pipeline("cs_hdr_dense"),
                coverage: pipeline("cs_coverage_dense"),
                hdr_groups: groups(&scratch),
                coverage_groups: groups(&coverage_scratch),
            }
        });
        let coverage_params = (0..=iterations)
            .map(|i| {
                params_buffer(
                    device,
                    [
                        (1u32 << i.saturating_sub(1))
                            | if settings.adaptive_tiles { 256 } else { 0 },
                        0,
                        settings.variance_sensitivity.to_bits(),
                        settings.normal_sharpness.to_bits(),
                    ],
                )
            })
            .collect();
        let params = (0..iterations + 2)
            .map(|i| {
                params_buffer(
                    device,
                    [
                        (1u32 << i.saturating_sub(1))
                            | if settings.adaptive_tiles { 256 } else { 0 },
                        u32::from(i == 1),
                        settings.variance_sensitivity.to_bits(),
                        settings.normal_sharpness.to_bits(),
                    ],
                )
            })
            .collect();
        Self {
            resolved,
            pair,
            stats,
            scratch,
            coverage_seed,
            coverage_scratch,
            coverage_tiles,
            coverage_seed_pipeline,
            coverage_filter_pipeline,
            coverage_groups: Vec::new(),
            coverage_params,
            tiles,
            layout,
            variance_pipeline,
            filter_pipeline,
            output_pipeline,
            params,
            groups: Vec::new(),
            sparse,
            native,
        }
    }

    pub(super) fn bind(
        &mut self,
        device: &Device,
        diagnostics: &TextureView,
        guides: [&TextureView; 5],
        actual_mask: &TextureView,
    ) {
        let budget = self.tiles.budget_texture().create_view(&Default::default());
        let iterations = self.params.len() - 2;
        self.groups = (0..iterations + 2)
            .map(|i| {
                let source = if i <= 1 {
                    &self.resolved.1
                } else {
                    &self.scratch[(i - 2) % 2].1
                };
                // The statistics pass writes stats; bind a harmless distinct
                // texture in its unused stats slot to avoid attachment aliasing.
                let stats = if i == 0 { &self.pair.1 } else { &self.stats.1 };
                let views = [
                    source,
                    &self.pair.1,
                    diagnostics,
                    guides[0],
                    guides[1],
                    guides[2],
                    guides[3],
                    guides[4],
                    stats,
                    &budget,
                ];
                let mut entries = super::shadow_denoiser::entries(&views);
                entries.push(BindGroupEntry {
                    binding: 10,
                    resource: self.params[i].as_entire_binding(),
                });
                entries.push(BindGroupEntry {
                    binding: 11,
                    resource: BindingResource::TextureView(actual_mask),
                });
                device.create_bind_group(&BindGroupDescriptor {
                    label: Some("dither spatial iteration"),
                    layout: &self.layout,
                    entries: &entries,
                })
            })
            .collect();
        let coverage_budget = self
            .coverage_tiles
            .budget_texture()
            .create_view(&Default::default());
        self.coverage_groups = (0..=iterations)
            .map(|i| {
                let source = if i == 0 {
                    &self.resolved.1
                } else if i == 1 {
                    &self.coverage_seed.1
                } else {
                    &self.coverage_scratch[(i - 2) % 2].1
                };
                let views = [
                    source,
                    &self.pair.1,
                    diagnostics,
                    guides[0],
                    guides[1],
                    guides[2],
                    guides[3],
                    guides[4],
                    &self.stats.1,
                    &coverage_budget,
                ];
                let mut entries = super::shadow_denoiser::entries(&views);
                entries.push(BindGroupEntry {
                    binding: 10,
                    resource: self.coverage_params[i].as_entire_binding(),
                });
                entries.push(BindGroupEntry {
                    binding: 11,
                    resource: BindingResource::TextureView(actual_mask),
                });
                device.create_bind_group(&BindGroupDescriptor {
                    label: Some("dither coverage iteration"),
                    layout: &self.layout,
                    entries: &entries,
                })
            })
            .collect();
    }

    pub(super) fn init_native(&self, device: &Device, encoder: &mut wgpu::CommandEncoder) {
        if self.native.is_none() {
            return;
        }
        for target in [&self.resolved, &self.pair, &self.stats, &self.coverage_seed]
            .into_iter()
            .chain(self.scratch.iter())
            .chain(self.coverage_scratch.iter())
        {
            super::dither_camera::clear_shared_attachment(encoder, &target.1, false);
        }
        super::shadow_tiles::zero_textures(
            device,
            encoder,
            [
                self.tiles.budget_texture(),
                self.coverage_tiles.budget_texture(),
            ]
            .into_iter(),
        );
    }

    pub(super) fn run_native(
        &self,
        ctx: &mut crate::stage::FrameContext<wgpu::ComputeCommandEncoder>,
        frame: &BindGroup,
    ) {
        let native = self.native.as_ref().expect("native dither resources");
        let iterations = self.params.len() - 2;
        let size = self.resolved.0.size();
        let grid = (size.width.div_ceil(8), size.height.div_ceil(8));
        Self::dispatch_native(
            ctx,
            frame,
            &native.variance,
            &self.groups[0],
            &native.variance_group,
            grid,
            "dither native variance",
        );
        let stamp = ctx.gpu_stamp_compute("dither HDR classify");
        self.tiles.classify(ctx.encoder, 0, stamp);
        Self::dispatch_native(
            ctx,
            frame,
            &native.seed,
            &self.coverage_groups[0],
            &native.seed_group,
            grid,
            "dither native coverage seed",
        );
        let stamp = ctx.gpu_stamp_compute("dither coverage classify");
        self.coverage_tiles.classify(ctx.encoder, 0, stamp);
        for (is_hdr, pipeline, inputs, outputs, tiles) in [
            (
                true,
                &native.hdr,
                &self.groups,
                &native.hdr_groups,
                &self.tiles,
            ),
            (
                false,
                &native.coverage,
                &self.coverage_groups,
                &native.coverage_groups,
                &self.coverage_tiles,
            ),
        ] {
            let label = if is_hdr {
                "dither native HDR atrous"
            } else {
                "dither native coverage atrous"
            };
            for i in 0..iterations {
                let input = &inputs[i + 1];
                let output = &outputs[i % 2];
                if let Some(sparse) = self
                    .sparse
                    .as_ref()
                    .filter(|_| native.use_sparse && (!is_hdr || i > 0))
                {
                    let (pipeline, groups) = if is_hdr {
                        (&sparse.hdr, &sparse.hdr_groups)
                    } else {
                        (&sparse.coverage, &sparse.coverage_groups)
                    };
                    let compact = ctx.gpu_stamp_compute(format!("{label} compact"));
                    let args = ctx.gpu_stamp_compute(format!("{label} args"));
                    tiles.compact(ctx.encoder, i, compact, args);
                    Self::dispatch_native(
                        ctx,
                        frame,
                        &native.copy,
                        input,
                        output,
                        grid,
                        "dither native copy",
                    );
                    let stamp = ctx.gpu_stamp_compute(label);
                    let mut pass = ctx.encoder.begin_compute_pass(&ComputePassDescriptor {
                        label: Some(label),
                        timestamp_writes: stamp,
                    });
                    pass.set_pipeline(pipeline);
                    pass.set_bind_group(0, frame, &[]);
                    pass.set_bind_group(1, input, &[]);
                    pass.set_bind_group(2, &groups[i % 2], &[]);
                    pass.dispatch_workgroups_indirect(tiles.args(i), 0);
                } else {
                    Self::dispatch_native(ctx, frame, pipeline, input, output, grid, label);
                }
            }
        }
    }

    fn dispatch_native(
        ctx: &mut crate::stage::FrameContext<wgpu::ComputeCommandEncoder>,
        frame: &BindGroup,
        pipeline: &ComputePipeline,
        inputs: &BindGroup,
        output: &BindGroup,
        grid: (u32, u32),
        label: &'static str,
    ) {
        let stamp = ctx.gpu_stamp_compute(label);
        let mut pass = ctx.encoder.begin_compute_pass(&ComputePassDescriptor {
            label: Some(label),
            timestamp_writes: stamp,
        });
        pass.set_pipeline(pipeline);
        pass.set_bind_group(0, frame, &[]);
        pass.set_bind_group(1, inputs, &[]);
        pass.set_bind_group(2, output, &[]);
        pass.dispatch_workgroups(grid.0, grid.1, 1);
    }

    pub(super) fn finish_native(
        &self,
        ctx: &mut crate::stage::FrameContext,
        frame: &BindGroup,
        out: &TextureView,
    ) {
        Self::draw_group(
            ctx,
            frame,
            self.groups.last().expect("dither output group"),
            &self.output_pipeline,
            out,
            "dither HDR output",
        );
    }

    pub(super) fn run(
        &self,
        ctx: &mut crate::stage::FrameContext,
        frame: &BindGroup,
        out: &TextureView,
    ) {
        Self::draw_group(
            ctx,
            frame,
            &self.groups[0],
            &self.variance_pipeline,
            &self.stats.1,
            "dither variance",
        );
        let iterations = self.params.len() - 2;
        if iterations > 0 {
            let stamp = ctx.gpu_stamp_compute("dither HDR classify");
            self.tiles.classify(ctx.encoder, 0, stamp);
            for i in 0..iterations {
                // The first pass initializes variance even for inactive tiles.
                if let Some(sparse) = self.sparse.as_ref().filter(|_| i > 0) {
                    Self::dispatch_sparse(
                        ctx,
                        frame,
                        &self.groups[i + 1],
                        &sparse.hdr,
                        &sparse.hdr_groups[i % 2],
                        &self.tiles,
                        i,
                        &self.scratch[(i - 1) % 2].0,
                        &self.scratch[i % 2].0,
                        "dither HDR sparse",
                    );
                } else {
                    Self::draw_group(
                        ctx,
                        frame,
                        &self.groups[i + 1],
                        &self.filter_pipeline,
                        &self.scratch[i % 2].1,
                        "dither HDR dense",
                    );
                }
            }
        }
        Self::draw_group(
            ctx,
            frame,
            &self.groups[iterations + 1],
            &self.output_pipeline,
            out,
            "dither HDR output",
        );
        Self::draw_group(
            ctx,
            frame,
            &self.coverage_groups[0],
            &self.coverage_seed_pipeline,
            &self.coverage_seed.1,
            "dither coverage seed",
        );
        if iterations > 0 {
            let stamp = ctx.gpu_stamp_compute("dither coverage classify");
            self.coverage_tiles.classify(ctx.encoder, 0, stamp);
            for i in 0..iterations {
                if let Some(sparse) = &self.sparse {
                    let source = if i == 0 {
                        &self.coverage_seed.0
                    } else {
                        &self.coverage_scratch[(i - 1) % 2].0
                    };
                    Self::dispatch_sparse(
                        ctx,
                        frame,
                        &self.coverage_groups[i + 1],
                        &sparse.coverage,
                        &sparse.coverage_groups[i % 2],
                        &self.coverage_tiles,
                        i,
                        source,
                        &self.coverage_scratch[i % 2].0,
                        "dither coverage sparse",
                    );
                } else {
                    Self::draw_group(
                        ctx,
                        frame,
                        &self.coverage_groups[i + 1],
                        &self.coverage_filter_pipeline,
                        &self.coverage_scratch[i % 2].1,
                        "dither coverage dense",
                    );
                }
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn dispatch_sparse(
        ctx: &mut crate::stage::FrameContext,
        frame: &BindGroup,
        inputs: &BindGroup,
        pipeline: &ComputePipeline,
        output: &BindGroup,
        tiles: &ShadowTiles,
        iteration: usize,
        source: &Texture,
        destination: &Texture,
        label: &'static str,
    ) {
        let compact_stamp = ctx.gpu_stamp_compute(format!("{label} compact"));
        let args_stamp = ctx.gpu_stamp_compute(format!("{label} args"));
        tiles.compact(ctx.encoder, iteration, compact_stamp, args_stamp);
        // Preserve every inactive pixel, including partially filled edge tiles.
        ctx.gpu_region(&format!("{label} copy"), |encoder| {
            encoder.copy_texture_to_texture(
                source.as_image_copy(),
                destination.as_image_copy(),
                source.size(),
            );
        });
        let stamp = ctx.gpu_stamp_compute(label);
        let mut pass = ctx.encoder.begin_compute_pass(&ComputePassDescriptor {
            label: Some(label),
            timestamp_writes: stamp,
        });
        pass.set_pipeline(pipeline);
        pass.set_bind_group(0, frame, &[]);
        pass.set_bind_group(1, inputs, &[]);
        pass.set_bind_group(2, output, &[]);
        pass.dispatch_workgroups_indirect(tiles.args(iteration), 0);
    }

    fn draw_group(
        ctx: &mut crate::stage::FrameContext,
        frame: &BindGroup,
        group: &BindGroup,
        pipeline: &RenderPipeline,
        target: &TextureView,
        label: &'static str,
    ) {
        let stamp = ctx.gpu_stamp(label);
        let mut pass = ctx.encoder.begin_render_pass(&RenderPassDescriptor {
            label: Some(label),
            color_attachments: &[Some(RenderPassColorAttachment {
                view: target,
                resolve_target: None,
                ops: Operations {
                    load: LoadOp::Clear(Color::TRANSPARENT),
                    store: StoreOp::Store,
                },
                depth_slice: None,
            })],
            depth_stencil_attachment: None,
            timestamp_writes: stamp,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        pass.set_pipeline(pipeline);
        pass.set_bind_group(0, frame, &[]);
        pass.set_bind_group(1, group, &[]);
        pass.draw(0..3, 0..1);
    }

    pub(super) fn coverage_view(&self) -> &TextureView {
        let n = self.coverage_params.len() - 1;
        if n == 0 {
            &self.coverage_seed.1
        } else {
            &self.coverage_scratch[(n - 1) % 2].1
        }
    }

    pub(super) fn readback_source(
        &self,
        label: &str,
    ) -> Option<(Texture, TextureFormat, (u32, u32))> {
        let target = match label {
            "dither resolved HDR" => &self.resolved,
            "dither paired raw luminance" => &self.pair,
            "dither variance stats" => &self.stats,
            "dither coverage resolved" => &self.coverage_seed,
            "dither coverage filtered" => {
                let n = self.coverage_params.len() - 1;
                if n == 0 {
                    &self.coverage_seed
                } else {
                    &self.coverage_scratch[(n - 1) % 2]
                }
            }
            "dither coverage tile budget" if self.coverage_params.len() > 1 => {
                return Some(self.coverage_tiles.readback_source())
            }
            "dither tile budget" if self.params.len() > 2 => {
                return Some(self.tiles.readback_source())
            }
            _ => return None,
        };
        Some((
            target.0.clone(),
            target.0.format(),
            (target.0.width(), target.0.height()),
        ))
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn antithetic_variance_matches_discrete_ranks() {
        for coverage in 0..=256 {
            let alpha = coverage as f64 / 256.0;
            let mut sum = 0.0;
            let mut square = 0.0;
            for rank in 0..256 {
                let u = (rank as f64 + 0.5) / 256.0;
                let pair = (u <= alpha) as u8 as f64 * 0.5 + (1.0 - u <= alpha) as u8 as f64 * 0.5;
                sum += pair;
                square += pair * pair;
            }
            let mean = sum / 256.0;
            let measured = square / 256.0 - mean * mean;
            let m = alpha.min(1.0 - alpha);
            assert!((mean - alpha).abs() < 1e-12);
            assert!((measured - m * (0.5 - m)).abs() < 1e-12);
        }
    }
}
