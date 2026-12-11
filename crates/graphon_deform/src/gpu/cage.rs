//! Render-only GPU skinning of Simulation Cage embeddings.
//! Each render-frame submission reads solver position buffers directly without
//! CPU readback and produces independently addressable VERTEX/STORAGE streams.
use crate::{
    cage::SimulationCage,
    gpu::simulation_buffers::SimulationBuffers,
    solver::{
        gpu_schedule::{PublishedGeometry, SolverHooks},
        schedule::{FixedTick, FrameReport, HookPoint, SubstepContext},
    },
};

const WORKGROUP: u32 = 64;
const STREAM: wgpu::BufferUsages = wgpu::BufferUsages::STORAGE
    .union(wgpu::BufferUsages::VERTEX)
    .union(wgpu::BufferUsages::COPY_SRC);

fn entry(binding: u32, read_only: bool) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::COMPUTE,
        ty: wgpu::BindingType::Buffer {
            ty: wgpu::BufferBindingType::Storage { read_only },
            has_dynamic_offset: false,
            min_binding_size: None,
        },
        count: None,
    }
}
fn uniform_entry() -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding: 0,
        visibility: wgpu::ShaderStages::COMPUTE,
        ty: wgpu::BindingType::Buffer {
            ty: wgpu::BufferBindingType::Uniform,
            has_dynamic_offset: false,
            min_binding_size: None,
        },
        count: None,
    }
}
fn upload(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    label: &'static str,
    bytes: &[u8],
) -> wgpu::Buffer {
    let buffer = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some(label),
        size: (bytes.len() as u64).max(16).next_multiple_of(16),
        usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    if !bytes.is_empty() {
        queue.write_buffer(&buffer, 0, bytes);
    }
    buffer
}
fn stream(device: &wgpu::Device, label: &'static str, vertices: u32) -> wgpu::Buffer {
    device.create_buffer(&wgpu::BufferDescriptor {
        label: Some(label),
        size: u64::from(vertices) * 16,
        usage: STREAM,
        mapped_at_creation: false,
    })
}

pub struct PublishedRenderCage<'a> {
    /// xyz position, one 16-byte vertex stream entry each.
    pub current: &'a wgpu::Buffer,
    /// Previous render frame, used by motion vectors.
    pub previous: &'a wgpu::Buffer,
    /// xyz normal; w unused.
    pub normals: &'a wgpu::Buffer,
    /// xyz tangent, w tangent-space handedness.
    pub tangents: &'a wgpu::Buffer,
    /// Interleaved 64-byte GraphonEngine mesh::vertex_layout, usable in Play.
    pub vertex_buffer: &'a wgpu::Buffer,
    pub index_buffer: &'a wgpu::Buffer,
    pub edge_buffer: &'a wgpu::Buffer,
    pub index_count: u32,
    pub vertices: u32,
    pub triangles: u32,
}

pub trait CageRenderSink {
    /// Called after the GPU queue has received the upsample and normal passes.
    /// The caller can bind the published buffers as four vertex streams in Play.
    fn publish(&mut self, geometry: PublishedRenderCage<'_>, frame: FrameReport);
}
impl<F> CageRenderSink for F
where
    F: for<'a> FnMut(PublishedRenderCage<'a>, FrameReport),
{
    fn publish(&mut self, geometry: PublishedRenderCage<'_>, frame: FrameReport) {
        self(geometry, frame);
    }
}

/// One instance per (physics buffers, render mesh) pair. Rebuild when either
/// cage mapping or solver position buffers change. The solver is not resized:
/// visual vertex count affects only this render-side compute workload.
pub struct GpuSimulationCage {
    vertex_count: u32,
    triangle_count: u32,
    solver_vertex_count: u32,
    upsample_pipeline: wgpu::ComputePipeline,
    normal_pipeline: wgpu::ComputePipeline,
    pack_pipeline: wgpu::ComputePipeline,
    upsample_group: wgpu::BindGroup,
    normal_group: wgpu::BindGroup,
    pack_group: wgpu::BindGroup,
    interleaved: wgpu::Buffer,
    index_buffer: wgpu::Buffer,
    edge_buffer: wgpu::Buffer,
    index_count: u32,
    current: wgpu::Buffer,
    previous: wgpu::Buffer,
    normals: wgpu::Buffer,
    tangents: wgpu::Buffer,
    // These are also retained in the bind groups; holding them explicitly
    // documents the lifetime of the immutable cage resource set.
    _static_buffers: Vec<wgpu::Buffer>,
}

