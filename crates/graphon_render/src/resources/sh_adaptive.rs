//! Multi-scale signed SH GI filtering after the temporal history commit.
use super::directional_sh::{
    create_directional_sh_pipeline, DirectionalShResources, DirectionalShSet, GI_SH_FORMAT,
};
use super::frame_init::pipeline_layout;
use super::shadow_denoiser::{params_buffer, sampled, storage, uniform};
use super::*;
use crate::snapshot::ShadowDenoiserSettings;
use wgpu::{
    Color, CommandEncoder, ComputePassDescriptor, LoadOp, Operations, RenderPassColorAttachment,
    RenderPassDescriptor, StoreOp,
};

type Target = (Texture, TextureView);
pub(crate) struct ShAdaptive {
    size: (u32, u32),
    scratch: Vec<[Target; 4]>,
    _budget: Target,
    classify: ComputePipeline,
    classify_group: BindGroup,
    filter: RenderPipeline,
    groups: Vec<BindGroup>,
}
fn tex(binding: u32, view: &TextureView) -> BindGroupEntry<'_> {
    BindGroupEntry {
        binding,
        resource: BindingResource::TextureView(view),
    }
}
impl ShAdaptive {
    pub(crate) fn new(
        device: &Device,
        sh: &DirectionalShResources,
        settings: ShadowDenoiserSettings,
    ) -> Self {
        let size = sh.size();
        let geometry = sh
            .temporal()
            .expect("SH temporal geometry")
            .geometry_history()
            .create_view(&Default::default());
        let n = settings.atrous_iterations as usize;
        let scratch: Vec<[Target; 4]> = (0..(n - 1).min(2))
            .map(|_| {
                std::array::from_fn(|_| {
                    rt_texture(
                        device,
                        "SH atrous scratch",
                        GI_SH_FORMAT,
                        size,
                        TextureUsages::empty(),
                    )
                })
            })
            .collect();
        let budget = rt_texture(
            device,
            "SH atrous budget",
            TextureFormat::R32Uint,
            (size.0.div_ceil(8), size.1.div_ceil(8)),
            TextureUsages::STORAGE_BINDING,
        );
        let float = TextureSampleType::Float { filterable: false };
        let common = [
            sampled(0, float),
            sampled(1, float),
            sampled(2, float),
            sampled(3, float),
            sampled(4, TextureSampleType::Uint),
        ];
        let layout = |entries: &[BindGroupLayoutEntry]| {
            device.create_bind_group_layout(&BindGroupLayoutDescriptor {
                label: Some("SH adaptive layout"),
                entries,
            })
        };
        let mut classify_entries = common.to_vec();
        classify_entries.push(storage(6, TextureFormat::R32Uint));
        let classify_layout = layout(&classify_entries);
        let mut filter_entries = common.to_vec();
        filter_entries.extend([uniform(5), sampled(7, TextureSampleType::Uint)]);
        for e in &mut filter_entries {
            e.visibility = ShaderStages::FRAGMENT;
        }
        let filter_layout = layout(&filter_entries);
        let module = shader(
            device,
            "SH adaptive atrous",
            include_str!("../../../../shaders/gi_sh_atrous.wgsl"),
        );
        let classify = device.create_compute_pipeline(&ComputePipelineDescriptor {
            label: Some("SH adaptive classify"),
            layout: Some(&pipeline_layout(device, &[None, Some(&classify_layout)])),
            module: &module,
            entry_point: Some("cs_sh_classify"),
            compilation_options: Default::default(),
            cache: None,
        });
        let filter = create_directional_sh_pipeline(
            device,
            "SH adaptive atrous",
            &module,
            "fs_sh_atrous",
            &[None, Some(&filter_layout)],
        );
        let history = sh.set(DirectionalShSet::History).views();
        let group = |layout: &BindGroupLayout, entries: &[BindGroupEntry]| {
            device.create_bind_group(&BindGroupDescriptor {
                label: Some("SH adaptive group"),
                layout,
                entries,
            })
        };
        let mut entries: Vec<_> = history
            .iter()
            .enumerate()
            .map(|(i, v)| tex(i as u32, v))
            .collect();
        entries.extend([tex(4, &geometry), tex(6, &budget.1)]);
        let classify_group = group(&classify_layout, &entries);
        let groups = (0..n)
            .map(|i| {
                let views = if i == 0 {
                    history.each_ref()
                } else {
                    scratch[(i - 1) % 2].each_ref().map(|t| &t.1)
                };
                let params = params_buffer(
                    device,
                    [
                        (1 << i) | if settings.adaptive_tiles { 256 } else { 0 },
                        0,
                        settings.variance_sensitivity.to_bits(),
                        settings.normal_sharpness.to_bits(),
                    ],
                );
                let mut entries: Vec<_> = views
                    .iter()
                    .enumerate()
                    .map(|(i, v)| tex(i as u32, v))
                    .collect();
                entries.extend([
                    tex(4, &geometry),
                    BindGroupEntry {
                        binding: 5,
                        resource: params.as_entire_binding(),
                    },
                    tex(7, &budget.1),
                ]);
                group(&filter_layout, &entries)
            })
            .collect();
        Self {
            size,
            scratch,
            _budget: budget,
            classify,
            classify_group,
            filter,
            groups,
        }
    }
    pub(crate) fn run(&self, encoder: &mut CommandEncoder, sh: &DirectionalShResources) {
        {
            let mut pass = encoder.begin_compute_pass(&ComputePassDescriptor {
                label: Some("SH adaptive classify"),
                timestamp_writes: None,
            });
            pass.set_pipeline(&self.classify);
            pass.set_bind_group(1, &self.classify_group, &[]);
            pass.dispatch_workgroups(self.size.0.div_ceil(8), self.size.1.div_ceil(8), 1);
        }
        for (i, group) in self.groups.iter().enumerate() {
            let views = if i + 1 == self.groups.len() {
                sh.set(DirectionalShSet::Filtered).views().each_ref()
            } else {
                self.scratch[i % 2].each_ref().map(|t| &t.1)
            };
            let attachments = views.map(|view| {
                Some(RenderPassColorAttachment {
                    view,
                    resolve_target: None,
                    ops: Operations {
                        load: LoadOp::Clear(Color::TRANSPARENT),
                        store: StoreOp::Store,
                    },
                    depth_slice: None,
                })
            });
            let mut pass = encoder.begin_render_pass(&RenderPassDescriptor {
                label: Some("SH adaptive atrous"),
                color_attachments: &attachments,
                ..Default::default()
            });
            pass.set_pipeline(&self.filter);
            pass.set_bind_group(1, group, &[]);
            pass.draw(0..3, 0..1);
        }
    }
}
