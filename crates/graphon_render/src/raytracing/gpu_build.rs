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

const RADIX_THRESHOLD: u32 = 1024;
const RADIX_PASSES: u32 = 16;
// 64 treelet bounds and 127 upper binary descriptors (u32 words).
const HYBRID_BYTES: u64 = (64 * 8 + 127 * 4) * 4;
const HYBRID_MIN_LEAVES: u32 = 16;
const ADAPTIVE_BYTES: u64 = 8;
fn radix_bytes(count: u32) -> u64 {
    (u64::from(count) * 6 + 16 * (u64::from(count.div_ceil(64)) + 1)) * 4
}

pub(super) fn scratch_fits(count: usize, max_bytes: u64) -> bool {
    let Ok(count) = u32::try_from(count) else {
        return false;
    };
    let record_count = if count >= RADIX_THRESHOLD {
        count
    } else {
        let Some(n) = count.checked_next_power_of_two() else {
            return false;
        };
        n
    };
    u64::from(record_count) * 64 <= max_bytes
        && (count < RADIX_THRESHOLD || radix_bytes(count) <= max_bytes)
}

pub struct GpuBlasBuilder {
    layout: wgpu::BindGroupLayout,
    schedule: wgpu::ComputePipeline,
    scratch: std::sync::Mutex<Option<wgpu::Buffer>>,
    radix_scratch: std::sync::Mutex<Option<wgpu::Buffer>>,
    radix_histogram: wgpu::ComputePipeline,
    radix_prefix: wgpu::ComputePipeline,
    radix_scatter: wgpu::ComputePipeline,
    force_bitonic: bool,
    hybrid: Option<(wgpu::ComputePipeline, wgpu::ComputePipeline)>,
    adaptive: Option<AdaptivePipelines>,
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

struct AdaptivePipelines {
    measure: wgpu::ComputePipeline,
    select: wgpu::ComputePipeline,
    save: wgpu::ComputePipeline,
}

impl GpuBlasBuilder {
    pub fn new(device: &wgpu::Device) -> Self {
        Self::with_hybrid(
            device,
            std::env::var_os("GRAPHON_GPU_HLBVH").is_some_and(|v| v == "1"),
        )
    }

    /// Legacy reference path for GPU parity and performance fixtures.
    pub fn with_bitonic(device: &wgpu::Device, force_bitonic: bool) -> Self {
        Self::with_options(device, force_bitonic, false, false)
    }

    /// Explicit A/B selection for HLBVH validation, independent of the environment.
    pub fn with_hybrid(device: &wgpu::Device, hybrid: bool) -> Self {
        Self::with_options(device, false, hybrid, hybrid)
    }

    /// Unconditional hybrid candidate for A/B regression measurements only.
    pub fn with_hybrid_candidate(device: &wgpu::Device) -> Self {
        Self::with_options(device, false, true, false)
    }