impl GpuSimulationCage {
    pub fn new(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        cage: &SimulationCage,
        physics: PublishedGeometry<'_>,
    ) -> Result<Self, &'static str> {
        let vertices = cage.render_vertex_count();
        if vertices == 0
            || cage.solver_vertices != physics.vertices
            || cage.bindings.len() != cage.render.rest_positions.len()
            || cage.render.texcoords.len() != cage.bindings.len()
            || cage.render.colors.len() != cage.bindings.len()
            || cage.face_offsets.len() != cage.bindings.len() + 1
            || cage.incident_faces.len() != cage.render.triangles.len() * 3
        {
            return Err("invalid or stale simulation cage binding");
        }
        let limits = device.limits();
        if vertices.div_ceil(WORKGROUP) > limits.max_compute_workgroups_per_dimension
            || limits.max_storage_buffers_per_shader_stage < 7
        {
            return Err("cage exceeds compute device limits");
        }
        let bytes = [
            u64::from(vertices) * 16,
            u64::from(vertices) * 64,
            cage.bindings.len() as u64 * 48,
            cage.render.triangles.len() as u64 * 16,
            cage.face_offsets.len() as u64 * 4,
            cage.incident_faces.len() as u64 * 4,
        ];
        if bytes.iter().any(|&v| {
            v > u64::from(limits.max_storage_buffer_binding_size) || v > limits.max_buffer_size
        }) {
            return Err("cage storage buffer size exceeds device limit");
        }

        // Parameter buffer is uniform, unlike the read-only mesh records.
        let uniform = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("cage uniform"),
            size: 16,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        queue.write_buffer(
            &uniform,
            0,
            bytemuck::cast_slice(&[vertices, 0u32, 0u32, 0u32]),
        );
        let embeddings = upload(
            device,
            queue,
            "cage barycentric bindings",
            bytemuck::cast_slice(&cage.bindings),
        );
        let face_records: Vec<_> = cage
            .render
            .triangles
            .iter()
            .map(|&face| [face[0], face[1], face[2], 0u32])
            .collect();
        let triangles = upload(
            device,
            queue,
            "cage render faces",
            bytemuck::cast_slice(&face_records),
        );
        let uv_records: Vec<_> = cage
            .render
            .texcoords
            .iter()
            .map(|&uv| [uv[0], uv[1], 0f32, 0f32])
            .collect();
        let uvs = upload(
            device,
            queue,
            "cage render UVs",
            bytemuck::cast_slice(&uv_records),
        );
        let colors = upload(
            device,
            queue,
            "cage render colors",
            bytemuck::cast_slice(&cage.render.colors),
        );
        let index_data: Vec<u32> = cage
            .render
            .triangles
            .iter()
            .flat_map(|tri| tri.iter().copied())
            .collect();
        let index_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("cage render index buffer"),
            size: index_data.len() as u64 * 4,
            usage: wgpu::BufferUsages::INDEX | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        queue.write_buffer(&index_buffer, 0, bytemuck::cast_slice(&index_data));
        // Same padded edge-index convention as graphon_render::mesh::GpuMesh.
        let mut edges = Vec::new();
        let mut unique = std::collections::HashSet::new();
        for tri in &cage.render.triangles {
            for (a, b) in [(tri[0], tri[1]), (tri[1], tri[2]), (tri[2], tri[0])] {
                let pair = (a.min(b), a.max(b));
                if unique.insert(pair) {
                    edges.extend_from_slice(&[pair.0, pair.1]);
                }
            }
        }
        edges.resize(index_data.len(), 0u32);
        let edge_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("cage wireframe edges"),
            size: edges.len() as u64 * 4,
            usage: wgpu::BufferUsages::INDEX | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        queue.write_buffer(&edge_buffer, 0, bytemuck::cast_slice(&edges));
        let offsets = upload(
            device,
            queue,
            "cage face CSR offsets",
            bytemuck::cast_slice(&cage.face_offsets),
        );
        let incident = upload(
            device,
            queue,
            "cage face CSR indices",
            bytemuck::cast_slice(&cage.incident_faces),
        );

