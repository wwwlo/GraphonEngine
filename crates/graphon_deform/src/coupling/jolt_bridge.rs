//! Fixed-step bidirectional Jolt / tinyNeDO bridge.
//!
//! CPU Jolt owns authoritative rigid transforms. GPU contact forces are mapped
//! asynchronously, tagged with the originating tick/substep and body generation,
//! and applied only to still-live dynamic bodies. No CPU wait for GPU results.
use std::collections::{BTreeMap, BTreeSet};

use super::{
    rigid_gpu::{CouplingMode, ReactionReadback, ReactionTarget, RigidBody, RigidGpu, RigidParams},
    ReactionConsumer, ReactionLimits, RigidHistory,
};
use crate::{
    gpu::simulation_buffers::SimulationBuffers,
    solver::{
        gpu_schedule::{PublishedGeometry, SolverHooks},
        schedule::{FixedTick, FrameReport, HookPoint, SubstepContext},
    },
};
use glam::Vec3;
use graphon_physics::{BodyKind, ColliderSnapshotShape, PhysicsWorld};

fn vec4(v: Vec3, w: f32) -> [f32; 4] {
    [v.x, v.y, v.z, w]
}

/// Deterministic rigid order is specified by ids; a missing/unsupported entity
/// is an error rather than silently misaddressing GPU reaction accumulator slots.
/// Supported analytic GPU proxies: sphere, oriented box, capsule, cylinder and cone.
pub fn capture_jolt_bodies(
    world: &PhysicsWorld,
    ids: &[u64],
    generations: &BTreeMap<u64, u64>,
) -> Result<(Vec<RigidBody>, Vec<ReactionTarget>), String> {
    let mut seen = BTreeSet::new();
    let mut bodies = Vec::with_capacity(ids.len());
    let mut targets = Vec::with_capacity(ids.len());
    for &id in ids {
        if !seen.insert(id) {
            return Err(format!("duplicate rigid entity {id}"));
        }
        let snapshot = world
            .collider_snapshot(id)
            .ok_or_else(|| format!("missing collider {id}"))?;
        if snapshot.sensor {
            return Err(format!("sensor {id} cannot transfer rigid impulses"));
        }
        let generation = *generations
            .get(&id)
            .ok_or_else(|| format!("missing body generation for {id}"))?;
        let (half, radius, kind) = match snapshot.shape {
            ColliderSnapshotShape::Sphere { radius } => (Vec3::ZERO, radius, 1.0),
            ColliderSnapshotShape::Box { half } => (half, 0.0, 2.0),
            ColliderSnapshotShape::Capsule { half_height, radius } =>
                (Vec3::new(0.0, half_height, 0.0), radius, 3.0),
            ColliderSnapshotShape::Cylinder { half_height, radius } =>
                (Vec3::new(0.0, half_height, 0.0), radius, 4.0),
            ColliderSnapshotShape::Cone { half_height, radius } =>
                (Vec3::new(0.0, half_height, 0.0), radius, 5.0),
            _ => return Err(format!(
                "unsupported rigid GPU proxy shape for {id}; expected sphere, box, capsule, cylinder or cone"
            )),
        };
        if !half.is_finite()
            || half.min_element() < 0.0
            || !radius.is_finite()
            || radius < 0.0
            || !snapshot.position.is_finite()
            || !snapshot.rotation.is_finite()
            || snapshot.rotation.length_squared() < 1e-8
            || !snapshot.linear_velocity.is_finite()
            || !snapshot.angular_velocity.is_finite()
        {
            return Err(format!("invalid rigid GPU state for {id}"));
        }
        let mass = world
            .body_mass(id)
            .ok_or_else(|| format!("missing mass for {id}"))?;
        let inverse_mass = if world.body_kind_of(id) == Some(BodyKind::Dynamic) && mass > 0.0 {
            mass.recip()
        } else {
            0.0
        };
        let inverse_inertia = world
            .body_mass_properties(id)
            .map(|(_, _, v)| (v.x + v.y + v.z) / 3.0)
            .unwrap_or(0.0);
        let q = snapshot.rotation.normalize();
        let body = RigidBody {
            pos_invm: vec4(snapshot.position, inverse_mass),
            vel_rad: vec4(snapshot.linear_velocity, radius),
            quat: [q.x, q.y, q.z, q.w],
            omega_invi: vec4(snapshot.angular_velocity, inverse_inertia),
            half_kind: vec4(half, kind),
        };
        bodies.push(body);
        targets.push(ReactionTarget {
            entity: id,
            generation,
            center: snapshot.position,
        });
    }
    Ok((bodies, targets))
}

