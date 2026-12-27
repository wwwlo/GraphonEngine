//! Nonrecursive spatial froxel adapter. The temporal volumes remain intact.
use super::frame_init::pipeline_layout;
use super::shadow_denoiser::{params_buffer, sampled, storage, uniform};
use super::*;
use crate::snapshot::DitheringSettings;
use wgpu::{CommandEncoder, ComputePassDescriptor};

type Target = (Texture, TextureView);
pub(crate) struct FogSpatial {
    pub(crate) grid: (u32, u32, u32),
    stats: ComputePipeline,
    classify: ComputePipeline,
    filter: ComputePipeline,
    stats_groups: [BindGroup; 2],
    classify_groups: [BindGroup; 2],
    filter_groups: [Vec<BindGroup>; 2],
    apply_group: BindGroup,
    _signal: [Target; 2],
    _variance: [Target; 2],
    _budget: Target,
}
fn volume(device: &Device, label: &str, grid: (u32, u32, u32), format: TextureFormat) -> Target {
    let texture = device.create_texture(&TextureDescriptor {
        label: Some(label),
        size: Extent3d {
            width: grid.0,
            height: grid.1,
            depth_or_array_layers: grid.2,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: TextureDimension::D3,
        format,
        usage: TextureUsages::STORAGE_BINDING | TextureUsages::TEXTURE_BINDING,
        view_formats: &[],
    });
    let view = texture.create_view(&Default::default());
    (texture, view)
}
fn entry_3d(mut e: BindGroupLayoutEntry) -> BindGroupLayoutEntry {
    match &mut e.ty {
        BindingType::Texture { view_dimension, .. }
        | BindingType::StorageTexture { view_dimension, .. } => {
            *view_dimension = TextureViewDimension::D3
        }
        _ => {}
    }
    e
}
fn tex(binding: u32, view: &TextureView) -> BindGroupEntry<'_> {
    BindGroupEntry {
        binding,
        resource: BindingResource::TextureView(view),
    }
}
impl FogSpatial {
    pub(crate) fn new(device: &Device, r: &FrameResources, settings: DitheringSettings) -> Self {
        let grid = r.fog_grid;
        let signal = std::array::from_fn(|_| {
            volume(
                device,
                "fog spatial signal",
                grid,
                TextureFormat::Rgba16Float,
            )
        });
        let variance = std::array::from_fn(|_| {
            volume(
                device,
                "fog spatial variance",
                grid,
                TextureFormat::Rgba16Float,
            )
        });
        let budget = volume(
            device,
            "fog spatial budget",
            (grid.0.div_ceil(4), grid.1.div_ceil(4), grid.2.div_ceil(4)),
            TextureFormat::R32Uint,
        );
        let sample = |i| entry_3d(sampled(i, TextureSampleType::Float { filterable: false }));
        let store = |i| entry_3d(storage(i, TextureFormat::Rgba16Float));
        let layout = |entries: &[BindGroupLayoutEntry]| {
            device.create_bind_group_layout(&BindGroupLayoutDescriptor {
                label: Some("fog spatial layout"),
                entries,
            })
        };
        let stats_layout = layout(&[sample(0), store(3)]);
        let classify_layout = layout(&[
            sample(0),
            sample(1),
            entry_3d(storage(5, TextureFormat::R32Uint)),
        ]);
        let filter_layout = layout(&[
            sample(0),
            sample(1),
            store(2),
            store(3),
            uniform(4),
            entry_3d(sampled(6, TextureSampleType::Uint)),
        ]);
        let module = shader(
            device,
            "fog spatial",
            include_str!("../../../../shaders/fog_atrous.wgsl"),
        );
        let pipeline = |entry, layout: &BindGroupLayout| {
            device.create_compute_pipeline(&ComputePipelineDescriptor {
                label: Some(entry),
                layout: Some(&pipeline_layout(device, &[Some(layout)])),
                module: &module,
                entry_point: Some(entry),
                compilation_options: Default::default(),
                cache: None,
            })
        };
        let stats = pipeline("cs_fog_stats", &stats_layout);
        let classify = pipeline("cs_fog_classify", &classify_layout);
        let filter = pipeline("cs_fog_filter", &filter_layout);
        let group = |layout: &BindGroupLayout, entries: &[BindGroupEntry]| {
            device.create_bind_group(&BindGroupDescriptor {
                label: Some("fog spatial group"),
                layout,
                entries,
            })
        };
        let inputs = [&r.fog_volume_view_a, &r.fog_volume_view_b];
        let stats_groups =
            inputs.map(|v| group(&stats_layout, &[tex(0, v), tex(3, &variance[0].1)]));
        let classify_groups = inputs.map(|v| {
            group(
                &classify_layout,
                &[tex(0, v), tex(1, &variance[0].1), tex(5, &budget.1)],
            )
        });
        let n = settings.atrous_iterations as usize;
        let filter_groups = inputs.map(|input| {
            (0..n)
                .map(|i| {
                    let src = if i == 0 {
                        input
                    } else {
                        &signal[(i - 1) % 2].1
                    };
                    let params = params_buffer(
                        device,
                        [
                            1 << i,
                            u32::from(settings.adaptive_tiles),
                            settings.variance_sensitivity.to_bits(),
                            0,
                        ],
                    );
                    group(
                        &filter_layout,
                        &[
                            tex(0, src),
                            tex(1, &variance[i % 2].1),
                            tex(2, &signal[i % 2].1),
                            tex(3, &variance[1 - i % 2].1),
                            BindGroupEntry {
                                binding: 4,
                                resource: params.as_entire_binding(),
                            },
                            tex(6, &budget.1),
                        ],
                    )
                })
                .collect()
        });
        let apply_group = group(
            &r.bgl_fog_apply,
            &[
                tex(0, &signal[(n - 1) % 2].1),
                BindGroupEntry {
                    binding: 1,
                    resource: BindingResource::Sampler(&r.linear_sampler),
                },
                tex(2, &r.rt.depth),
                tex(3, &r.rt.gi_applied),
                tex(5, &r.rt.particle_depth_test),
                tex(6, &r.shadow_atlas_view),
                BindGroupEntry {
                    binding: 7,
                    resource: BindingResource::Sampler(&r.comparison_sampler),
                },
                BindGroupEntry {
                    binding: 4,
                    resource: r.fog_params_buffer.as_entire_binding(),
                },
            ],
        );
        Self {
            grid,
            stats,
            classify,
            filter,
            stats_groups,
            classify_groups,
            filter_groups,
            apply_group,
            _signal: signal,
            _variance: variance,
            _budget: budget,
        }
    }
    pub(crate) fn run(&self, encoder: &mut CommandEncoder, parity: usize) {
        let run = |encoder: &mut CommandEncoder, pipeline: &ComputePipeline, group: &BindGroup| {
            let mut pass = encoder.begin_compute_pass(&ComputePassDescriptor {
                label: Some("fog variance-guided atrous"),
                timestamp_writes: None,
            });
            pass.set_pipeline(pipeline);
            pass.set_bind_group(0, group, &[]);
            pass.dispatch_workgroups(
                self.grid.0.div_ceil(4),
                self.grid.1.div_ceil(4),
                self.grid.2.div_ceil(4),
            );
        };
        run(encoder, &self.stats, &self.stats_groups[parity]);
        run(encoder, &self.classify, &self.classify_groups[parity]);
        for group in &self.filter_groups[parity] {
            run(encoder, &self.filter, group);
        }
    }
    pub(crate) fn apply_group(&self) -> &BindGroup {
        &self.apply_group
    }
}
