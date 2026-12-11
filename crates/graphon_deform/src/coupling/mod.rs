//! Two-way fixed-step rigid/deformable bridge. Jolt owns Hybrid rigid state.
use crate::collision::{
    CollisionFilter, CollisionScene, CollisionShape, ContactMaterial, PackedCollisionScene,
};
use glam::{Quat, Vec3};
use graphon_physics::{ColliderSnapshot, ColliderSnapshotShape, PhysicsWorld};
use std::collections::BTreeMap;

#[derive(Clone, Copy, Debug)]
pub struct QueryBounds {
    pub min: Vec3,
    pub max: Vec3,
    pub margin: f32,
}
impl QueryBounds {
    /// Build a conservative world-space query AABB from the current solver
    /// positions. max_motion is an upper bound on the displacement of any
    /// vertex before the next rigid snapshot, including deformation and wind.
    pub fn from_positions(positions: &[[f32; 4]], max_motion: f32) -> Result<Self, String> {
        if positions.is_empty() || !max_motion.is_finite() || max_motion < 0.0 {
            return Err("invalid deformable position bounds".into());
        }
        let mut min = Vec3::splat(f32::INFINITY);
        let mut max = Vec3::splat(f32::NEG_INFINITY);
        for position in positions {
            let point = Vec3::new(position[0], position[1], position[2]);
            if !point.is_finite() {
                return Err("non-finite deformable position".into());
            }
            min = min.min(point);
            max = max.max(point);
        }
        let bounds = Self {
            min,
            max,
            margin: max_motion,
        };
        bounds.validate()?;
        Ok(bounds)
    }

    /// The caller must supply a displacement envelope if the prepared mesh
    /// contains rest rather than current GPU-simulated positions.
    pub fn from_mesh(
        mesh: &crate::preprocess::PreparedMesh,
        max_motion: f32,
    ) -> Result<Self, String> {
        Self::from_positions(&mesh.positions, max_motion)
    }

    pub fn validate(self) -> Result<(), String> {
        if !self.min.is_finite()
            || !self.max.is_finite()
            || self.min.cmpgt(self.max).any()
            || !self.margin.is_finite()
            || self.margin < 0.0
        {
            return Err("invalid deformable query bounds".into());
        }
        Ok(())
    }
}
#[derive(Clone, Copy, Debug)]
pub struct CharacterProxy {
    pub entity_id: u64,
    pub position: Vec3,
    pub rotation: Quat,
    pub radius: f32,
    pub half_height: f32,
    pub linear_velocity: Vec3,
    pub angular_velocity: Vec3,
    pub friction: f32,
    pub collision_layer: u8,
    pub layer_mask: u16,
}
impl CharacterProxy {
    pub fn snapshot(self) -> ColliderSnapshot {
        ColliderSnapshot {
            entity_id: self.entity_id,
            position: self.position,
            rotation: self.rotation,
            previous_position: self.position,
            previous_rotation: self.rotation,
            linear_velocity: self.linear_velocity,
            angular_velocity: self.angular_velocity,
            friction: self.friction,
            collision_layer: self.collision_layer,
            layer_mask: self.layer_mask,
            sensor: false,
            shape: ColliderSnapshotShape::Capsule {
                radius: self.radius,
                half_height: self.half_height,
            },
        }
    }
}
#[derive(Default)]
pub struct RigidHistory {
    previous: BTreeMap<u64, ColliderSnapshot>,
    current: BTreeMap<u64, ColliderSnapshot>,
    previous_time: Option<f64>,
    current_time: Option<f64>,
}
impl RigidHistory {
    /// Capture after CPU fixed update, including virtual characters/wheels that
    /// are not rigid bodies. Existing physical bodies take precedence.
    pub fn capture(
        &mut self,
        time: f64,
        world: &PhysicsWorld,
        extras: impl IntoIterator<Item = ColliderSnapshot>,
    ) -> Result<(), String> {
        let mut snapshots: BTreeMap<_, _> = world
            .collider_snapshots()
            .into_iter()
            .map(|s| (s.entity_id, s))
            .collect();
        for s in extras {
            snapshots.entry(s.entity_id).or_insert(s);
        }
        self.capture_snapshots(time, snapshots.into_values())
    }
    pub fn capture_snapshots(
        &mut self,
        time: f64,
        snapshots: impl IntoIterator<Item = ColliderSnapshot>,
    ) -> Result<(), String> {
        if !time.is_finite() || self.current_time.is_some_and(|t| time <= t) {
            return Err("rigid capture time must strictly increase".into());
        }
        let mut next = BTreeMap::new();
        for s in snapshots {
            if !s.position.is_finite()
                || !s.rotation.is_finite()
                || s.rotation.length_squared() < 1e-12
                || !s.linear_velocity.is_finite()
                || !s.angular_velocity.is_finite()
            {
                return Err("invalid rigid snapshot".into());
            }
            if next.insert(s.entity_id, s).is_some() {
                return Err("duplicate rigid entity".into());
            }
        }
        self.previous = std::mem::replace(&mut self.current, next);
        self.previous_time = self.current_time;
        self.current_time = Some(time);
        Ok(())
    }
    pub fn reset(&mut self) {
        *self = Self::default();
    }
    pub fn sample(&self, time: f64) -> Result<Vec<ColliderSnapshot>, String> {
        let end = self.current_time.ok_or("no rigid snapshot")?;
        if !time.is_finite() {
            return Err("invalid rigid sample time".into());
        }
        let alpha = self.previous_time.map_or(1.0, |start| {
            ((time - start) / (end - start)).clamp(0.0, 1.0)
        }) as f32;
        Ok(self
            .current
            .values()
            .map(|s| {
                let mut out = s.clone();
                if let Some(p) = self.previous.get(&s.entity_id) {
                    out.position = p.position.lerp(s.position, alpha);
                    out.rotation = p
                        .rotation
                        .normalize()
                        .slerp(s.rotation.normalize(), alpha)
                        .normalize();
                    out.linear_velocity = p.linear_velocity.lerp(s.linear_velocity, alpha);
                    out.angular_velocity = p.angular_velocity.lerp(s.angular_velocity, alpha);
                }
                out
            })
            .collect())
    }
    /// Reset history for a teleported/recreated entity so it never sweeps its old pose.
    pub fn invalidate_previous(&mut self, entity: u64) {
        self.previous.remove(&entity);
    }
    pub fn latest_time(&self) -> Option<f64> {
        self.current_time
    }
    /// Select all proxies overlapping conservative cloth bounds, nearest first.
    /// No silent top-N clipping: capacity exhaustion is returned by the uploader.
    /// Extract collider-query bounds directly from a prepared simulation mesh.
    /// No CPU readback is requested: on a live GPU mesh the caller must provide
    /// a conservative max_motion envelope or use updated CPU positions.
    pub fn pack_at_mesh(
        &self,
        time: f64,
        filter: CollisionFilter,
        material: ContactMaterial,
        mesh: &crate::preprocess::PreparedMesh,
        max_motion: f32,
    ) -> Result<PackedCollisionScene, String> {
        let bounds = QueryBounds::from_mesh(mesh, max_motion)?;
        self.pack_at(time, filter, material, bounds)
    }

