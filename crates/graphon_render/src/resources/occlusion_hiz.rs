//! Independent conservative MAX hierarchy; never reads depth_merged.
use super::frame_init::pipeline_layout;
use super::*;

pub(crate) struct OcclusionHiZ {
    _texture: Texture,
    pub(crate) view: TextureView,
    size: (u32, u32),
    seed: ComputePipeline,
    down: ComputePipeline,
    seed_group: BindGroup,
    down_groups: Vec<BindGroup>,
}

impl OcclusionHiZ {
    pub(crate) fn new(device: &Device, size: (u32, u32), depth: &TextureView) -> Self {
        let size = (size.0.max(1), size.1.max(1));
        let levels = u32::BITS - size.0.max(size.1).leading_zeros();
        let texture = device.create_texture(&TextureDescriptor {
            label: Some("occlusion MAX Hi-Z"),
            size: Extent3d {
                width: size.0,
                height: size.1,
                depth_or_array_layers: 1,
            },
            mip_level_count: levels,
            sample_count: 1,
            dimension: TextureDimension::D2,
            format: TextureFormat::R32Float,
            usage: TextureUsages::TEXTURE_BINDING | TextureUsages::STORAGE_BINDING,
            view_formats: &[],
        });
        let view = texture.create_view(&TextureViewDescriptor::default());
        let mips: Vec<_> = (0..levels)
            .map(|level| {
                texture.create_view(&TextureViewDescriptor {
                    base_mip_level: level,
                    mip_level_count: Some(1),
                    ..Default::default()
                })
            })
            .collect();
        let layout = |binding, sample_type| {
            device.create_bind_group_layout(&BindGroupLayoutDescriptor {
                label: Some("occlusion MAX Hi-Z"),
                entries: &[
                    BindGroupLayoutEntry {
                        binding,
                        visibility: ShaderStages::COMPUTE,
                        ty: BindingType::Texture {
                            sample_type,
                            view_dimension: TextureViewDimension::D2,
                            multisampled: false,
                        },
                        count: None,
                    },
                    BindGroupLayoutEntry {
                        binding: binding + 1,
                        visibility: ShaderStages::COMPUTE,
                        ty: BindingType::StorageTexture {
                            access: wgpu::StorageTextureAccess::WriteOnly,
                            format: TextureFormat::R32Float,
                            view_dimension: TextureViewDimension::D2,
                        },
                        count: None,
                    },
                ],
            })
        };
        let seed_layout = layout(0, TextureSampleType::Depth);
        let down_layout = layout(2, TextureSampleType::Float { filterable: false });
        let module = shader(
            device,
            "occlusion MAX Hi-Z",
            include_str!("../../../../shaders/depth_pyramid.wgsl"),
        );
        let pipeline = |layout, entry| {
            device.create_compute_pipeline(&ComputePipelineDescriptor {
                label: Some("occlusion MAX Hi-Z"),
                layout: Some(&pipeline_layout(device, &[Some(layout)])),
                module: &module,
                entry_point: Some(entry),
                compilation_options: Default::default(),
                cache: None,
            })
        };
        let group = |layout, binding, src, dst| {
            device.create_bind_group(&BindGroupDescriptor {
                label: Some("occlusion MAX Hi-Z mip"),
                layout,
                entries: &[
                    BindGroupEntry {
                        binding,
                        resource: BindingResource::TextureView(src),
                    },
                    BindGroupEntry {
                        binding: binding + 1,
                        resource: BindingResource::TextureView(dst),
                    },
                ],
            })
        };
        let seed = pipeline(&seed_layout, "cs_seed");
        let down = pipeline(&down_layout, "cs_downsample_max");
        let seed_group = group(&seed_layout, 0, depth, &mips[0]);
        let down_groups = mips
            .windows(2)
            .map(|pair| group(&down_layout, 2, &pair[0], &pair[1]))
            .collect();
        Self {
            _texture: texture,
            view,
            size,
            seed,
            down,
            seed_group,
            down_groups,
        }
    }

    pub(crate) fn levels(&self) -> usize {
        self.down_groups.len() + 1
    }

    pub(crate) fn run(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        stamps: Vec<Option<wgpu::ComputePassTimestampWrites<'_>>>,
    ) {
        let mut stamps = stamps.into_iter();
        for (level, group) in std::iter::once(&self.seed_group)
            .chain(self.down_groups.iter())
            .enumerate()
        {
            let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("occlusion MAX Hi-Z mip"),
                timestamp_writes: stamps.next().flatten(),
            });
            pass.set_pipeline(if level == 0 { &self.seed } else { &self.down });
            pass.set_bind_group(0, group, &[]);
            pass.dispatch_workgroups(
                (self.size.0 >> level).max(1).div_ceil(8),
                (self.size.1 >> level).max(1).div_ceil(8),
                1,
            );
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn odd_tail_maps_to_last_mip_cell() {
        for width in 1u32..128 {
            let next = (width / 2).max(1);
            for pixel in 0..width {
                let cell = (pixel / 2).min(next - 1);
                let lo = cell * 2;
                let hi = if cell + 1 == next { width } else { lo + 2 };
                assert!((lo..hi).contains(&pixel));
            }
        }
    }
}
