//! GPU-resident deterministic coarse/super graph reconstruction.
//! Packed CSR input and both outputs stay on the device.
//! Publication consumes these graphs in the native resident V-cycle.
use wgpu::util::DeviceExt;

#[derive(Clone, Copy, Debug)]
pub struct GraphLayout {
    pub vertices: u32,
    pub neighbors: u32,
}

impl GraphLayout {
    pub fn neighbor_offset(self) -> u64 {
        5 + u64::from(self.vertices)
    }
    pub fn ids_offset(self) -> u64 {
        self.neighbor_offset() + u64::from(self.neighbors)
    }
    pub fn inverse_size_offset(self) -> u64 {
        self.ids_offset() + u64::from(self.vertices)
    }
    pub fn input_bytes(self) -> u64 {
        self.ids_offset() * 4
    }
    pub fn published_bytes(self) -> u64 {
        (self.ids_offset() + 2 * u64::from(self.vertices)) * 4
    }
    pub fn output_bytes(self) -> u64 {
        (self.ids_offset() + 5 * u64::from(self.vertices) + 1 + u64::from(self.neighbors)) * 4
    }
    pub fn validate(self, device: &wgpu::Device) -> Result<(), String> {
        let bytes = self.output_bytes();
        let limits = device.limits();
        if self.vertices.div_ceil(64) > limits.max_compute_workgroups_per_dimension {
            return Err("GPU hierarchy dispatch capacity exceeded".into());
        }
        if self.vertices == 0
            || self.neighbors < self.vertices
            || bytes / 4 > u64::from(u32::MAX)
            || bytes > limits.max_buffer_size
            || bytes > u64::from(limits.max_storage_buffer_binding_size)
        {
            return Err("invalid GPU graph capacity".into());
        }
        Ok(())
    }
}

pub struct GpuMultigridRebuild {
    passes: [wgpu::ComputePipeline; 15],
    parallel_groups: u32,
    coarse: wgpu::Buffer,
    supers: wgpu::Buffer,
    coarse_bind: wgpu::BindGroup,
    super_bind: wgpu::BindGroup,
}

impl GpuMultigridRebuild {
    /// Input header: [active vertices, active neighbors, error status, reserved].
    /// Followed by capacity-sized row pointers and neighbor storage. Output uses
    /// the same header/CSR prefix, then membership and reciprocal cluster sizes.
    /// Input must have STORAGE usage and must not alias either output.
    pub async fn new(
        device: &wgpu::Device,
        input: &wgpu::Buffer,
        layout: GraphLayout,
        coarse_size: u32,
        super_size: u32,
    ) -> Result<Self, String> {
        layout.validate(device)?;
        if coarse_size == 0
            || super_size == 0
            || input.size() < layout.input_bytes()
            || input.size() > u64::from(device.limits().max_storage_buffer_binding_size)
            || !input.usage().contains(wgpu::BufferUsages::STORAGE)
        {
            return Err("invalid GPU rebuild input".into());
        }
        let scope = device.push_error_scope(wgpu::ErrorFilter::Validation);
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("GPU multigrid rebuild"),
            source: wgpu::ShaderSource::Wgsl(
                include_str!("../../shaders/multigrid_rebuild.wgsl").into(),
            ),
        });
        let entry = |binding, ty| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::COMPUTE,
            ty: wgpu::BindingType::Buffer {
                ty,
                has_dynamic_offset: false,
                min_binding_size: None,
            },
            count: None,
        };
        let bind_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("GPU multigrid persistent ABI"),
            entries: &[
                entry(0, wgpu::BufferBindingType::Uniform),
                entry(1, wgpu::BufferBindingType::Storage { read_only: true }),
                entry(2, wgpu::BufferBindingType::Storage { read_only: false }),
                entry(3, wgpu::BufferBindingType::Storage { read_only: false }),
            ],
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("GPU multigrid persistent ABI"),
            bind_group_layouts: &[Some(&bind_layout)],
            immediate_size: 0,
        });
        let passes = [
            "validate_rows",
            "cluster_begin",
            "component_init",
            "component_union",
            "component_collect",
            "assign_components",
            "assign_large_components",
            "cluster_scan_local",
            "cluster_scan_totals",
            "cluster_scatter",
            "quotient_rows",
            "scan_rows_local",
            "scan_block_totals",
            "scan_rows_offsets",
            "fill_rows",
        ]
        .map(|entry| {
            device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some(entry),
                layout: Some(&pipeline_layout),
                module: &module,
                entry_point: Some(entry),
                compilation_options: Default::default(),
                cache: None,
            })
        });
        let allocate = |label| {
            device.create_buffer(&wgpu::BufferDescriptor {
                label: Some(label),
                size: layout.output_bytes(),
                usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC,
                mapped_at_creation: false,
            })
        };
        let scratch_bytes =
            (6 * u64::from(layout.vertices) + 2 + 3 * u64::from(layout.vertices.div_ceil(64))) * 4;
        if scratch_bytes > device.limits().max_buffer_size
            || scratch_bytes > u64::from(device.limits().max_storage_buffer_binding_size)
        {
            return Err("GPU component scratch exceeds device limits".into());
        }
        let work = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("GPU component union, BFS and compact seed scan"),
            size: scratch_bytes,
            usage: wgpu::BufferUsages::STORAGE,
            mapped_at_creation: false,
        });
        let coarse = allocate("GPU coarse graph");
        let supers = allocate("GPU super graph");
        let bind = |input: &wgpu::Buffer, output: &wgpu::Buffer, size| {
            let params = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("GPU cluster rebuild parameters"),
                contents: bytemuck::bytes_of(&[layout.vertices, layout.neighbors, size, 0]),
                usage: wgpu::BufferUsages::UNIFORM,
            });
            device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("GPU cluster rebuild bindings"),
                layout: &bind_layout,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: params.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: input.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 2,
                        resource: output.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 3,
                        resource: work.as_entire_binding(),
                    },
                ],
            })
        };
        let coarse_bind = bind(input, &coarse, coarse_size);
        let super_bind = bind(&coarse, &supers, super_size);
        if let Some(error) = scope.pop().await {
            return Err(error.to_string());
        }
        Ok(Self {
            passes,
            parallel_groups: layout.vertices.div_ceil(64),
            coarse,
            supers,
            coarse_bind,
            super_bind,
        })
    }

    pub fn encode(&self, encoder: &mut wgpu::CommandEncoder) {
        self.encode_impl(encoder, None);
    }

    pub(crate) fn encode_indirect(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        args: &wgpu::Buffer,
        serial_offset: u64,
        parallel_offset: u64,
    ) {
        self.encode_impl(encoder, Some((args, serial_offset, parallel_offset)));
    }

    fn encode_impl(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        indirect: Option<(&wgpu::Buffer, u64, u64)>,
    ) {
        for bind in [&self.coarse_bind, &self.super_bind] {
            for (i, pipeline) in self.passes.iter().enumerate() {
                let parallel = !matches!(i, 1 | 8 | 12);
                let mut pass = encoder.begin_compute_pass(&Default::default());
                pass.set_pipeline(pipeline);
                pass.set_bind_group(0, bind, &[]);
                if let Some((args, serial, wide)) = indirect {
                    pass.dispatch_workgroups_indirect(args, if parallel { wide } else { serial });
                } else {
                    pass.dispatch_workgroups(if parallel { self.parallel_groups } else { 1 }, 1, 1);
                }
            }
        }
    }

    pub fn coarse(&self) -> &wgpu::Buffer {
        &self.coarse
    }
    pub fn supers(&self) -> &wgpu::Buffer {
        &self.supers
    }
}
