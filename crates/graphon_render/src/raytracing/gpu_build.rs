//! GPU Morton sorting and radix topology build in a preallocated BLAS arena.
use wgpu::util::DeviceExt;

#[derive(Clone, Copy, Debug)]
pub struct GpuBuildJob {
    pub scene: [u32; 4], // base, root, triangle start (u32::MAX for TLAS), leaf/primitive count
    pub nodes: u32,
    /// First instance record in the arena, used only for TLAS jobs.
    pub instance_base: u32,
    /// Arena slot holding the GPU quality baseline, or u32::MAX for legacy jobs.
    pub quality_slot: u32,
    pub force_rebuild: bool,
}

pub(super) fn scratch_fits(count: usize, max_bytes: u64) -> bool {
    count
        .checked_next_power_of_two()
        .and_then(|n| (n as u64).checked_mul(64))
        .is_some_and(|bytes| bytes <= max_bytes)
}

pub struct GpuBlasBuilder {
    layout: wgpu::BindGroupLayout,
    schedule: wgpu::ComputePipeline,
    scratch: std::sync::Mutex<Option<wgpu::Buffer>>,
    finalize: wgpu::ComputePipeline,
    refit_tlas: wgpu::ComputePipeline,
    save_quality: wgpu::ComputePipeline,
    load: wgpu::ComputePipeline,
    bounds: wgpu::ComputePipeline,
    keys: wgpu::ComputePipeline,
    sort: wgpu::ComputePipeline,
    scatter: wgpu::ComputePipeline,
    topology: wgpu::ComputePipeline,
}

