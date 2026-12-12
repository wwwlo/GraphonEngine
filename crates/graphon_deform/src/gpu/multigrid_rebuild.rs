//! GPU-resident deterministic coarse/super graph reconstruction.
//! Packed CSR input and both outputs stay on the device. This is a reference
//! rebuild kernel, not yet a replacement for the production V-cycle bindings.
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
        (self.ids_offset() + 5 * u64::from(self.vertices) + 1) * 4
    }
    pub fn validate(self, device: &wgpu::Device) -> Result<(), String> {
        let bytes = self.output_bytes();
        let limits = device.limits();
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
    pipeline: wgpu::ComputePipeline,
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
        let pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("GPU multigrid rebuild"),
            layout: None,
            module: &module,
            entry_point: Some("rebuild"),
            compilation_options: Default::default(),
            cache: None,
        });
        let allocate = |label| {
            device.create_buffer(&wgpu::BufferDescriptor {
                label: Some(label),
                size: layout.output_bytes(),
                usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC,
                mapped_at_creation: false,
            })
        };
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
                layout: &pipeline.get_bind_group_layout(0),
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
                ],
            })
        };
        let coarse_bind = bind(input, &coarse, coarse_size);
        let super_bind = bind(&coarse, &supers, super_size);
        if let Some(error) = scope.pop().await {
            return Err(error.to_string());
        }
        Ok(Self {
            pipeline,
            coarse,
            supers,
            coarse_bind,
            super_bind,
        })
    }

    pub fn encode(&self, encoder: &mut wgpu::CommandEncoder) {
        for bind in [&self.coarse_bind, &self.super_bind] {
            let mut pass = encoder.begin_compute_pass(&Default::default());
            pass.set_pipeline(&self.pipeline);
            pass.set_bind_group(0, bind, &[]);
            pass.dispatch_workgroups(1, 1, 1);
        }
    }

    pub(crate) fn encode_indirect(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        args: &wgpu::Buffer,
        offset: u64,
    ) {
        for bind in [&self.coarse_bind, &self.super_bind] {
            let mut pass = encoder.begin_compute_pass(&Default::default());
            pass.set_pipeline(&self.pipeline);
            pass.set_bind_group(0, bind, &[]);
            pass.dispatch_workgroups_indirect(args, offset);
        }
    }

    pub fn coarse(&self) -> &wgpu::Buffer {
        &self.coarse
    }
    pub fn supers(&self) -> &wgpu::Buffer {
        &self.supers
    }
}