        let current = stream(device, "cage render current positions", vertices);
        let previous = stream(device, "cage render previous positions", vertices);
        let normals = stream(device, "cage render normals", vertices);
        let tangents = stream(device, "cage render tangents", vertices);
        let interleaved = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("cage Play interleaved vertices"),
            size: u64::from(vertices) * 64,
            usage: STREAM,
            mapped_at_creation: false,
        });

        let up_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("cage upsample bindings"),
            entries: &[
                uniform_entry(),
                entry(1, true),
                entry(2, true),
                entry(3, true),
                entry(4, false),
                entry(5, false),
            ],
        });
        let normal_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("cage normal reconstruction bindings"),
            entries: &[
                uniform_entry(),
                entry(1, true),
                entry(2, true),
                entry(3, true),
                entry(4, true),
                entry(5, true),
                entry(6, false),
                entry(7, false),
            ],
        });
        let pack_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("cage Play packing bindings"),
            entries: &[
                uniform_entry(),
                entry(1, true),
                entry(2, true),
                entry(3, true),
                entry(4, true),
                entry(5, true),
                entry(6, false),
            ],
        });
        let upsample_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("cage upsample group"),
            layout: &up_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: uniform.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: physics.current.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: physics.previous.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 3,
                    resource: embeddings.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 4,
                    resource: current.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 5,
                    resource: previous.as_entire_binding(),
                },
            ],
        });
        let normal_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("cage normals group"),
            layout: &normal_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: uniform.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: current.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: triangles.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 3,
                    resource: uvs.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 4,
                    resource: offsets.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 5,
                    resource: incident.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 6,
                    resource: normals.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 7,
                    resource: tangents.as_entire_binding(),
                },
            ],
        });
        let up_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("simulation cage upsample"),
            source: wgpu::ShaderSource::Wgsl(
                include_str!("../../shaders/cage_upsample.wgsl").into(),
            ),
        });
        let pack_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("cage Play vertex packing group"),
            layout: &pack_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: uniform.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: current.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: normals.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 3,
                    resource: tangents.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 4,
                    resource: uvs.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 5,
                    resource: colors.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 6,
                    resource: interleaved.as_entire_binding(),
                },
            ],
        });
        let normal_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("simulation cage normal reconstruction"),
            source: wgpu::ShaderSource::Wgsl(
                include_str!("../../shaders/cage_normals.wgsl").into(),
            ),
        });
        let pack_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("simulation cage Play packing"),
            source: wgpu::ShaderSource::Wgsl(
                include_str!("../../shaders/pack_cage_render.wgsl").into(),
            ),
        });
        let make_pipeline = |label: &'static str, layout: &wgpu::BindGroupLayout| {
            device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some(label),
                bind_group_layouts: &[Some(layout)],
                immediate_size: 0,
            })
        };
        let up_pipeline_layout = make_pipeline("cage upsample pipeline layout", &up_layout);
        let normal_pipeline_layout = make_pipeline("cage normal pipeline layout", &normal_layout);
        let pack_pipeline_layout = make_pipeline("cage Play pack layout", &pack_layout);
        let upsample_pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("cage upsample"),
            layout: Some(&up_pipeline_layout),
            module: &up_shader,
            entry_point: Some("upsample_cage"),
            compilation_options: Default::default(),
            cache: None,
        });
        let normal_pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("cage normals"),
            layout: Some(&normal_pipeline_layout),
            module: &normal_shader,
            entry_point: Some("reconstruct_normals"),
            compilation_options: Default::default(),
            cache: None,
        });
        let pack_pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("cage Play vertex packing"),
            layout: Some(&pack_pipeline_layout),
            module: &pack_shader,
            entry_point: Some("pack_cage_render"),
            compilation_options: Default::default(),
            cache: None,
        });
        Ok(Self {
            vertex_count: vertices,
            triangle_count: cage.render_triangle_count(),
            solver_vertex_count: physics.vertices,
            upsample_pipeline,
            normal_pipeline,
            pack_pipeline,
            upsample_group,
            normal_group,
            pack_group,
            current,
            previous,
            normals,
            tangents,
            interleaved,
            index_buffer,
            edge_buffer,
            index_count: index_data.len() as u32,
            _static_buffers: vec![
                uniform, embeddings, triangles, uvs, colors, offsets, incident,
            ],
        })
    }

    /// Encode after the final fixed-step submission and before consuming the
    /// mesh in G-Buffer/Forward/Shadow/Depth/Motion Vector passes.
    pub fn encode(&self, encoder: &mut wgpu::CommandEncoder) {
        let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
            label: Some("cage GPU upsample"),
            ..Default::default()
        });
        pass.set_pipeline(&self.upsample_pipeline);
        pass.set_bind_group(0, &self.upsample_group, &[]);
        pass.dispatch_workgroups(self.vertex_count.div_ceil(WORKGROUP), 1, 1);
        drop(pass); // explicit pass boundary: storage write -> normal read
        let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
            label: Some("cage GPU normals/tangents"),
            ..Default::default()
        });
        pass.set_pipeline(&self.normal_pipeline);
        pass.set_bind_group(0, &self.normal_group, &[]);
        pass.dispatch_workgroups(self.vertex_count.div_ceil(WORKGROUP), 1, 1);
        drop(pass); // explicit normal write -> packed vertex read barrier
        let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
            label: Some("cage Play vertex packing"),
            ..Default::default()
        });
        pass.set_pipeline(&self.pack_pipeline);
        pass.set_bind_group(0, &self.pack_group, &[]);
        pass.dispatch_workgroups(self.vertex_count.div_ceil(WORKGROUP), 1, 1);
    }

    pub fn geometry(&self) -> PublishedRenderCage<'_> {
        PublishedRenderCage {
            current: &self.current,
            previous: &self.previous,
            normals: &self.normals,
            tangents: &self.tangents,
            vertex_buffer: &self.interleaved,
            index_buffer: &self.index_buffer,
            edge_buffer: &self.edge_buffer,
            index_count: self.index_count,
            vertices: self.vertex_count,
            triangles: self.triangle_count,
        }
    }
    pub fn solver_vertex_count(&self) -> u32 {
        self.solver_vertex_count
    }
}

