//! Camera adapter for the shared variance-guided spatial filter.
use super::frame_init::{fullscreen_vertex_state, pipeline_layout};
use super::shadow_denoiser::{params_buffer, sampled, uniform};
use super::shadow_tiles::{array_view, ShadowTiles};
use super::*;
use crate::snapshot::ShadowDenoiserSettings;
use wgpu::{Color, LoadOp, Operations, RenderPassColorAttachment, RenderPassDescriptor, StoreOp};

type Target = (Texture, TextureView);
const FORMAT: TextureFormat = TextureFormat::Rgba16Float;

pub(super) struct DitherSpatial {
    pub resolved: Target,
    pub pair: Target,
    stats: Target,
    scratch: Vec<Target>,
    coverage_seed: Target,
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
}

impl DitherSpatial {
    pub(super) fn new(
        device: &Device,
        frame: &BindGroupLayout,
        size: (u32, u32),
        hdr: TextureFormat,
        settings: ShadowDenoiserSettings,
    ) -> Self {
        let target =
            |label, format| rt_texture(device, label, format, size, TextureUsages::COPY_SRC);
        let resolved = target("dither resolved HDR", hdr);
        let pair = target("dither paired raw luminance", FORMAT);
        let stats = target("dither variance stats", FORMAT);
        let iterations = if settings.spatial {
            settings.atrous_iterations
        } else {
            0
        };
        let scratch = (0..iterations.min(2))
            .map(|_| target("dither atrous scratch", FORMAT))
            .collect();
        let coverage_seed = target("dither coverage resolved", FORMAT);
        let coverage_scratch = (0..iterations.min(2))
            .map(|_| target("dither coverage scratch", FORMAT))
            .collect();
        let coverage_arrays = [array_view(&coverage_seed.0), array_view(&coverage_seed.0)];
        let coverage_tiles = ShadowTiles::new(
            device,
            size,
            1,
            iterations,
            settings.adaptive_tiles,
            false,
            true,
            &coverage_arrays,
        );
        let stats_arrays = [array_view(&stats.0), array_view(&stats.0)];
        let tiles = ShadowTiles::new(
            device,
            size,
            1,
            iterations,
            settings.adaptive_tiles,
            false,
            true,
            &stats_arrays,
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
                visibility: ShaderStages::FRAGMENT,
                ..sampled(i as u32, ty)
            })
            .collect();
        entries.push(BindGroupLayoutEntry {
            visibility: ShaderStages::FRAGMENT,
            ..uniform(10)
        });
        entries.push(BindGroupLayoutEntry {
            visibility: ShaderStages::FRAGMENT,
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
                        1u32 << i.saturating_sub(1),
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

    pub(super) fn run(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        frame: &BindGroup,
        out: &TextureView,
    ) {
        self.draw(encoder, frame, 0, &self.variance_pipeline, &self.stats.1);
        let iterations = self.params.len() - 2;
        if iterations > 0 {
            self.tiles.classify(encoder, 0, None);
            for i in 0..iterations {
                self.draw(
                    encoder,
                    frame,
                    i + 1,
                    &self.filter_pipeline,
                    &self.scratch[i % 2].1,
                );
            }
        }
        self.draw(encoder, frame, iterations + 1, &self.output_pipeline, out);
        Self::draw_group(
            encoder,
            frame,
            &self.coverage_groups[0],
            &self.coverage_seed_pipeline,
            &self.coverage_seed.1,
        );
        if iterations > 0 {
            self.coverage_tiles.classify(encoder, 0, None);
            for i in 0..iterations {
                Self::draw_group(
                    encoder,
                    frame,
                    &self.coverage_groups[i + 1],
                    &self.coverage_filter_pipeline,
                    &self.coverage_scratch[i % 2].1,
                );
            }
        }
    }

    fn draw(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        frame: &BindGroup,
        group: usize,
        pipeline: &RenderPipeline,
        target: &TextureView,
    ) {
        Self::draw_group(encoder, frame, &self.groups[group], pipeline, target);
    }

    fn draw_group(
        encoder: &mut wgpu::CommandEncoder,
        frame: &BindGroup,
        group: &BindGroup,
        pipeline: &RenderPipeline,
        target: &TextureView,
    ) {
        let mut pass = encoder.begin_render_pass(&RenderPassDescriptor {
            label: Some("dither spatial pass"),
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
            timestamp_writes: None,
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
