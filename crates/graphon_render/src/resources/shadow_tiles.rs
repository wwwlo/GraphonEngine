//! GPU tile budgets and per-iteration compact indirect dispatch.
use super::frame_init::pipeline_layout;
use super::shadow_denoiser::{params_buffer, sampled, storage, uniform, WORKGROUP};
use crate::stage::ComputeEncoder;
use wgpu::*;

pub(super) fn list_entry(binding: u32, read_only: bool) -> BindGroupLayoutEntry {
    BindGroupLayoutEntry {
        binding,
        visibility: ShaderStages::COMPUTE,
        ty: BindingType::Buffer {
            ty: BufferBindingType::Storage { read_only },
            has_dynamic_offset: false,
            min_binding_size: BufferSize::new(16),
        },
        count: None,
    }
}

fn array_entry(mut entry: BindGroupLayoutEntry) -> BindGroupLayoutEntry {
    match &mut entry.ty {
        BindingType::Texture { view_dimension, .. }
        | BindingType::StorageTexture { view_dimension, .. } => {
            *view_dimension = TextureViewDimension::D2Array;
        }
        _ => unreachable!(),
    }
    entry
}

pub(super) fn array_view(texture: &Texture) -> TextureView {
    texture.create_view(&TextureViewDescriptor {
        dimension: Some(TextureViewDimension::D2Array),
        ..Default::default()
    })
}