    fn with_options(
        device: &wgpu::Device,
        force_bitonic: bool,
        hybrid: bool,
        adaptive: bool,
    ) -> Self {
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
                storage(4),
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
            radix_scratch: Default::default(),
            radix_histogram: build("radix_histogram"),
            radix_prefix: build("radix_prefix"),
            radix_scatter: build("radix_scatter"),
            force_bitonic,
            hybrid: hybrid.then(|| (build("treelet_bounds"), build("upper_sah"))),
            adaptive: adaptive.then(|| AdaptivePipelines {
                measure: build("measure_lbvh"),
                select: device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                    label: Some("GPU LBVH/HLBVH quality selection"),
                    layout: None,
                    module: &module,
                    entry_point: Some("select_topology"),
                    compilation_options: Default::default(),
                    cache: None,
                }),
                save: build("save_adaptive_quality"),
            }),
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
        let mut radix_cache = self.radix_scratch.lock().expect("BVH radix scratch lock");
        for job in jobs {
            let count = job.scene[3];
            if count == 0 {
                continue;
            }
            let is_tlas = job.scene[2] == u32::MAX;
            if is_tlas && job.nodes != count.saturating_mul(2).saturating_sub(1) {
                continue;
            }
            let use_radix = !self.force_bitonic
                && count >= RADIX_THRESHOLD
                && limits.max_compute_workgroups_per_dimension >= 16;
            let padded = if use_radix {
                count
            } else {
                let Some(p) = count.checked_next_power_of_two() else {
                    continue;
                };
                p
            };
            let sort_bytes = if use_radix { radix_bytes(count) } else { 0 };
            let hybrid_bytes = HYBRID_BYTES
                + if self.adaptive.is_some() {
                    ADAPTIVE_BYTES
                } else {
                    0
                };
            let hybrid = self.hybrid.is_some()
                && job.nodes.div_ceil(2) >= HYBRID_MIN_LEAVES
                && sort_bytes + hybrid_bytes <= u64::from(limits.max_storage_buffer_binding_size)
                && sort_bytes + hybrid_bytes <= limits.max_buffer_size;
            let radix_size = (sort_bytes + if hybrid { hybrid_bytes } else { 0 }).max(4);
            let adaptive = hybrid && self.adaptive.is_some();
            // WGSL Record: key, alignment padding, payload, two vec4 bounds.
            let scratch_size = u64::from(padded) * 64;
            if scratch_size > u64::from(limits.max_storage_buffer_binding_size)
                || scratch_size > limits.max_buffer_size
                || radix_size > u64::from(limits.max_storage_buffer_binding_size)
                || radix_size > limits.max_buffer_size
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
            if radix_cache.as_ref().is_none_or(|b| b.size() < radix_size) {
                *radix_cache = Some(device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("persistent BVH radix keys and histograms"),
                    size: radix_size,
                    usage: wgpu::BufferUsages::STORAGE,
                    mapped_at_creation: false,
                }));
            }
            let radix = radix_cache.as_ref().expect("radix scratch");
            let mut stages = vec![
                [padded, 0, 0, job.instance_base],
                [padded, 0, 0, 0],
                [padded, 0, 0, 0],
            ];
            if use_radix {
                for digit in 0..RADIX_PASSES {
                    stages.push([padded, digit % 2, digit * 4, 0]);
                }
            } else {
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
            }
            stages.push([padded, u32::from(use_radix), 0, 0]);
            stages.push([padded, u32::from(use_radix), u32::from(hybrid), job.nodes]);
            stages.push([padded, 0, 0, job.nodes]); // finalize
            stages.push([padded, 0, 0, job.nodes]); // quality baseline
            let stage_count = stages.len();
            // The extra uniform row is the original radix topology, with
            // the same sorted records and no hybrid range or refinement.
            if adaptive {
                stages.push([padded, u32::from(use_radix), 0, job.nodes]);
            }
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
                        binding: 4,
                        resource: radix.as_entire_binding(),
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
                size: 60,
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
            let fallback_args = adaptive.then(|| {
                device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("GPU quality fallback indirect dispatch"),
                    size: 24,
                    usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::INDIRECT,
                    mapped_at_creation: false,
                })
            });
            let dispatch = |encoder: &mut wgpu::CommandEncoder,
                            pipeline: &wgpu::ComputePipeline,
                            row: usize,
                            buffer: &wgpu::Buffer,
                            offset: u64| {
                let mut pass = encoder.begin_compute_pass(&Default::default());
                pass.set_pipeline(pipeline);
                pass.set_bind_group(0, &group, &[row as u32 * stride]);
                pass.dispatch_workgroups_indirect(buffer, offset);
            };
            for i in 0..stage_count {
                if use_radix && i >= 3 && i + 4 < stage_count {
                    for (pipeline, offset) in [
                        (&self.radix_histogram, 0),
                        (&self.radix_prefix, 36),
                        (&self.radix_scatter, 0),
                    ] {
                        let mut pass = encoder.begin_compute_pass(&Default::default());
                        pass.set_pipeline(pipeline);
                        pass.set_bind_group(0, &group, &[i as u32 * stride]);
                        pass.dispatch_workgroups_indirect(&args, offset);
                    }
                    continue;
                }
                if adaptive && i + 3 == stage_count {
                    let p = self.adaptive.as_ref().expect("adaptive pipelines");
                    dispatch(encoder, &self.topology, stage_count, &args, 12);
                    dispatch(encoder, &self.finalize, i, &args, 24);
                    dispatch(encoder, &p.measure, i, &args, 24);
                }
                if hybrid && i + 3 == stage_count {
                    let (bounds, upper) = self.hybrid.as_ref().expect("HLBVH pipelines");
                    for (pipeline, offset) in [(bounds, 48), (upper, 24)] {
                        let mut pass = encoder.begin_compute_pass(&Default::default());
                        pass.set_pipeline(pipeline);
                        pass.set_bind_group(0, &group, &[i as u32 * stride]);
                        pass.dispatch_workgroups_indirect(&args, offset);
                    }
                }
                if adaptive && i + 1 == stage_count {
                    let p = self.adaptive.as_ref().expect("adaptive pipelines");
                    let fallback = fallback_args.as_ref().expect("fallback args");
                    let topology_row = stage_count - 3;
                    let select_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
                        label: Some("GPU topology quality selection"),
                        layout: &p.select.get_bind_group_layout(0),
                        entries: &[
                            wgpu::BindGroupEntry {
                                binding: 0,
                                resource: arena.as_entire_binding(),
                            },
                            wgpu::BindGroupEntry {
                                binding: 2,
                                resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                                    buffer: &uniform,
                                    offset: topology_row as u64 * u64::from(stride),
                                    size: wgpu::BufferSize::new(48),
                                }),
                            },
                            wgpu::BindGroupEntry {
                                binding: 3,
                                resource: fallback.as_entire_binding(),
                            },
                            wgpu::BindGroupEntry {
                                binding: 4,
                                resource: radix.as_entire_binding(),
                            },
                        ],
                    });
                    {
                        let mut pass = encoder.begin_compute_pass(&Default::default());
                        pass.set_pipeline(&p.select);
                        pass.set_bind_group(0, &select_group, &[]);
                        pass.dispatch_workgroups_indirect(&args, 24);
                    }
                    // If no rebuild was scheduled the new fallback buffer is
                    // zero-initialized. Otherwise the GPU comparison sets it.
                    dispatch(encoder, &self.topology, stage_count, fallback, 0);
                    dispatch(encoder, &self.finalize, topology_row, fallback, 12);
                    dispatch(encoder, &p.save, topology_row, &args, 24);
                    continue;
                }
                let pipeline = if i == 0 {
                    &self.load
                } else if i == 1 {
                    &self.bounds
                } else if i == 2 {
                    &self.keys
                } else if i + 1 == stage_count {
                    &self.save_quality
                } else if i + 2 == stage_count {
                    &self.finalize
                } else if i + 3 == stage_count {
                    &self.topology
                } else if i + 4 == stage_count {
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
                let offset = if i == 1 || i + 2 >= stage_count {
                    24
                } else if i + 3 == stage_count {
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
