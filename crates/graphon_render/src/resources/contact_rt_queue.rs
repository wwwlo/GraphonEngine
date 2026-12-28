//! Compact unresolved contact rays, build dispatch args and trace only misses.
use super::frame_init::pipeline_layout;
use super::*;
use crate::stage::{ComputeEncoder, FrameContext};

const SLOTS: u32 = 5;
const WORKGROUP: u32 = 64;
const RAY_BYTES: u64 = 4;
const CONTROL_BYTES: u64 = 16;

pub(super) struct ContactRtQueue {
    layout: BindGroupLayout,
    compact: ComputePipeline,
    args: ComputePipeline,
    trace: RayPipeline<ComputePipeline>,
}

pub(super) struct QueueTargets {
    control: Buffer,
    indirect: Buffer,
    batches: Vec<Batch>,
}

struct Batch {
    group: BindGroup,
    pixels: u32,
}

pub(super) fn hybrid_source() -> String {
    format!(
        "#import \"triangle_query.wgsl\"\n{}\n{}",
        include_str!("../../../../shaders/contact_rt_queue.wgsl"),
        include_str!("../../../../shaders/contact_hybrid.wgsl"),
    )
}

fn batch_capacity(limits: &wgpu::Limits) -> u32 {
    let by_binding = u64::from(limits.max_storage_buffer_binding_size).min(limits.max_buffer_size)
        / (u64::from(SLOTS) * RAY_BYTES);
    let by_dispatch = u64::from(limits.max_compute_workgroups_per_dimension) * u64::from(WORKGROUP)
        / u64::from(SLOTS);
    by_binding.min(by_dispatch).min(u64::from(u32::MAX)) as u32
}