pub struct HybridCoupling {
    pub gpu: RigidGpu,
    readback: ReactionReadback,
    consumer: ReactionConsumer,
    entity_ids: Vec<u64>,
    targets: Vec<ReactionTarget>,
    bodies: Vec<RigidBody>,
    history: RigidHistory,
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
        if substeps == 0 || staging_slots < substeps as usize {
            return Err("staging ring must hold at least one full fixed tick".into());
        }
        let (bodies, targets) = capture_jolt_bodies(world, &ids, generations)?;
        let mut history = RigidHistory::default();
        let initial = ids
            .iter()
            .map(|&id| {
                world
                    .collider_snapshot(id)
                    .ok_or_else(|| format!("missing collider {id}"))
            })
            .collect::<Result<Vec<_>, _>>()?;
        history.capture_snapshots(0.0, initial)?;
        let gpu = RigidGpu::new(device, buffers, params, &bodies, CouplingMode::Hybrid).await?;
        let readback = ReactionReadback::new(device, &gpu, staging_slots)?;
        Ok(Self {
            gpu,
            readback,
            consumer: ReactionConsumer::default(),
            entity_ids: ids,
            targets,
            bodies,
            history,
            limits,
            substeps,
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
                let Some(&generation) = generations.get(&packet.entity) else {
                    continue;
                };
                if self
                    .consumer
                    .apply(world, packet, tick, generation, self.limits)
                {
                    applied += 1;
                }
            }
        }
        Ok(applied)
    }

    /// Capture authoritative post-CPU-step poses at the fixed tick boundary.
    /// Actual GPU uploads occur before each deformable substep, interpolated
    /// between the previous and current rigid captures.
    pub fn sync_jolt(
        &mut self,
        world: &PhysicsWorld,
        tick: FixedTick,
        generations: &BTreeMap<u64, u64>,
    ) -> Result<(), String> {
        let (bodies, targets) = capture_jolt_bodies(world, &self.entity_ids, generations)?;
        let snapshots = self
            .entity_ids
            .iter()
            .map(|&id| {
                world
                    .collider_snapshot(id)
                    .ok_or_else(|| format!("missing collider {id}"))
            })
            .collect::<Result<Vec<_>, _>>()?;
        self.history
            .capture_snapshots((tick.index + 1) as f64 * tick.dt, snapshots)?;
        self.bodies = bodies;
        self.targets = targets;
        Ok(())
    }
    /// Reset interpolation after a teleport. The caller must also increase
    /// the entity generation to invalidate reactions already in flight.
    pub fn invalidate_previous_pose(&mut self, entity: u64) {
        self.history.invalidate_previous(entity);
    }

    pub fn pending_readbacks(&self) -> usize {
        self.readback.pending()
    }
    pub fn validate_timestep(&self, config: &crate::DeformableSolverConfig) -> Result<(), String> {
        if self.substeps != config.substeps
            || (self.gpu.substep_dt() - config.fixed_dt / config.substeps.max(1) as f32).abs()
                > 1e-6
        {
            return Err("Hybrid GPU/Jolt fixed timestep mismatch".into());
        }
        Ok(())
    }
    pub fn invalidate(&mut self, entity: u64) {
        self.consumer.invalidate(entity);
    }
}
impl SolverHooks for HybridCoupling {
    fn encode(
        &mut self,
        point: HookPoint,
        tick: FixedTick,
        context: SubstepContext,
        pass: &mut wgpu::ComputePass<'_>,
        buffers: &SimulationBuffers,
    ) {
        self.gpu.encode(point, tick, context, pass, buffers);
    }
    fn publish(&mut self, _geometry: PublishedGeometry<'_>, _report: FrameReport) {}
    fn requires_substep_submission(&self) -> bool {
        true
    }
    fn available_substep_readbacks(&self) -> usize {
        self.readback.free_slots()
    }
    fn before_substep_submission(
        &mut self,
        queue: &wgpu::Queue,
        tick: FixedTick,
        substep: u32,
    ) -> Result<(), String> {
        if substep >= self.substeps {
            return Err("invalid rigid coupling substep".into());
        }
        let time = tick.start_time() + tick.dt * f64::from(substep + 1) / f64::from(self.substeps);
        let sample: BTreeMap<_, _> = self
            .history
            .sample(time)?
            .into_iter()
            .map(|s| (s.entity_id, s))
            .collect();
        for (index, &id) in self.entity_ids.iter().enumerate() {
            let s = sample
                .get(&id)
                .ok_or_else(|| format!("missing interpolated collider {id}"))?;
            let body = &mut self.bodies[index];
            body.pos_invm[..3].copy_from_slice(&s.position.to_array());
            body.vel_rad[..3].copy_from_slice(&s.linear_velocity.to_array());
            body.omega_invi[..3].copy_from_slice(&s.angular_velocity.to_array());
            let q = s.rotation.normalize();
            body.quat = [q.x, q.y, q.z, q.w];
            self.targets[index].center = s.position;
        }
        self.gpu.upload_hybrid(queue, &self.bodies)
    }
    fn after_substep_submission(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        tick: FixedTick,
        substep: u32,
    ) -> Result<(), String> {
        if substep >= self.substeps
            || (tick.dt as f32 / self.substeps as f32 - self.gpu.substep_dt()).abs() > 1e-6
        {
            return Err("rigid coupling fixed timestep mismatch".into());
        }
        self.readback
            .enqueue(device, queue, &self.gpu, tick.index, substep, &self.targets)
    }
}