impl GpuBlasBuilder {
    pub fn new(device: &wgpu::Device) -> Self {
        let storage = |binding| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::COMPUTE,
            ty: wgpu::BindingType::Buffer {
                ty: wgpu::BufferBindingType::Storage { read_only: false },
                has_dynamic_offset: false,
                min_binding_size: None,
            },
            count: None,
        };
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("BLAS Morton build"),
            entries: &[
                storage(0),
                storage(1),
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: true,
                        min_binding_size: wgpu::BufferSize::new(48),
                    },
                    count: None,
                },
            ],
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("BLAS Morton build"),
            bind_group_layouts: &[Some(&layout)],
            immediate_size: 0,
        });
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("BLAS Morton build"),
            source: wgpu::ShaderSource::Wgsl(
                include_str!("../../../../shaders/triangle_build.wgsl").into(),
            ),
        });
        let build = |entry| {
            device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some(entry),
                layout: Some(&pipeline_layout),
                module: &module,
                entry_point: Some(entry),
                compilation_options: Default::default(),
                cache: None,
            })
        };
        let schedule = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("GPU BVH rebuild decision"),
            layout: None,
            module: &module,
            entry_point: Some("schedule_build"),
            compilation_options: Default::default(),
            cache: None,
        });
        let keys = build("morton_keys");
        let sort = build("bitonic");
        let scatter = build("scatter");
        Self {
            layout,
            schedule,
            scratch: Default::default(),
            finalize: build("finalize_nodes"),
            refit_tlas: build("refit_tlas"),
            save_quality: build("save_quality"),
            load: build("load_records"),
            bounds: build("reduce_bounds"),
            keys,
            sort,
            scatter,
            topology: build("topology"),
        }
    }

    /// Builds from source triangles or instance records, not an uploaded hierarchy.
    /// Returns scheduled BLAS candidates for diagnostics; the GPU decides
    /// whether to rebuild and finishes all bounds before the next consumer.
    pub fn encode(
        &self,
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
        arena: &wgpu::Buffer,
        jobs: &[GpuBuildJob],
    ) -> Vec<[u32; 4]> {
        let limits = device.limits();
        let stride = 48u32.div_ceil(limits.min_uniform_buffer_offset_alignment)
            * limits.min_uniform_buffer_offset_alignment;
        let mut built = Vec::new();
        let mut scratch_cache = self.scratch.lock().expect("BVH scratch lock");
        for job in jobs {
            let count = job.scene[3];
            if count == 0 {
                continue;
            }
            let is_tlas = job.scene[2] == u32::MAX;
            if is_tlas && job.nodes != count.saturating_mul(2).saturating_sub(1) {
                continue;
            }
            let record_count = count;
            let Some(padded) = record_count.checked_next_power_of_two() else {
                continue;
            };
            // WGSL Record: key, alignment padding, payload, two vec4 bounds.
            let scratch_size = u64::from(padded) * 64;
            if scratch_size > u64::from(limits.max_storage_buffer_binding_size)
                || scratch_size > limits.max_buffer_size
            {
                continue;
            }
            if scratch_cache
                .as_ref()
                .is_none_or(|buffer| buffer.size() < scratch_size)
            {
                *scratch_cache = Some(device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("persistent BVH Morton scratch"),
                    size: scratch_size,
                    usage: wgpu::BufferUsages::STORAGE,
                    mapped_at_creation: false,
                }));
            }
            let scratch = scratch_cache.as_ref().expect("BVH scratch");
            let mut stages = vec![
                [padded, 0, 0, job.instance_base],
                [padded, 0, 0, 0],
                [padded, 0, 0, 0],
            ];
            let mut k = 2;
            while k <= padded {
                let mut j = k / 2;
                while j > 0 {
                    stages.push([padded, k, j, 0]);
                    j /= 2;
                }
                if k == padded {
                    break;
                }
                k *= 2;
            }
            stages.push([padded, 0, 0, 0]);
            stages.push([padded, 0, 0, job.nodes]);
            stages.push([padded, 0, 0, job.nodes]); // finalize
            stages.push([padded, 0, 0, job.nodes]); // quality baseline
            let meta = [
                job.nodes,
                job.quality_slot,
                u32::from(job.force_rebuild),
                limits.max_compute_workgroups_per_dimension,
            ];
            let mut params = vec![0u8; stride as usize * stages.len()];
            for (i, stage) in stages.iter().enumerate() {
                for (n, value) in job.scene.iter().chain(stage).chain(&meta).enumerate() {
                    let offset = i * stride as usize + n * 4;
                    params[offset..offset + 4].copy_from_slice(&value.to_ne_bytes());
                }
            }
            let uniform = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("BLAS Morton stages"),
                contents: &params,
                usage: wgpu::BufferUsages::UNIFORM,
            });
            let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("BLAS Morton build"),
                layout: &self.layout,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: arena.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: scratch.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 2,
                        resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                            buffer: &uniform,
                            offset: 0,
                            size: wgpu::BufferSize::new(48),
                        }),
                    },
                ],
            });
            // The scheduler writes indirect workgroup counts. A clean refit
            // sets all counts to zero without a CPU readback or query stall.
            let args = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("GPU BVH indirect dispatch"),
                size: 36,
                usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::INDIRECT,
                mapped_at_creation: false,
            });
            if is_tlas && !job.force_rebuild {
                // Instance records and current BLASes have already been uploaded/refitted.
                let mut pass = encoder.begin_compute_pass(&Default::default());
                pass.set_pipeline(&self.refit_tlas);
                pass.set_bind_group(0, &group, &[0]);
                pass.dispatch_workgroups(1, 1, 1);
            }
            let schedule_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("GPU BVH rebuild decision"),
                layout: &self.schedule.get_bind_group_layout(0),
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: arena.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 2,
                        resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                            buffer: &uniform,
                            offset: 0,
                            size: wgpu::BufferSize::new(48),
                        }),
                    },
                    wgpu::BindGroupEntry {
                        binding: 3,
                        resource: args.as_entire_binding(),
                    },
                ],
            });
            {
                let mut pass = encoder.begin_compute_pass(&Default::default());
                pass.set_pipeline(&self.schedule);
                pass.set_bind_group(0, &schedule_group, &[]);
                pass.dispatch_workgroups(1, 1, 1);
            }
            for i in 0..stages.len() {
                let pipeline = if i == 0 {
                    &self.load
                } else if i == 1 {
                    &self.bounds
                } else if i == 2 {
                    &self.keys
                } else if i + 1 == stages.len() {
                    &self.save_quality
                } else if i + 2 == stages.len() {
                    &self.finalize
                } else if i + 3 == stages.len() {
                    &self.topology
                } else if i + 4 == stages.len() {
                    &self.scatter
                } else {
                    &self.sort
                };
                let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                    label: Some("BLAS Morton stage"),
                    timestamp_writes: None,
                });
                pass.set_pipeline(pipeline);
                pass.set_bind_group(0, &group, &[i as u32 * stride]);
                let offset = if i == 1 || i + 2 >= stages.len() {
                    24
                } else if i + 3 == stages.len() {
                    12
                } else {
                    0
                };
                pass.dispatch_workgroups_indirect(&args, offset);
            }
            if !is_tlas {
                built.push([job.scene[0], job.scene[1], job.nodes, 0]);
            }
        }
        built
    }
}