pub(super) fn visibility_view(device: &Device, size: (u32, u32), active: bool) -> TextureView {
    let size = if active { size } else { (1, 1) };
    let texture = graphon_gfx::create_texture_with_sharing(
        device,
        &TextureDescriptor {
            label: Some("contact RT per-ray visibility"),
            size: Extent3d {
                width: size.0,
                height: size.1,
                depth_or_array_layers: SLOTS,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: TextureDimension::D2,
            format: TextureFormat::R32Uint,
            usage: TextureUsages::TEXTURE_BINDING
                | TextureUsages::STORAGE_BINDING
                | TextureUsages::COPY_DST,
            view_formats: &[],
        },
        active && graphon_gfx::device_has_async_compute(device),
    );
    texture.create_view(&TextureViewDescriptor {
        dimension: Some(TextureViewDimension::D2Array),
        ..Default::default()
    })
}

impl ContactRtQueue {
    pub(super) fn new(
        device: &Device,
        frame: &BindGroupLayout,
        native: Option<&BindGroupLayout>,
    ) -> Self {
        let texture = |binding, sample_type| BindGroupLayoutEntry {
            binding,
            visibility: ShaderStages::COMPUTE,
            ty: BindingType::Texture {
                sample_type,
                view_dimension: TextureViewDimension::D2,
                multisampled: false,
            },
            count: None,
        };
        let buffer = |binding, ty, size| BindGroupLayoutEntry {
            binding,
            visibility: ShaderStages::COMPUTE,
            ty: BindingType::Buffer {
                ty,
                has_dynamic_offset: false,
                min_binding_size: BufferSize::new(size),
            },
            count: None,
        };
        let storage = BufferBindingType::Storage { read_only: false };
        let layout = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("contact RT compact queue"),
            entries: &[
                texture(0, TextureSampleType::Depth),
                texture(1, TextureSampleType::Float { filterable: false }),
                buffer(2, BufferBindingType::Uniform, 48),
                texture(3, TextureSampleType::Uint),
                texture(4, TextureSampleType::Uint),
                buffer(5, storage, RAY_BYTES),
                buffer(6, storage, CONTROL_BYTES),
                buffer(7, BufferBindingType::Uniform, 16),
                BindGroupLayoutEntry {
                    binding: 8,
                    visibility: ShaderStages::COMPUTE,
                    ty: BindingType::StorageTexture {
                        access: wgpu::StorageTextureAccess::WriteOnly,
                        format: TextureFormat::R32Uint,
                        view_dimension: TextureViewDimension::D2Array,
                    },
                    count: None,
                },
                buffer(9, BufferBindingType::Storage { read_only: true }, 16),
            ],
        });
        let module = shader(
            device,
            "contact RT compaction",
            include_str!("../../../../shaders/contact_rt_queue.wgsl"),
        );
        let compact_layout = pipeline_layout(device, &[Some(frame), Some(&layout)]);
        let pipeline = |entry| {
            device.create_compute_pipeline(&ComputePipelineDescriptor {
                label: Some(entry),
                layout: Some(&compact_layout),
                module: &module,
                entry_point: Some(entry),
                compilation_options: Default::default(),
                cache: None,
            })
        };
        let compact = pipeline("cs_contact_compact");
        let args = pipeline("cs_contact_args");
        let ray_shader = RayShader::new(device, "contact RT compact rays", &hybrid_source());
        let ray_layout = pipeline_layout(
            device,
            &crate::raytracing::hardware::trace_layouts(frame, &layout, native),
        );
        let trace = RayPipeline::compute(
            device,
            "contact RT indirect trace",
            ray_shader,
            ray_layout,
            "cs_contact_rt_trace",
        );
        Self {
            layout,
            compact,
            args,
            trace,
        }
    }

    pub(super) fn prewarm(&self, terrain: bool) {
        let _ = self.trace.prewarm(true, terrain);
    }

    pub(super) fn targets(
        &self,
        device: &Device,
        rt: &RenderTargets,
        params: &Buffer,
        proxies: &Buffer,
        raw_sun: &TextureView,
        raw_local: &TextureView,
        visibility: &TextureView,
        size: (u32, u32),
    ) -> QueueTargets {
        let pixels = size.0.checked_mul(size.1).expect("contact pixel count");
        assert!(pixels <= u32::MAX / SLOTS, "contact queue index range");
        let capacity = pixels.min(batch_capacity(&device.limits()));
        assert!(
            capacity > 0,
            "contact queue requires storage and compute limits"
        );
        let buffer = |label, size, usage| {
            graphon_gfx::create_buffer_with_sharing(
                device,
                &BufferDescriptor {
                    label: Some(label),
                    size,
                    usage,
                    mapped_at_creation: false,
                },
                graphon_gfx::device_has_async_compute(device),
            )
        };
        // At most five misses per pixel; even the worst batch fits the device.
        let rays = buffer(
            "contact compact ray IDs",
            u64::from(capacity) * u64::from(SLOTS) * RAY_BYTES,
            BufferUsages::STORAGE,
        );
        let control = buffer(
            "contact RT queue counter and args",
            CONTROL_BYTES,
            BufferUsages::STORAGE | BufferUsages::COPY_DST | BufferUsages::COPY_SRC,
        );
        let indirect = buffer(
            "contact RT indirect dispatch",
            12,
            BufferUsages::COPY_DST | BufferUsages::INDIRECT,
        );
        let mut batches = Vec::new();
        let mut first = 0;
        while first < pixels {
            let count = (pixels - first).min(capacity);
            let words = [first, count, 0, 0];
            let bytes: Vec<u8> = words.iter().flat_map(|w| w.to_le_bytes()).collect();
            let batch = graphon_gfx::create_buffer_with_sharing(
                device,
                &BufferDescriptor {
                    label: Some("contact RT batch extent"),
                    size: bytes.len() as u64,
                    usage: BufferUsages::UNIFORM,
                    mapped_at_creation: true,
                },
                graphon_gfx::device_has_async_compute(device),
            );
            batch
                .slice(..)
                .get_mapped_range_mut()
                .expect("mapped batch")
                .copy_from_slice(&bytes);
            batch.unmap();
            let group = device.create_bind_group(&BindGroupDescriptor {
                label: Some("contact RT batch"),
                layout: &self.layout,
                entries: &[
                    BindGroupEntry {
                        binding: 0,
                        resource: BindingResource::TextureView(&rt.depth),
                    },
                    BindGroupEntry {
                        binding: 1,
                        resource: BindingResource::TextureView(&rt.gbuffer1),
                    },
                    BindGroupEntry {
                        binding: 2,
                        resource: params.as_entire_binding(),
                    },
                    BindGroupEntry {
                        binding: 3,
                        resource: BindingResource::TextureView(raw_sun),
                    },
                    BindGroupEntry {
                        binding: 4,
                        resource: BindingResource::TextureView(raw_local),
                    },
                    BindGroupEntry {
                        binding: 5,
                        resource: rays.as_entire_binding(),
                    },
                    BindGroupEntry {
                        binding: 6,
                        resource: control.as_entire_binding(),
                    },
                    BindGroupEntry {
                        binding: 7,
                        resource: batch.as_entire_binding(),
                    },
                    BindGroupEntry {
                        binding: 8,
                        resource: BindingResource::TextureView(visibility),
                    },
                    BindGroupEntry {
                        binding: 9,
                        resource: proxies.as_entire_binding(),
                    },
                ],
            });
            batches.push(Batch {
                group,
                pixels: count,
            });
            first += count;
        }
        QueueTargets {
            control,
            indirect,
            batches,
        }
    }

    pub(super) fn run<E: ComputeEncoder>(&self, ctx: &mut FrameContext<E>, targets: &QueueTargets) {
        let frame = ctx.resources.frame_group_compute();
        let trace = self
            .trace
            .get_for(true, ctx.resources.terrain_sdf_published);
        for batch in &targets.batches {
            ctx.encoder
                .clear_buffer(&targets.control, 0, Some(CONTROL_BYTES));
            let stamp = ctx.gpu_stamp_compute("contact RT ray compaction");
            {
                let mut pass = ctx
                    .encoder
                    .begin_compute_pass(&wgpu::ComputePassDescriptor {
                        label: Some("contact RT ray compaction"),
                        timestamp_writes: stamp,
                    });
                pass.set_pipeline(&self.compact);
                pass.set_bind_group(0, frame, &[]);
                pass.set_bind_group(1, &batch.group, &[]);
                pass.dispatch_workgroups(batch.pixels.div_ceil(WORKGROUP), 1, 1);
                pass.set_pipeline(&self.args);
                pass.dispatch_workgroups(1, 1, 1);
            }
            // Separate INDIRECT usage; no storage/indirect conflict in trace pass.
            ctx.encoder
                .copy_buffer_to_buffer(&targets.control, 4, &targets.indirect, 0, 12);
            let stamp = ctx.gpu_stamp_compute("contact RT indirect trace");
            let mut pass = ctx
                .encoder
                .begin_compute_pass(&wgpu::ComputePassDescriptor {
                    label: Some("contact RT indirect trace"),
                    timestamp_writes: stamp,
                });
            pass.set_pipeline(trace);
            pass.set_bind_group(0, frame, &[]);
            pass.set_bind_group(1, &batch.group, &[]);
            if let Some(native) = &ctx.resources.native_rt {
                pass.set_bind_group(2, &native.group, &[]);
            }
            pass.dispatch_workgroups_indirect(&targets.indirect, 0);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn contact_queue_capacity_covers_worst_case_and_respects_limits() {
        let limits = wgpu::Limits::default();
        let capacity = batch_capacity(&limits);
        assert!(capacity > 0);
        assert!(
            u64::from(capacity) * u64::from(SLOTS) * RAY_BYTES
                <= u64::from(limits.max_storage_buffer_binding_size).min(limits.max_buffer_size)
        );
        assert!(
            (capacity * SLOTS).div_ceil(WORKGROUP) <= limits.max_compute_workgroups_per_dimension
        );
        let mut small = limits;
        small.max_storage_buffer_binding_size = 4096;
        assert_eq!(batch_capacity(&small), 204);
    }
}