fn binding(binding: u32, resource: BindingResource<'_>) -> BindGroupEntry<'_> {
    BindGroupEntry { binding, resource }
}

struct Iteration {
    compact: BindGroup,
}

pub(super) struct ShadowTiles {
    budget: Texture,
    classify: ComputePipeline,
    compact: ComputePipeline,
    finalize: ComputePipeline,
    classify_groups: [BindGroup; 2],
    iterations: Vec<Iteration>,
    list: Buffer,
    args: Buffer,
    finalize_group: BindGroup,
    extent: (u32, u32),
    layers: u32,
}

impl ShadowTiles {
    pub(super) fn new(
        device: &Device,
        size: (u32, u32),
        layers: u32,
        iterations: u32,
        adaptive: bool,
        contact: bool,
        strict_two_frame: bool,
        moments: &[TextureView; 2],
    ) -> Self {
        Self::new_with_sharing(
            device,
            size,
            layers,
            iterations,
            adaptive,
            contact,
            strict_two_frame,
            moments,
            contact && graphon_gfx::device_has_async_compute(device),
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn new_with_sharing(
        device: &Device,
        size: (u32, u32),
        layers: u32,
        iterations: u32,
        adaptive: bool,
        contact: bool,
        strict_two_frame: bool,
        moments: &[TextureView; 2],
        shared: bool,
    ) -> Self {
        let extent = (size.0.div_ceil(WORKGROUP), size.1.div_ceil(WORKGROUP));
        let budget = graphon_gfx::create_texture_with_sharing(
            device,
            &TextureDescriptor {
                label: Some("VGSF tile iteration budget"),
                size: Extent3d {
                    width: extent.0,
                    height: extent.1,
                    depth_or_array_layers: layers,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: TextureDimension::D2,
                format: TextureFormat::R32Uint,
                usage: TextureUsages::STORAGE_BINDING
                    | TextureUsages::TEXTURE_BINDING
                    | TextureUsages::COPY_SRC
                    | TextureUsages::COPY_DST,
                view_formats: &[],
            },
            shared,
        );
        let budget_view = array_view(&budget);
        let config = params_buffer(
            device,
            [
                iterations,
                u32::from(contact),
                layers,
                u32::from(adaptive) | (u32::from(strict_two_frame) << 1),
            ],
        );
        let module = super::shader(
            device,
            "VGSF tile classification",
            include_str!("../../../../shaders/shadow_tile_classify.wgsl"),
        );
        let layout = |entries: &[BindGroupLayoutEntry]| {
            device.create_bind_group_layout(&BindGroupLayoutDescriptor {
                label: Some("VGSF tile layout"),
                entries,
            })
        };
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
        let group = |layout: &BindGroupLayout, entries: &[BindGroupEntry]| {
            device.create_bind_group(&BindGroupDescriptor {
                label: Some("VGSF tile group"),
                layout,
                entries,
            })
        };
        let classify_layout = layout(&[
            array_entry(sampled(0, TextureSampleType::Float { filterable: false })),
            array_entry(storage(1, TextureFormat::R32Uint)),
            uniform(2),
        ]);
        let compact_layout = layout(&[
            uniform(2),
            array_entry(sampled(3, TextureSampleType::Uint)),
            list_entry(4, false),
            uniform(6),
        ]);
        let finalize_layout = layout(&[list_entry(4, false), list_entry(5, false)]);
        let classify = pipeline("cs_classify", &classify_layout);
        let compact = pipeline("cs_compact", &compact_layout);
        let finalize = pipeline("cs_args", &finalize_layout);
        let classify_groups = std::array::from_fn(|i| {
            group(
                &classify_layout,
                &[
                    binding(0, BindingResource::TextureView(&moments[i])),
                    binding(1, BindingResource::TextureView(&budget_view)),
                    binding(2, config.as_entire_binding()),
                ],
            )
        });
        let capacity = u64::from(extent.0) * u64::from(extent.1) * u64::from(layers);
        // Iterations execute serially; reuse the same list and indirect args.
        let list = graphon_gfx::create_buffer_with_sharing(
            device,
            &BufferDescriptor {
                label: Some("VGSF compact tile list"),
                size: (capacity + 1) * 16,
                usage: BufferUsages::STORAGE | BufferUsages::COPY_DST,
                mapped_at_creation: true,
            },
            shared,
        );
        list.unmap();
        let args = graphon_gfx::create_buffer_with_sharing(
            device,
            &BufferDescriptor {
                label: Some("VGSF indirect tile args"),
                size: 16,
                usage: BufferUsages::STORAGE | BufferUsages::INDIRECT,
                mapped_at_creation: true,
            },
            shared,
        );
        args.unmap();
        let finalize_group = group(
            &finalize_layout,
            &[
                binding(4, list.as_entire_binding()),
                binding(5, args.as_entire_binding()),
            ],
        );
        let iterations = (0..iterations)
            .map(|i| {
                let params = params_buffer(device, [i, u32::from(contact), 0, 0]);
                let compact = group(
                    &compact_layout,
                    &[
                        binding(2, config.as_entire_binding()),
                        binding(3, BindingResource::TextureView(&budget_view)),
                        binding(4, list.as_entire_binding()),
                        binding(6, params.as_entire_binding()),
                    ],
                );
                Iteration { compact }
            })
            .collect();
        Self {
            budget,
            classify,
            compact,
            finalize,
            classify_groups,
            iterations,
            list,
            args,
            finalize_group,
            extent,
            layers,
        }
    }

    pub(super) fn list(&self, _iteration: usize) -> &Buffer {
        &self.list
    }

    pub(super) fn args(&self, _iteration: usize) -> &Buffer {
        &self.args
    }

    pub(super) fn budget_texture(&self) -> &Texture {
        &self.budget
    }

    pub(super) fn readback_source(&self) -> (Texture, TextureFormat, (u32, u32)) {
        (self.budget.clone(), TextureFormat::R32Uint, self.extent)
    }

    pub(super) fn classify<E: ComputeEncoder>(
        &self,
        encoder: &mut E,
        parity: usize,
        stamp: Option<ComputePassTimestampWrites<'_>>,
    ) {
        let mut pass = encoder.begin_compute_pass(&ComputePassDescriptor {
            label: Some("VGSF tile classify"),
            timestamp_writes: stamp,
        });
        pass.set_pipeline(&self.classify);
        pass.set_bind_group(0, &self.classify_groups[parity], &[]);
        pass.dispatch_workgroups(self.extent.0, self.extent.1, self.layers);
    }

    pub(super) fn compact<E: ComputeEncoder>(
        &self,
        encoder: &mut E,
        iteration: usize,
        compact_stamp: Option<ComputePassTimestampWrites<'_>>,
        args_stamp: Option<ComputePassTimestampWrites<'_>>,
    ) {
        let i = &self.iterations[iteration];
        encoder.clear_buffer(&self.list, 0, Some(4));
        {
            let mut pass = encoder.begin_compute_pass(&ComputePassDescriptor {
                label: Some("VGSF tile compact"),
                timestamp_writes: compact_stamp,
            });
            pass.set_pipeline(&self.compact);
            pass.set_bind_group(0, &i.compact, &[]);
            pass.dispatch_workgroups(
                self.extent.0.div_ceil(8),
                self.extent.1.div_ceil(8),
                self.layers,
            );
        }
        let mut pass = encoder.begin_compute_pass(&ComputePassDescriptor {
            label: Some("VGSF tile indirect args"),
            timestamp_writes: args_stamp,
        });
        pass.set_pipeline(&self.finalize);
        pass.set_bind_group(0, &self.finalize_group, &[]);
        pass.dispatch_workgroups(1, 1, 1);
    }
}

pub(super) fn zero_textures<'a>(
    device: &Device,
    encoder: &mut CommandEncoder,
    textures: impl Iterator<Item = &'a Texture> + Clone,
) {
    let row = |t: &Texture| {
        let bytes = u64::from(t.width())
            * u64::from(t.format().block_copy_size(None).expect("VGSF color format"));
        bytes.div_ceil(256) * 256
    };
    let max_size = textures
        .clone()
        .map(|t| row(t) * u64::from(t.height()))
        .max()
        .unwrap_or(4);
    let zero = device.create_buffer(&BufferDescriptor {
        label: Some("VGSF shared init zero"),
        size: max_size,
        usage: BufferUsages::COPY_SRC,
        mapped_at_creation: false,
    });
    for texture in textures {
        for layer in 0..texture.depth_or_array_layers() {
            encoder.copy_buffer_to_texture(
                TexelCopyBufferInfo {
                    buffer: &zero,
                    layout: TexelCopyBufferLayout {
                        offset: 0,
                        bytes_per_row: Some(row(texture) as u32),
                        rows_per_image: None,
                    },
                },
                TexelCopyTextureInfo {
                    texture,
                    mip_level: 0,
                    origin: Origin3d {
                        x: 0,
                        y: 0,
                        z: layer,
                    },
                    aspect: TextureAspect::All,
                },
                Extent3d {
                    width: texture.width(),
                    height: texture.height(),
                    depth_or_array_layers: 1,
                },
            );
        }
    }
}
