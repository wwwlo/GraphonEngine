//! Fixed-step bidirectional Jolt / tinyNeDO bridge.
//!
//! CPU Jolt owns authoritative rigid transforms. GPU contact forces are mapped
//! asynchronously, tagged with the originating tick/substep and body generation,
//! and applied only to still-live dynamic bodies. No CPU wait for GPU results.
use std::collections::{BTreeMap, BTreeSet};

use glam::Vec3;
use graphon_physics::{BodyKind, ColliderSnapshotShape, PhysicsWorld};
use crate::{
    gpu::simulation_buffers::SimulationBuffers,
    solver::{
        gpu_schedule::{PublishedGeometry, SolverHooks},
        schedule::{FixedTick, FrameReport, HookPoint, SubstepContext},
    },
};
use super::{
    rigid_gpu::{
        CouplingMode, ReactionReadback, ReactionTarget, RigidBody, RigidGpu, RigidParams,
    },
    ReactionConsumer, ReactionLimits,
};

fn vec4(v: Vec3, w: f32) -> [f32; 4] { [v.x, v.y, v.z, w] }

/// Deterministic rigid order is specified by ids; a missing/unsupported entity
/// is an error rather than silently misaddressing GPU reaction accumulator slots.
/// Only real sphere and oriented-box proxies are supported by this rigid shader.
pub fn capture_jolt_bodies(
    world: &PhysicsWorld,
    ids: &[u64],
    generations: &BTreeMap<u64, u64>,
) -> Result<(Vec<RigidBody>, Vec<ReactionTarget>), String> {
    let mut seen = BTreeSet::new();
    let mut bodies = Vec::with_capacity(ids.len());
    let mut targets = Vec::with_capacity(ids.len());
    for &id in ids {
        if !seen.insert(id) { return Err(format!("duplicate rigid entity {id}")); }
        let snapshot = world.collider_snapshot(id).ok_or_else(|| format!("missing collider {id}"))?;
        if snapshot.sensor { return Err(format!("sensor {id} cannot transfer rigid impulses")); }
        let generation = *generations.get(&id).ok_or_else(|| format!("missing body generation for {id}"))?;
        let (half, radius, kind) = match snapshot.shape {
            ColliderSnapshotShape::Sphere { radius } => (Vec3::ZERO, radius, 1.0),
            ColliderSnapshotShape::Box { half } => (half, 0.0, 2.0),
            _ => return Err(format!("unsupported rigid GPU proxy shape for {id}; expected sphere or box")),
        };
        if !half.is_finite() || half.min_element() < 0.0 || !radius.is_finite()
            || radius < 0.0 || !snapshot.position.is_finite()
            || !snapshot.rotation.is_finite()
            || snapshot.rotation.length_squared() < 1e-8
            || !snapshot.linear_velocity.is_finite()
            || !snapshot.angular_velocity.is_finite() {
            return Err(format!("invalid rigid GPU state for {id}"));
        }
        let mass = world.body_mass(id).ok_or_else(|| format!("missing mass for {id}"))?;
        let inverse_mass = if world.body_kind_of(id) == Some(BodyKind::Dynamic) && mass > 0.0 {
            mass.recip()
        } else { 0.0 };
        let inverse_inertia = world.body_mass_properties(id)
            .map(|(_, _, v)| (v.x + v.y + v.z) / 3.0).unwrap_or(0.0);
        let q = snapshot.rotation.normalize();
        let body = RigidBody {
            pos_invm: vec4(snapshot.position, inverse_mass),
            vel_rad: vec4(snapshot.linear_velocity, radius),
            quat: [q.x, q.y, q.z, q.w],
            omega_invi: vec4(snapshot.angular_velocity, inverse_inertia),
            half_kind: vec4(half, kind),
        };
        bodies.push(body);
        targets.push(ReactionTarget { entity: id, generation, center: snapshot.position });
    }
    Ok((bodies, targets))
}

pub struct HybridCoupling {
    pub gpu: RigidGpu,
    readback: ReactionReadback,
    consumer: ReactionConsumer,
    entity_ids: Vec<u64>,
    targets: Vec<ReactionTarget>,
    limits: ReactionLimits,
    substeps: u32,
}
impl HybridCoupling {
    pub async fn new(
        device: &wgpu::Device,
        buffers: &SimulationBuffers,
        params: RigidParams,
        world: &PhysicsWorld,
        ids: Vec<u64>,
        generations: &BTreeMap<u64, u64>,
        limits: ReactionLimits,
        substeps: u32,
        staging_slots: usize,
    ) -> Result<Self, String> {
        if substeps == 0 { return Err("zero coupling substeps".into()); }
        let (bodies, targets) = capture_jolt_bodies(world, &ids, generations)?;
        let gpu = RigidGpu::new(device, buffers, params, &bodies, CouplingMode::Hybrid).await?;
        let readback = ReactionReadback::new(device, &gpu, staging_slots)?;
        Ok(Self {
            gpu, readback, consumer: ReactionConsumer::default(), entity_ids: ids,
            targets, limits, substeps,
        })
    }

    /// Nonblocking. Call before the next CPU physics step, then capture new
    /// authoritative Jolt poses. Late packets are rejected by ReactionConsumer.
    pub fn apply_ready(
        &mut self,
        world: &mut PhysicsWorld,
        tick: u64,
        generations: &BTreeMap<u64, u64>,
    ) -> Result<usize, String> {
        let mut applied = 0;
        while let Some(packets) = self.readback.try_collect()? {
            for packet in packets {
                let Some(&generation) = generations.get(&packet.entity) else { continue; };
                if self.consumer.apply(world, packet, tick, generation, self.limits) {
                    applied += 1;
                }
            }
        }
        Ok(applied)
    }

    /// Upload the current Jolt rigid state for the next GPU fixed tick.
    /// CPU physics must not be stepped again until this tick is submitted.
    pub fn sync_jolt(
        &mut self,
        world: &PhysicsWorld,
        queue: &wgpu::Queue,
        generations: &BTreeMap<u64, u64>,
    ) -> Result<(), String> {
        let (bodies, targets) = capture_jolt_bodies(world, &self.entity_ids, generations)?;
        self.gpu.upload_hybrid(queue, &bodies)?;
        self.targets = targets;
        Ok(())
    }

    pub fn pending_readbacks(&self) -> usize { self.readback.pending() }
    pub fn max_pending_readbacks(&self) -> usize { self.substeps as usize }
    pub fn invalidate(&mut self, entity: u64) { self.consumer.invalidate(entity); }
}
impl SolverHooks for HybridCoupling {
    fn encode(
        &mut self, point: HookPoint, tick: FixedTick, context: SubstepContext,
        pass: &mut wgpu::ComputePass<'_>, buffers: &SimulationBuffers,
    ) {
        self.gpu.encode(point, tick, context, pass, buffers);
    }
    fn publish(&mut self, _geometry: PublishedGeometry<'_>, _report: FrameReport) {}
    fn requires_substep_submission(&self) -> bool { true }
    fn available_substep_readbacks(&self) -> usize { self.readback.free_slots() }
    fn after_substep_submission(
        &mut self, device: &wgpu::Device, queue: &wgpu::Queue,
        tick: FixedTick, substep: u32,
    ) -> Result<(), String> {
        if substep >= self.substeps || (tick.dt as f32 / self.substeps as f32 - self.gpu.substep_dt()).abs() > 1e-6 {
            return Err("rigid coupling fixed timestep mismatch".into());
        }
        self.readback.enqueue(device, queue, &self.gpu, tick.index, substep, &self.targets)
    }
}
