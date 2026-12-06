//! Conservative min/max depth hierarchy, shared implementation for opaque and merged depth.
use super::frame_init::pipeline_layout;
use super::*;

pub(crate) struct DepthBounds {
    _texture: Texture,
    pub(crate) view: TextureView,
    pub(crate) size: (u32, u32),
    mips: Vec<TextureView>,
}

impl DepthBounds {
    pub(crate) fn new(device: &Device, size: (u32, u32)) -> Self {
        // Padding keeps every source pixel, including odd right/bottom edges.
        let size = padded_size(size);
        let levels = u32::BITS - size.0.max(size.1).leading_zeros();
        let texture = device.create_texture(&TextureDescriptor {
            label: Some("min max depth bounds"),
            size: Extent3d {
                width: size.0,
                height: size.1,
                depth_or_array_layers: 1,
            },
            mip_level_count: levels,
            sample_count: 1,
            dimension: TextureDimension::D2,
            format: TextureFormat::Rg32Float,
            usage: TextureUsages::TEXTURE_BINDING | TextureUsages::STORAGE_BINDING,
            view_formats: &[],
        });
        let view = texture.create_view(&TextureViewDescriptor::default());
        let mips = (0..levels)
            .map(|level| {
                texture.create_view(&TextureViewDescriptor {
                    base_mip_level: level,
                    mip_level_count: Some(1),
                    ..Default::default()
                })
            })
            .collect();
        Self {
            _texture: texture,
            view,
            size,
            mips,
        }
    }
}

pub(super) struct BoundsPipelines {
    seed_layout: BindGroupLayout,
    down_layout: BindGroupLayout,
    seed: ComputePipeline,
    down: ComputePipeline,
}

pub(super) struct BoundsGroups {
    seed: BindGroup,
    down: Vec<BindGroup>,
}

impl BoundsPipelines {
    pub(super) fn new(device: &Device) -> Self {
        let sample = |binding, sample_type| BindGroupLayoutEntry {
            binding,
            visibility: ShaderStages::COMPUTE,
            ty: BindingType::Texture {
                sample_type,
                view_dimension: TextureViewDimension::D2,
                multisampled: false,
            },
            count: None,
        };
        let output = |binding| BindGroupLayoutEntry {
            binding,
            visibility: ShaderStages::COMPUTE,
            ty: BindingType::StorageTexture {
                access: wgpu::StorageTextureAccess::WriteOnly,
                format: TextureFormat::Rg32Float,
                view_dimension: TextureViewDimension::D2,
            },
            count: None,
        };
        let seed_layout = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("depth bounds seed"),
            entries: &[sample(0, TextureSampleType::Depth), output(1)],
        });
        let down_layout = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("depth bounds down"),
            entries: &[
                sample(2, TextureSampleType::Float { filterable: false }),
                output(3),
            ],
        });
        let module = shader(
            device,
            "depth bounds",
            include_str!("../../../../shaders/depth_bounds.wgsl"),
        );
        let pipeline = |layout, entry| {
            device.create_compute_pipeline(&ComputePipelineDescriptor {
                label: Some("depth bounds"),
                layout: Some(&pipeline_layout(device, &[Some(layout)])),
                module: &module,
                entry_point: Some(entry),
                compilation_options: Default::default(),
                cache: None,
            })
        };
        let seed = pipeline(&seed_layout, "cs_seed");
        let down = pipeline(&down_layout, "cs_down");
        Self {
            seed_layout,
            down_layout,
            seed,
            down,
        }
    }

    pub(super) fn groups(
        &self,
        device: &Device,
        bounds: &DepthBounds,
        depth: &TextureView,
    ) -> BoundsGroups {
        let group = |layout, binding, src, dst| {
            device.create_bind_group(&BindGroupDescriptor {
                label: Some("depth bounds mip"),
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
        BoundsGroups {
            seed: group(&self.seed_layout, 0, depth, &bounds.mips[0]),
            down: bounds
                .mips
                .windows(2)
                .map(|pair| group(&self.down_layout, 2, &pair[0], &pair[1]))
                .collect(),
        }
    }

    pub(super) fn run(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        groups: &BoundsGroups,
        size: (u32, u32),
    ) {
        for (level, group) in std::iter::once(&groups.seed)
            .chain(groups.down.iter())
            .enumerate()
        {
            let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("depth bounds mip"),
                timestamp_writes: None,
            });
            pass.set_pipeline(if level == 0 { &self.seed } else { &self.down });
            pass.set_bind_group(0, group, &[]);
            pass.dispatch_workgroups(
                (size.0 >> level).max(1).div_ceil(8),
                (size.1 >> level).max(1).div_ceil(8),
                1,
            );
        }
    }
}

fn padded_size(size: (u32, u32)) -> (u32, u32) {
    (
        size.0.max(1).next_power_of_two(),
        size.1.max(1).next_power_of_two(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn padded_hierarchy_keeps_odd_edges() {
        for size in [(1, 1), (3, 5), (1920, 1080), (1, 127)] {
            let padded = padded_size(size);
            assert!(padded.0 >= size.0 && padded.1 >= size.1);
            let levels = u32::BITS - padded.0.max(padded.1).leading_zeros();
            for level in 0..levels {
                assert!(((size.0 - 1) >> level) < (padded.0 >> level).max(1));
                assert!(((size.1 - 1) >> level) < (padded.1 >> level).max(1));
            }
        }
        assert_eq!(padded_size((3, 5)), (4, 8));
        assert_eq!(padded_size((0, 0)), (1, 1));
    }
}
