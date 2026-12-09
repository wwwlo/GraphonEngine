//! Persistent GPU rigid coupling hook. Hybrid callers upload authoritative
//! rigid poses; GPU-only callers retain the body buffer across fixed steps.
use crate::{gpu::simulation_buffers::SimulationBuffers, solver::{gpu_schedule::SolverHooks, schedule::{FixedTick, HookPoint, SubstepContext}}};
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
pub enum CouplingMode { Hybrid, GpuOnly }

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
    pub async fn new(device: &wgpu::Device, buffers: &SimulationBuffers,
        params: RigidParams, bodies: &[RigidBody], mode: CouplingMode) -> Result<Self, String> {
        if bodies.is_empty() || bodies.len() != params.num_bodies as usize
            || params.num_verts != buffers.counts().0 || params.num_verts == 0
            || params.num_bodies > u32::MAX / 8 || !params.dt.is_finite() || params.dt <= 0.0
            || !bytemuck::cast_slice::<RigidBody, f32>(bodies).iter().all(|v| v.is_finite())
            || !bytemuck::cast_slice::<RigidParams, f32>(std::slice::from_ref(&params))[2..].iter().all(|v| v.is_finite())
            || params.contact_r < 0.0 || params.sdf_k < 0.0 || params.friction < 0.0
            || params.impulse_gain < 0.0 || params.lin_damp < 0.0 || params.ang_damp < 0.0 {
            return Err("invalid rigid coupling inputs".into());
        }
        let limit = device.limits().max_compute_workgroups_per_dimension;
        if params.num_verts.div_ceil(64) > limit || (params.num_bodies * 8).div_ceil(16) > limit {
            return Err("rigid coupling dispatch exceeds device limit".into());
        }
        let scope = device.push_error_scope(wgpu::ErrorFilter::Validation);
        let uniform = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("rigid params"), contents: bytemuck::bytes_of(&params),
            usage: wgpu::BufferUsages::UNIFORM,
        });
        let bodies = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("rigid bodies"), contents: bytemuck::cast_slice(bodies),
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
        });
        let accumulator = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("rigid reactions"), size: u64::from(params.num_bodies) * 32,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC,
            mapped_at_creation: false,
        });
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("rigid coupling"), source: wgpu::ShaderSource::Wgsl(SOURCE.into()),
        });
        let all = [&uniform, &bodies, &accumulator, buffers.get("pos_curr"),
            buffers.get("candidate"), buffers.get("vel_curr"), buffers.get("grad_u32")];
        let make = |name: &str, bindings: &[u32]| {
            let pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some(name), layout: None, module: &module, entry_point: Some(name),
                compilation_options: Default::default(), cache: None,
            });
            let entries: Vec<_> = bindings.iter().map(|&binding| wgpu::BindGroupEntry {
                binding, resource: all[binding as usize].as_entire_binding(),
            }).collect();
            let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some(name), layout: &pipeline.get_bind_group_layout(0), entries: &entries,
            });
            Dispatch { pipeline, group }
        };
        let clear = make("rigid_clear_forces", &[0,2]);
        let contact = make("rigid_contact_couple", &[0,1,2,3,4,6]);
        let project = make("rigid_project_sdf", &[0,1,4,5]);
        let integrate = make("rigid_integrate", &[0,1,2]);
        if let Some(error) = scope.pop().await { return Err(error.to_string()); }
        Ok(Self { mode, params, bodies, accumulator, clear, contact, project, integrate })
    }
    pub fn body_buffer(&self) -> &wgpu::Buffer { &self.bodies }
    pub fn reaction_buffer(&self) -> &wgpu::Buffer { &self.accumulator }
    pub fn upload_hybrid(&self, queue: &wgpu::Queue, bodies: &[RigidBody]) -> Result<(), String> {
        if self.mode != CouplingMode::Hybrid || bodies.len() != self.params.num_bodies as usize
            || !bytemuck::cast_slice::<RigidBody, f32>(bodies).iter().all(|v| v.is_finite()) {
            return Err("invalid hybrid rigid upload".into());
        }
        queue.write_buffer(&self.bodies, 0, bytemuck::cast_slice(bodies));
        Ok(())
    }
}
impl SolverHooks for RigidGpu {
    fn encode(&mut self, point: HookPoint, _tick: FixedTick, _context: SubstepContext,
        pass: &mut wgpu::ComputePass<'_>, _buffers: &SimulationBuffers) {
        match point {
            HookPoint::AfterPredict => self.clear.encode(pass, (self.params.num_bodies * 8).div_ceil(16)),
            HookPoint::AfterContact => {
                // Use the latest force estimate, not the sum of nonlinear solver iterations.
                self.clear.encode(pass, (self.params.num_bodies * 8).div_ceil(16));
                self.contact.encode(pass, self.params.num_verts.div_ceil(64));
            }
            HookPoint::AfterApply => self.project.encode(pass, self.params.num_verts.div_ceil(64)),
            HookPoint::AfterSubstep if self.mode == CouplingMode::GpuOnly =>
                self.integrate.encode(pass, self.params.num_bodies.div_ceil(16)),
            _ => {}
        }
    }
}