    pub fn pack_at(
        &self,
        time: f64,
        filter: CollisionFilter,
        material: ContactMaterial,
        bounds: QueryBounds,
    ) -> Result<PackedCollisionScene, String> {
        bounds.validate()?;
        material.validate()?;
        let mut scene = CollisionScene::new(filter.clone())?;
        for s in self.sample(time)? {
            if filter.accepts_snapshot(&s) {
                scene.append_snapshot(
                    &s,
                    &s.shape,
                    s.position,
                    s.rotation.normalize(),
                    material,
                )?;
            }
        }
        let mut selected = Vec::new();
        for proxy in scene.colliders() {
            let nearest = proxy.position.clamp(bounds.min, bounds.max);
            let d = proxy.position.distance(nearest);
            let reach = proxy.bound_radius() + bounds.margin + proxy.material.thickness;
            if matches!(&proxy.shape, CollisionShape::Plane { .. }) || d <= reach {
                selected.push((d - proxy.bound_radius(), proxy));
            }
        }
        selected.sort_by(|a, b| {
            a.0.total_cmp(&b.0)
                .then_with(|| a.1.entity_id.cmp(&b.1.entity_id))
        });
        let mut out = CollisionScene::new(filter)?;
        for (_, proxy) in selected {
            out.push(proxy.clone())?;
        }
        out.pack()
    }
}

pub mod jolt_bridge;
pub mod rigid_gpu;

/// CPU reaction packet carries the source tick and stable caller-managed body generation.
#[derive(Clone, Copy, Debug)]
pub struct RigidReaction {
    pub tick: u64,
    pub substep: u32,
    pub entity: u64,
    pub generation: u64,
    pub center: Vec3,
    pub impulse: Vec3,
    pub angular_impulse: Vec3,
}

#[derive(Clone, Copy, Debug)]
pub struct ReactionLimits {
    pub max_age: u64,
    pub max_linear: f32,
    pub max_angular: f32,
    pub delay_damping: f32,
}

impl Default for ReactionLimits {
    fn default() -> Self {
        Self {
            max_age: 3,
            max_linear: 100.0,
            max_angular: 50.0,
            delay_damping: 0.25,
        }
    }
}

/// One aggregate reaction per body and tick. Rejects stale generations and duplicate packets.
#[derive(Default)]
pub struct ReactionConsumer {
    last: BTreeMap<(u64, u64), (u64, u32)>,
}
impl ReactionConsumer {
    pub fn apply(
        &mut self,
        world: &mut PhysicsWorld,
        packet: RigidReaction,
        current_tick: u64,
        generation: u64,
        limits: ReactionLimits,
    ) -> bool {
        let Some(age) = current_tick.checked_sub(packet.tick) else {
            return false;
        };
        let key = (packet.entity, packet.generation);
        if packet.generation != generation
            || age > limits.max_age
            || self
                .last
                .get(&key)
                .is_some_and(|&last| last >= (packet.tick, packet.substep))
            || !packet.center.is_finite()
            || !packet.impulse.is_finite()
            || !packet.angular_impulse.is_finite()
            || !limits.max_linear.is_finite()
            || limits.max_linear < 0.0
            || !limits.max_angular.is_finite()
            || limits.max_angular < 0.0
            || !limits.delay_damping.is_finite()
            || limits.delay_damping < 0.0
        {
            return false;
        }
        if world.body_kind_of(packet.entity) != Some(graphon_physics::BodyKind::Dynamic) {
            return false;
        }
        let Some(center) = world.body_center_of_mass_world(packet.entity) else {
            return false;
        };
        let scale = 1.0 / (1.0 + age as f32 * limits.delay_damping);
        let linear = (packet.impulse * scale).clamp_length_max(limits.max_linear);
        let angular = (packet.angular_impulse * scale + (packet.center - center).cross(linear))
            .clamp_length_max(limits.max_angular);
        if !linear.is_finite() || !angular.is_finite() {
            return false;
        }
        if !world.apply_impulse(packet.entity, linear) {
            return false;
        }
        if !world.apply_angular_impulse(packet.entity, angular) {
            return false;
        }
        self.last.insert(key, (packet.tick, packet.substep));
        true
    }
    pub fn invalidate(&mut self, entity: u64) {
        self.last.retain(|(id, _), _| *id != entity);
    }
}
