//! Jolt rigid->deformable one-way primitive collision bridge.
//! CPU owns the authoritative rigid bodies; GPU sees an immutable fixed-step
//! snapshot interpolated and uploaded once per solver substep.
use bytemuck::{Pod, Zeroable};
use graphon_physics::jolt_world::DeformableColliderProxy;

use crate::{
    gpu::simulation_buffers::SimulationBuffers,
    solver::{
        gpu_schedule::{PublishedGeometry, SolverHooks},
        schedule::{FixedTick, FrameReport, HookPoint, SubstepContext},
    },
};

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct GpuCollider {
    center: [f32; 4],
    orientation: [f32; 4],
    dimensions: [f32; 4],
    linear_velocity: [f32; 4],
    angular_velocity: [f32; 4],
    info: [u32; 4],
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct ColliderParams {
    count: u32,
    vertices: u32,
    pad: [u32; 2],
    dt: f32,
    thickness: f32,
    pad2: [f32; 2],
}

pub struct GpuPrimitiveCollisions {
    pipeline: wgpu::ComputePipeline,
    group: wgpu::BindGroup,
    params: wgpu::Buffer,
    storage: wgpu::Buffer,
    source: Vec<DeformableColliderProxy>,
    staging: Vec<GpuCollider>,
    capacity: usize,
    vertices: u32,
    /// Optional collision skin thickness (metres), not a physical radius.
    pub thickness: f32,
}

impl GpuPrimitiveCollisions {
    pub fn new(
        device: &wgpu::Device,
        simulation: &SimulationBuffers,
        capacity: usize,
    ) -> Result<Self, &'static str> {
        if capacity == 0 || capacity > u32::MAX as usize {
            return Err("invalid primitive collision capacity");
        }
        let limits = device.limits();
        let size = (capacity as u64)
            .checked_mul(std::mem::size_of::<GpuCollider>() as u64)
            .ok_or("collider capacity overflow")?;
        if size > u64::from(limits.max_storage_buffer_binding_size)
            || size > limits.max_buffer_size
            || simulation.counts().0.div_ceil(64) > limits.max_compute_workgroups_per_dimension
        {
            return Err("collider storage or dispatch exceeds device limits");
        }
        let params = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("deformable Jolt collider params"),
            size: std::mem::size_of::<ColliderParams>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let storage = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("deformable Jolt collider proxies"),
            size,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("deformable Jolt collider layout"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                storage_entry(1, true),
                storage_entry(2, false),
                storage_entry(3, true),
                storage_entry(4, false),
            ],
        });
        let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("deformable Jolt collider bind group"),
            layout: &layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: params.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: storage.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: simulation.get("candidate").as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 3,
                    resource: simulation.get("vel_curr").as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 4,
                    resource: simulation.get("last_update").as_entire_binding(),
                },
            ],
        });
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("deformable Jolt primitive contacts WGSL"),
            source: wgpu::ShaderSource::Wgsl(
                include_str!("../../shaders/primitive_collisions.wgsl").into(),
            ),
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("deformable Jolt primitive contacts pipeline"),
            bind_group_layouts: &[Some(&layout)],
            immediate_size: 0,
        });
        let pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("deformable Jolt primitive contacts"),
            layout: Some(&pipeline_layout),
            module: &shader,
            entry_point: Some("collide_primitives"),
            compilation_options: Default::default(),
            cache: None,
        });
        Ok(Self {
            pipeline,
            group,
            params,
            storage,
            source: Vec::new(),
            staging: Vec::with_capacity(capacity),
            capacity,
            vertices: simulation.counts().0,
            thickness: 0.005,
        })
    }

    /// The caller feeds snapshots from the *active* Play ReplayWorld after
    /// its Jolt fixed step. Changing shape topology does not require GPU
    /// pipeline rebuild while capacity is sufficient.
    pub fn set_play_colliders(
        &mut self,
        colliders: &[DeformableColliderProxy],
    ) -> Result<(), &'static str> {
        if colliders.len() > self.capacity {
            return Err("Jolt collider capacity exceeded");
        }
        self.source.clear();
        self.source.extend_from_slice(colliders);
        Ok(())
    }

    pub fn upload_substep(
        &mut self,
        queue: &wgpu::Queue,
        substep: u32,
        total: u32,
        dt: f32,
    ) -> Result<(), &'static str> {
        if total == 0
            || substep >= total
            || !dt.is_finite()
            || dt <= 0.
            || !self.thickness.is_finite()
            || self.thickness < 0.
        {
            return Err("invalid collision substep");
        }
        let alpha = (substep + 1) as f32 / total as f32;
        self.staging.clear();
        for src in &self.source {
            let from = src.previous_rotation;
            let to = src.current_rotation;
            let rotation = from.slerp(to, alpha).normalize();
            let position = src.previous_position.lerp(src.current_position, alpha);
            let d = src.dimensions;
            let lv = src.linear_velocity;
            let av = src.angular_velocity;
            if !rotation.is_finite()
                || !position.is_finite()
                || !d.is_finite()
                || !lv.is_finite()
                || !av.is_finite()
            {
                return Err("nonfinite Jolt collider snapshot");
            }
            self.staging.push(GpuCollider {
                center: [position.x, position.y, position.z, 0.],
                orientation: [rotation.x, rotation.y, rotation.z, rotation.w],
                dimensions: [d.x, d.y, d.z, src.friction],
                linear_velocity: [lv.x, lv.y, lv.z, 0.],
                angular_velocity: [av.x, av.y, av.z, 0.],
                info: [src.shape, 0, 0, 0],
            });
        }
        if !self.staging.is_empty() {
            queue.write_buffer(&self.storage, 0, bytemuck::cast_slice(&self.staging));
        }
        queue.write_buffer(
            &self.params,
            0,
            bytemuck::bytes_of(&ColliderParams {
                count: self.staging.len() as u32,
                vertices: self.vertices,
                pad: [0; 2],
                dt: dt / total as f32,
                thickness: self.thickness,
                pad2: [0.; 2],
            }),
        );
        Ok(())
    }

    pub fn encode(&self, pass: &mut wgpu::ComputePass<'_>) {
        if self.source.is_empty() {
            return;
        }
        pass.set_pipeline(&self.pipeline);
        pass.set_bind_group(0, &self.group, &[]);
        pass.dispatch_workgroups(self.vertices.div_ceil(64), 1, 1);
    }
}

fn storage_entry(binding: u32, read_only: bool) -> wgpu::BindGroupLayoutEntry {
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

/// Wraps any existing simulation hook; the solver still performs all of its
/// regular stages. Collision updates are injected after DAT acceptance,
/// before FinishStep commits candidate positions/velocities.
pub struct PrimitiveCollisionHook<'a, H: SolverHooks> {
    pub inner: &'a mut H,
    pub collision: &'a mut GpuPrimitiveCollisions,
}
impl<H: SolverHooks> SolverHooks for PrimitiveCollisionHook<'_, H> {
    fn requires_substep_submission(&self) -> bool {
        true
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
        total: u32,
        queue: &wgpu::Queue,
    ) -> Result<(), String> {
        self.inner.before_substep(tick, substep, total, queue)?;
        self.collision
            .upload_substep(queue, substep, total, tick.dt as f32)
            .map_err(str::to_string)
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
        if point == HookPoint::AfterApply {
            self.collision.encode(pass);
        }
    }
    fn publish(&mut self, geometry: PublishedGeometry<'_>, report: FrameReport) {
        self.inner.publish(geometry, report);
    }
}
