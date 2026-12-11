//! Persistent GPU rigid coupling hook. Hybrid callers upload authoritative
//! rigid poses; GPU-only callers retain the body buffer across fixed steps.
use crate::{
    gpu::simulation_buffers::SimulationBuffers,
    solver::{
        gpu_schedule::SolverHooks,
        schedule::{FixedTick, HookPoint, SubstepContext},
    },
};
use bytemuck::{Pod, Zeroable};
use wgpu::util::DeviceExt;

pub const SOURCE: &str = include_str!("../../shaders/rigid_couple.wgsl");
#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
pub struct RigidBody {
    pub pos_invm: [f32; 4],
    pub vel_rad: [f32; 4],
    pub quat: [f32; 4],
    pub omega_invi: [f32; 4],
    pub half_kind: [f32; 4],
}
#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
pub struct RigidParams {
    pub num_verts: u32,
    pub num_bodies: u32,
    pub dt: f32,
    pub gravity: f32,
    pub contact_r: f32,
    pub sdf_k: f32,
    pub friction: f32,
    pub floor_y: f32,
    pub restitution: f32,
    pub lin_damp: f32,
    pub ang_damp: f32,
    pub impulse_gain: f32,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CouplingMode {
    Hybrid,
    GpuOnly,
}

fn validate_body(body: &RigidBody) -> bool {
    if !bytemuck::cast_slice::<RigidBody, f32>(std::slice::from_ref(body))
        .iter()
        .all(|v| v.is_finite())
        || body.pos_invm[3] < 0.0
        || body.vel_rad[3] < 0.0
        || body.omega_invi[3] < 0.0
    {
        return false;
    }
    let kind = body.half_kind[3];
    if kind == 0.0 {
        return true;
    } // inactive preallocated body slot
    let q = body.quat;
    let norm = q.iter().map(|&v| v * v).sum::<f32>();
    if norm < 0.9 || norm > 1.1 {
        return false;
    }
    match kind {
        1.0 => body.vel_rad[3] > 0.0,
        2.0 => body.half_kind[..3].iter().all(|&x| x > 0.0),
        // Axial primitives use vel_rad.w = radius and half_kind.y = half-height.
        3.0 | 4.0 | 5.0 => {
            body.vel_rad[3] > 0.0
                && body.half_kind[1] > 0.0
                && body.half_kind[0] == 0.0
                && body.half_kind[2] == 0.0
                && kind.fract() == 0.0
        }
        _ => false,
    }
}

struct Dispatch {
    pipeline: wgpu::ComputePipeline,
    group: wgpu::BindGroup,
}
impl Dispatch {
    fn encode(&self, pass: &mut wgpu::ComputePass<'_>, count: u32) {
        pass.set_pipeline(&self.pipeline);
        pass.set_bind_group(0, &self.group, &[]);
        pass.dispatch_workgroups(count, 1, 1);
    }
}
pub struct RigidGpu {
    mode: CouplingMode,
    params: RigidParams,
    bodies: wgpu::Buffer,
    accumulator: wgpu::Buffer,
    clear: Dispatch,
    contact: Dispatch,
    project: Dispatch,
    integrate: Dispatch,
}
impl RigidGpu {
    pub async fn new(
        device: &wgpu::Device,
        buffers: &SimulationBuffers,
        params: RigidParams,
        bodies: &[RigidBody],
        mode: CouplingMode,
    ) -> Result<Self, String> {
        if bodies.is_empty()
            || bodies.len() != params.num_bodies as usize
            || params.num_verts != buffers.counts().0
            || params.num_verts == 0
            || params.num_bodies > u32::MAX / 8
            || !params.dt.is_finite()
            || params.dt <= 0.0
            || !bodies.iter().all(validate_body)
            || !bytemuck::cast_slice::<RigidParams, f32>(std::slice::from_ref(&params))[2..]
                .iter()
                .all(|v| v.is_finite())
            || params.contact_r < 0.0
            || params.sdf_k < 0.0
            || params.friction < 0.0
            || params.friction > 4.0
            || params.impulse_gain < 0.0
            || params.impulse_gain > 8.0
            || params.lin_damp < 0.0
            || params.ang_damp < 0.0
            || params.dt > 0.2
            || params.gravity.abs() > 1000.0
            || params.contact_r > 4.0
            || params.sdf_k > 1.0e6
            || params.restitution < 0.0
            || params.restitution > 1.0
        {
            return Err("invalid rigid coupling inputs".into());
        }
        let limit = device.limits().max_compute_workgroups_per_dimension;
        if params.num_verts.div_ceil(64) > limit || (params.num_bodies * 8).div_ceil(16) > limit {
            return Err("rigid coupling dispatch exceeds device limit".into());
        }
        let scope = device.push_error_scope(wgpu::ErrorFilter::Validation);
        let uniform = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("rigid params"),
            contents: bytemuck::bytes_of(&params),
            usage: wgpu::BufferUsages::UNIFORM,
        });
        let bodies = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("rigid bodies"),
            contents: bytemuck::cast_slice(bodies),
            usage: wgpu::BufferUsages::STORAGE
                | wgpu::BufferUsages::COPY_DST
                | wgpu::BufferUsages::COPY_SRC,
        });
        let accumulator = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("rigid reactions"),
            size: u64::from(params.num_bodies) * 32,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC,
            mapped_at_creation: false,
        });
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("rigid coupling"),
            source: wgpu::ShaderSource::Wgsl(SOURCE.into()),
        });
        let all = [
            &uniform,
            &bodies,
            &accumulator,
            buffers.get("pos_curr"),
            buffers.get("candidate"),
            buffers.get("vel_curr"),
            buffers.get("grad_u32"),
        ];
        let make = |name: &str, bindings: &[u32]| {
            let pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some(name),
                layout: None,
                module: &module,
                entry_point: Some(name),
                compilation_options: Default::default(),
                cache: None,
            });
            let entries: Vec<_> = bindings
                .iter()
                .map(|&binding| wgpu::BindGroupEntry {
                    binding,
                    resource: all[binding as usize].as_entire_binding(),
                })
                .collect();
            let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some(name),
                layout: &pipeline.get_bind_group_layout(0),
                entries: &entries,
            });
            Dispatch { pipeline, group }
        };
        let clear = make("rigid_clear_forces", &[0, 2]);
        let contact = make("rigid_contact_couple", &[0, 1, 2, 3, 4, 6]);
        let project = make("rigid_project_sdf", &[0, 1, 4, 5]);
        let integrate = make("rigid_integrate", &[0, 1, 2]);
        if let Some(error) = scope.pop().await {
            return Err(error.to_string());
        }
        Ok(Self {
            mode,
            params,
            bodies,
            accumulator,
            clear,
            contact,
            project,
            integrate,
        })
    }
    pub fn substep_dt(&self) -> f32 {
        self.params.dt
    }
    pub fn body_buffer(&self) -> &wgpu::Buffer {
        &self.bodies
    }
    pub fn reaction_buffer(&self) -> &wgpu::Buffer {
        &self.accumulator
    }
    pub fn upload_hybrid(&self, queue: &wgpu::Queue, bodies: &[RigidBody]) -> Result<(), String> {
        if self.mode != CouplingMode::Hybrid
            || bodies.len() != self.params.num_bodies as usize
            || !bodies.iter().all(validate_body)
        {
            return Err("invalid hybrid rigid upload".into());
        }
        queue.write_buffer(&self.bodies, 0, bytemuck::cast_slice(bodies));
        Ok(())
    }
}
impl SolverHooks for RigidGpu {
    fn encode(
        &mut self,
        point: HookPoint,
        _tick: FixedTick,
        _context: SubstepContext,
        pass: &mut wgpu::ComputePass<'_>,
        _buffers: &SimulationBuffers,
    ) {
        match point {
            HookPoint::AfterPredict => self
                .clear
                .encode(pass, (self.params.num_bodies * 8).div_ceil(16)),
            HookPoint::AfterContact => {
                // Use the latest force estimate, not the sum of nonlinear solver iterations.
                self.clear
                    .encode(pass, (self.params.num_bodies * 8).div_ceil(16));
                self.contact
                    .encode(pass, self.params.num_verts.div_ceil(64));
            }
            HookPoint::AfterApply => self
                .project
                .encode(pass, self.params.num_verts.div_ceil(64)),
            HookPoint::AfterSubstep if self.mode == CouplingMode::GpuOnly => self
                .integrate
                .encode(pass, self.params.num_bodies.div_ceil(16)),
            _ => {}
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct ReactionTarget {
    pub entity: u64,
    pub generation: u64,
    pub center: glam::Vec3,
}

struct Pending {
    ready: std::sync::mpsc::Receiver<Result<(), wgpu::BufferAsyncError>>,
    tick: u64,
    substep: u32,
    dt: f32,
    targets: Vec<ReactionTarget>,
}
struct Slot {
    buffer: wgpu::Buffer,
    pending: Option<Pending>,
}
/// Preallocated bounded staging ring. Each completed GPU substep is copied
/// before the next clear; polling is nonblocking and never stalls CPU physics.
pub struct ReactionReadback {
    slots: Vec<Slot>,
    order: std::collections::VecDeque<usize>,
    free: std::collections::VecDeque<usize>,
}
impl ReactionReadback {
    pub fn new(device: &wgpu::Device, gpu: &RigidGpu, capacity: usize) -> Result<Self, String> {
        if gpu.mode != CouplingMode::Hybrid || capacity == 0 || capacity > 64 {
            return Err("invalid hybrid readback ring capacity".into());
        }
        let bytes = u64::from(gpu.params.num_bodies) * 32;
        let mut slots = Vec::with_capacity(capacity);
        for _ in 0..capacity {
            slots.push(Slot {
                buffer: device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("hybrid rigid staging"),
                    size: bytes,
                    usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
                    mapped_at_creation: false,
                }),
                pending: None,
            });
        }
        Ok(Self {
            slots,
            order: Default::default(),
            free: (0..capacity).collect(),
        })
    }
    pub fn pending(&self) -> usize {
        self.order.len()
    }
    pub fn free_slots(&self) -> usize {
        self.free.len()
    }
    pub fn enqueue(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        gpu: &RigidGpu,
        tick: u64,
        substep: u32,
        targets: &[ReactionTarget],
    ) -> Result<(), String> {
        if gpu.mode != CouplingMode::Hybrid || targets.len() != gpu.params.num_bodies as usize {
            return Err("invalid hybrid reaction targets".into());
        }
        let index = self
            .free
            .pop_front()
            .ok_or("hybrid readback ring exhausted")?;
        let slot = &mut self.slots[index];
        let size = u64::from(gpu.params.num_bodies) * 32;
        let mut encoder = device.create_command_encoder(&Default::default());
        encoder.copy_buffer_to_buffer(&gpu.accumulator, 0, &slot.buffer, 0, size);
        queue.submit([encoder.finish()]);
        let (sender, ready) = std::sync::mpsc::channel();
        slot.buffer
            .slice(..)
            .map_async(wgpu::MapMode::Read, move |result| {
                let _ = sender.send(result);
            });
        slot.pending = Some(Pending {
            ready,
            tick,
            substep,
            dt: gpu.params.dt,
            targets: targets.to_vec(),
        });
        self.order.push_back(index);
        Ok(())
    }
    /// The caller drives device.poll; this method itself never blocks.
    /// Strict FIFO prevents a later reaction overtaking an earlier substep.
    pub fn try_collect(&mut self) -> Result<Option<Vec<super::RigidReaction>>, String> {
        use std::sync::mpsc::TryRecvError;
        let Some(&index) = self.order.front() else {
            return Ok(None);
        };
        let pending = self.slots[index]
            .pending
            .as_ref()
            .expect("pending ring slot");
        match pending.ready.try_recv() {
            Err(TryRecvError::Empty) => return Ok(None),
            Ok(Ok(())) => {}
            _ => {
                self.slots[index].pending.take();
                self.order.pop_front();
                self.free.push_back(index);
                return Err("rigid readback map failed".into());
            }
        }
        let p = self.slots[index].pending.take().expect("pending ring slot");
        let mapped = match self.slots[index].buffer.slice(..).get_mapped_range() {
            Ok(view) => view,
            Err(error) => {
                self.slots[index].buffer.unmap();
                self.order.pop_front();
                self.free.push_back(index);
                return Err(error.to_string());
            }
        };
        let words: &[i32] = bytemuck::cast_slice(&mapped);
        let scale = p.dt / 1024.0;
        let packets = p
            .targets
            .iter()
            .zip(words.chunks_exact(8))
            .map(|(target, w)| {
                let v = |i: usize| {
                    glam::Vec3::new(w[i] as f32, w[i + 1] as f32, w[i + 2] as f32) * scale
                };
                super::RigidReaction {
                    tick: p.tick,
                    substep: p.substep,
                    entity: target.entity,
                    generation: target.generation,
                    center: target.center,
                    impulse: v(0),
                    angular_impulse: v(3),
                }
            })
            .collect();
        drop(mapped);
        self.slots[index].buffer.unmap();
        self.order.pop_front();
        self.free.push_back(index);
        Ok(Some(packets))
    }
}