/// Adapter for GpuSolverScheduler::advance_frame. Publication occurs exactly
/// once per render frame (even with zero simulation ticks); the renderer consumes
/// the render streams on the same queue, after submission. Existing solver hooks
/// still receive all their original events and low-resolution geometry.
pub struct CagePublishHook<'a, H: SolverHooks, S: CageRenderSink> {
    pub inner: &'a mut H,
    pub sink: &'a mut S,
    pub cage: &'a GpuSimulationCage,
    pub device: &'a wgpu::Device,
    pub queue: &'a wgpu::Queue,
}
impl<H: SolverHooks, S: CageRenderSink> SolverHooks for CagePublishHook<'_, H, S> {
    fn requires_substep_submission(&self) -> bool {
        self.inner.requires_substep_submission()
    }
    fn available_substep_readbacks(&self) -> usize {
        self.inner.available_substep_readbacks()
    }
    fn before_substep_submission(
        &mut self,
        queue: &wgpu::Queue,
        tick: FixedTick,
        substep: u32,
    ) -> Result<(), String> {
        self.inner.before_substep_submission(queue, tick, substep)
    }
    fn after_substep_submission(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        tick: FixedTick,
        substep: u32,
    ) -> Result<(), String> {
        self.inner
            .after_substep_submission(device, queue, tick, substep)
    }
    fn before_substep(
        &mut self,
        tick: FixedTick,
        substep: u32,
        total_substeps: u32,
        queue: &wgpu::Queue,
    ) -> Result<(), String> {
        self.inner
            .before_substep(tick, substep, total_substeps, queue)
    }
    fn encode(
        &mut self,
        point: HookPoint,
        tick: FixedTick,
        context: SubstepContext,
        pass: &mut wgpu::ComputePass<'_>,
        buffers: &SimulationBuffers,
    ) {
        self.inner.encode(point, tick, context, pass, buffers);
    }
    fn publish(&mut self, geometry: PublishedGeometry<'_>, report: FrameReport) {
        // The adapter and its cage must be rebuilt if the solver swaps buffers.
        debug_assert_eq!(geometry.vertices, self.cage.solver_vertex_count());
        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("simulation cage render publication"),
            });
        self.cage.encode(&mut encoder);
        self.queue.submit([encoder.finish()]);
        self.inner.publish(geometry, report);
        self.sink.publish(self.cage.geometry(), report);
    }
}
