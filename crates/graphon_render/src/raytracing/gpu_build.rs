//! GPU Morton sorting and radix topology build in a preallocated BLAS arena.
use wgpu::util::DeviceExt;

#[derive(Clone, Copy, Debug)]
pub struct GpuBuildJob {
    pub scene: [u32; 4], // base, root, triangle start (u32::MAX for TLAS), leaf/primitive count
    pub nodes: u32,
}

pub struct GpuBlasBuilder {
    layout: wgpu::BindGroupLayout,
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
                        min_binding_size: wgpu::BufferSize::new(32),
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
        let keys = build("morton_keys");
        let sort = build("bitonic");
        let scatter = build("scatter");
        Self {
            layout,
            keys,
            sort,
            scatter,
            topology: build("topology"),
        }
    }

    /// Requires valid root bounds for the current posed vertices.
    /// Returns jobs whose bounds and primitive ranges need a final refit.
    pub fn encode(
        &self,
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
        arena: &wgpu::Buffer,
        jobs: &[GpuBuildJob],
    ) -> Vec<[u32; 4]> {
        let limits = device.limits();
        let stride = 32u32.div_ceil(limits.min_uniform_buffer_offset_alignment)
            * limits.min_uniform_buffer_offset_alignment;
        let mut built = Vec::new();
        for job in jobs {
            let count = job.scene[3];
            if count <= 1 {
                continue;
            }
            let is_tlas = job.scene[2] == u32::MAX;
            if is_tlas && job.nodes != count.saturating_mul(2).saturating_sub(1) {
                continue;
            }
            let record_count = if is_tlas { job.nodes } else { count };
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
            let scratch = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("BLAS Morton scratch"),
                size: scratch_size,
                usage: wgpu::BufferUsages::STORAGE,
                mapped_at_creation: false,
            });
            let mut stages = vec![[padded, 0, 0, 0]];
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
            let mut params = vec![0u8; stride as usize * stages.len()];
            for (i, stage) in stages.iter().enumerate() {
                for (n, value) in job.scene.iter().chain(stage).enumerate() {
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
                            size: wgpu::BufferSize::new(32),
                        }),
                    },
                ],
            });
            let groups = padded.div_ceil(64);
            let x = groups.min(limits.max_compute_workgroups_per_dimension);
            let y = groups.div_ceil(x);
            for i in 0..stages.len() {
                let pipeline = if i == 0 {
                    &self.keys
                } else if i + 1 == stages.len() {
                    &self.topology
                } else if i + 2 == stages.len() {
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
                if i + 1 == stages.len() {
                    let groups = job.nodes.div_ceil(64);
                    let gx = groups.min(limits.max_compute_workgroups_per_dimension);
                    pass.dispatch_workgroups(gx, groups.div_ceil(gx), 1);
                } else {
                    pass.dispatch_workgroups(x, y, 1);
                }
            }
            if !is_tlas {
                built.push([job.scene[0], job.scene[1], job.nodes, 0]);
            }
        }
        built
    }
}
