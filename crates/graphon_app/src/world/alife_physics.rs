//! Owner-thread adapter for independent rigid-body representation.
use super::*;
use graphon_physics::{BodyKind, ColliderKind};
use graphon_simulation::{SubsystemCompletion, SubsystemKey, SubsystemOperation, SubsystemToken};

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SuspendedPhysics {
    pub node_uid: u64,
    pub authored: crate::scene::GesPhysics,
    pub mass: f32,
    pub center: [f32; 3],
    pub inertia_scale: [f32; 3],
    pub linear: [f32; 3],
    pub angular: [f32; 3],
    pub friction: f32,
    pub restitution: f32,
    pub iteration_cap: u8,
}

impl SuspendedPhysics {
    pub(super) fn valid(&self) -> bool {
        let p = crate::scene::physics_to_body(self.authored);
        self.node_uid != 0
            && supported_params(p)
            && self.mass.is_finite()
            && self.mass > 0.
            && self.center.iter().all(|v| v.is_finite() && v.abs() <= 100.)
            && self
                .inertia_scale
                .iter()
                .all(|v| v.is_finite() && (0.05..=20.).contains(v))
            && self
                .linear
                .iter()
                .chain(self.angular.iter())
                .all(|v| v.is_finite())
            && self.friction.is_finite()
            && self.friction >= 0.
            && self.restitution.is_finite()
            && (0.0..=1.0).contains(&self.restitution)
            && (self.iteration_cap == 0 || (4..=10).contains(&self.iteration_cap))
    }
}
fn supported_params(p: graphon_physics::BodyParams) -> bool {
    p.kind == BodyKind::Dynamic
        && p.collider == ColliderKind::Box
        && !p.sensor
        && p.mass.is_finite()
        && p.mass >= 0.
        && p.size
            .is_none_or(|s| s.iter().all(|v| v.is_finite() && *v > 0.))
        && p.friction.is_none_or(|v| v.is_finite() && v >= 0.)
        && p.restitution
            .is_none_or(|v| v.is_finite() && (0.0..=1.0).contains(&v))
        && p.vehicle_grip_longitudinal.is_none_or(|v| v.is_finite())
        && p.vehicle_grip_lateral.is_none_or(|v| v.is_finite())
}
pub(super) fn physics_key(id: AgentId) -> SubsystemKey {
    SubsystemKey {
        entity: id,
        channel: SimulationChannel::Physics,
    }
}
fn isolated_node(world: &World, node: u64) -> Result<usize, String> {
    let index = world
        .instances
        .iter()
        .position(|o| o.id == node)
        .ok_or("missing physics mesh node")?;
    let o = &world.instances[index];
    if o.ragdoll
        || o.nav_source
        || o.parent.is_some()
        || world
            .physics_joints
            .iter()
            .any(|j| j.a == node || j.b == node)
        || world
            .prefab_instances
            .iter()
            .any(|p| p.entity_ids.contains(&node))
        || world.alife_entity_ids().into_iter().any(|id| {
            world
                .entity_local_parent_of(id)
                .is_some_and(|(_, parent)| parent == Some(node))
        })
    {
        return Err("physics LOD requires an isolated, non-ragdoll mesh node".into());
    }
    let transform = o.instance.transform;
    let (scale, _, _) = transform.to_scale_rotation_translation();
    if !transform.is_finite() || !scale.is_finite() || scale.min_element() <= 0. {
        return Err("invalid physics LOD transform".into());
    }
    Ok(index)
}
fn capture(world: &World, index: usize) -> Result<SuspendedPhysics, String> {
    let o = &world.instances[index];
    let params = o
        .physics
        .filter(|p| supported_params(*p))
        .ok_or("unsupported dynamic box")?;
    if !o.enabled {
        return Err("disabled physics node".into());
    }
    let phys = world.play_physics.as_ref().ok_or("no physics world")?;
    if phys.body_kind(o.id) != Some(BodyKind::Dynamic) || phys.body_has_pending_forces(o.id) {
        return Err("body is absent, not dynamic, or has pending forces".into());
    }
    let (linear, angular) = phys
        .body_velocities(o.id)
        .ok_or("missing body velocities")?;
    let (center, inertia_scale) = phys
        .body_mass_distribution(o.id)
        .ok_or("missing mass distribution")?;
    let (friction, restitution) = phys.body_surface(o.id).ok_or("missing body surface")?;
    let state = SuspendedPhysics {
        node_uid: o.id,
        authored: crate::scene::body_to_physics(params),
        mass: phys.body_mass(o.id).ok_or("missing mass")?,
        center: center.to_array(),
        inertia_scale: inertia_scale.to_array(),
        linear: linear.to_array(),
        angular: angular.to_array(),
        friction,
        restitution,
        iteration_cap: phys
            .velocity_iteration_cap(o.id)
            .ok_or("missing iteration cap")?,
    };
    if !state.valid() {
        return Err("invalid suspended physics state".into());
    }
    Ok(state)
}
fn recreate(world: &mut World, index: usize, state: &SuspendedPhysics) -> Result<(), String> {
    let o = &mut world.instances[index];
    if !o.enabled || o.physics.is_some() || o.id != state.node_uid || !state.valid() {
        return Err("invalid physics resume node".into());
    }
    let phys = world.play_physics.as_mut().ok_or("no physics world")?;
    if phys.body_kind(o.id).is_some() {
        return Err("body already exists".into());
    }
    let authored = crate::scene::physics_to_body(state.authored);
    let mut params = authored;
    params.collision_layer = o.layer;
    params.friction = Some(state.friction);
    params.restitution = Some(state.restitution);
    o.physics = Some(params);
    let success = World::add_play_object_body(&world.meshes, phys, o, None)
        && phys.set_body_mass(o.id, state.mass)
        && phys.set_mass_distribution(
            o.id,
            Vec3::from_array(state.center),
            Vec3::from_array(state.inertia_scale),
        )
        && phys.set_body_velocities(
            o.id,
            Vec3::from_array(state.linear),
            Vec3::from_array(state.angular),
        )
        && phys.set_velocity_iteration_cap(o.id, state.iteration_cap);
    if !success {
        phys.remove_body(o.id);
        o.physics = None;
        return Err("failed to recreate physics body".into());
    }
    o.physics = Some(authored);
    Ok(())
}

impl SimulationSession {
    fn physics_owner(&self, id: AgentId) -> Result<(u64, RegionId, u64), String> {
        let r = self
            .living
            .system
            .entities()
            .object(id)
            .ok_or("unknown physics entity")?;
        if !matches!(
            r.kind(),
            SimulationEntityKind::Physical | SimulationEntityKind::Dynamic
        ) || r.lifecycle().representation() != graphon_simulation::RepresentationPhase::Attached
            || self.living.system.residency.owner(r.payload().node_uid) != Some(r.payload().region)
        {
            return Err("unsupported or nonresident physics entity".into());
        }
        Ok((r.payload().node_uid, r.payload().region, r.generation()))
    }
    fn request_physics(
        &mut self,
        world: &World,
        id: AgentId,
        enabled: bool,
        priority: i32,
    ) -> Result<(), String> {
        let (node, region, generation) = self.physics_owner(id)?;
        let index = isolated_node(world, node)?;
        let key = physics_key(id);
        if self.living.system.subsystems.pending(key).is_some() {
            return Err("physics transition pending".into());
        }
        let active = world
            .play_physics
            .as_ref()
            .and_then(|p| p.body_kind(node))
            .is_some();
        let suspended = self.suspended_physics.contains_key(&id);
        if enabled {
            if active && !suspended {
                return Ok(());
            }
            if active
                || !suspended
                || !world.instances[index].enabled
                || world.instances[index].physics.is_some()
            {
                return Err("physics body cannot be resumed".into());
            }
        } else {
            if suspended && !active {
                return Ok(());
            }
            if suspended || !active {
                return Err("physics body cannot be suspended".into());
            }
            capture(world, index)?;
            if self.living.system.subsystems.active(key).is_none() {
                self.living
                    .system
                    .subsystems
                    .adopt(
                        key,
                        EntityBinding {
                            root: node,
                            entities: vec![node],
                        },
                        region,
                    )
                    .map_err(|e| format!("{e:?}"))?;
            }
        }
        let operation = if enabled {
            SubsystemOperation::Attach
        } else {
            SubsystemOperation::Detach
        };
        self.living
            .system
            .request_representation(key, operation, generation, priority)
            .map_err(|e| format!("{e:?}"))?;
        Ok(())
    }
    fn execute_physics(
        &mut self,
        world: &mut World,
        token: SubsystemToken,
    ) -> Result<SubsystemCompletion<RegionId>, String> {
        let id = token.key.entity;
        let (node, region, generation) = self.physics_owner(id)?;
        if token.owner_generation != generation {
            return Err("stale physics owner".into());
        }
        let index = isolated_node(world, node)?;
        match token.operation {
            SubsystemOperation::Detach => {
                if self.suspended_physics.contains_key(&id) {
                    return Err("already suspended".into());
                }
                let state = capture(world, index)?;
                if !world.play_physics.as_mut().unwrap().remove_body(node) {
                    return Err("failed to remove physics body".into());
                }
                world.instances[index].physics = None;
                self.suspended_physics.insert(id, state);
                world.bg_grounded.remove(&node);
                world.bg_ground_entity.remove(&node);
                world.bg_air_carrier_velocity.remove(&node);
                world.footsteps.reset_entity(node);
                Ok(SubsystemCompletion::Detached)
            }
            SubsystemOperation::Attach => {
                let state = self
                    .suspended_physics
                    .get(&id)
                    .ok_or("missing suspended body")?
                    .clone();
                recreate(world, index, &state)?;
                self.suspended_physics.remove(&id);
                Ok(SubsystemCompletion::Attached {
                    binding: EntityBinding {
                        root: node,
                        entities: vec![node],
                    },
                    region,
                })
            }
        }
    }
    pub(super) fn process_subsystems(&mut self, world: &mut World) {
        let work = self
            .living
            .system
            .subsystems
            .dispatch_where(self.lod_config.max_changes, |k| {
                k.channel != SimulationChannel::Audio
            });
        self.audio_dispatch_budget = self.lod_config.max_changes.saturating_sub(work.len());
        for token in work {
            let operation = match token.key.channel {
                SimulationChannel::Physics => self.execute_physics(world, token),
                SimulationChannel::Animation => self.execute_animation(world, token),
                SimulationChannel::Rendering => self.execute_rendering(world, token),
                SimulationChannel::Behavior => self.execute_behavior(world, token),
                SimulationChannel::Navigation => self.execute_navigation(world, token),
                SimulationChannel::Perception => self.execute_perception(world, token),
                _ => Err("unsupported subsystem adapter".into()),
            };
            let result = match operation {
                Ok(result) => result,
                Err(e) => {
                    log::warn!("Subsystem LOD {:?}: {e}", token.key);
                    SubsystemCompletion::FailedWithReason(e)
                }
            };
            // Same owner thread, no callbacks or concurrent registry mutation.
            if let Err(e) = self.living.system.complete_representation(token, result) {
                log::warn!("Subsystem LOD acknowledgement: {e:?}");
            }
        }
    }
    pub(super) fn validate_suspended_physics(&self, world: &World) -> Result<(), String> {
        for (id, state) in &self.suspended_physics {
            let record = self
                .living
                .system
                .entities()
                .object(*id)
                .ok_or("missing suspended physics owner")?;
            if !record.lifecycle().existence().is_alive()
                || state.node_uid != record.payload().node_uid
                || !matches!(
                    record.kind(),
                    SimulationEntityKind::Physical | SimulationEntityKind::Dynamic
                )
                || !state.valid()
            {
                return Err("invalid suspended physics owner or payload".into());
            }
            if self.living.system.residency.loaded(record.payload().region) {
                let index = isolated_node(world, state.node_uid)?;
                if world.instances[index].physics.is_some()
                    || world
                        .play_physics
                        .as_ref()
                        .is_some_and(|p| p.body_kind(state.node_uid).is_some())
                {
                    return Err("suspended physics has a live or authored body".into());
                }
            } else {
                let dormant = self
                    .dormant
                    .get(&record.payload().region)
                    .ok_or("missing suspended region")?;
                let scene = crate::scene::SceneData::from_ges_str(&dormant.ges, &world.assets)?;
                if !scene
                    .objects
                    .iter()
                    .any(|o| o.id == state.node_uid && o.physics.is_none())
                    || dormant.bodies.iter().any(|b| b.entity == state.node_uid)
                {
                    return Err("invalid dormant suspended physics body".into());
                }
            }
        }
        Ok(())
    }
}
impl World {
    /// Explicit request, processed at the next owner-thread frame boundary.
    /// Does not change scene visibility, Behavior or animation state.
    pub fn simulation_request_physics(
        &mut self,
        id: AgentId,
        enabled: bool,
        priority: i32,
    ) -> Result<(), String> {
        let mut session = self
            .simulation_session
            .take()
            .ok_or("no Simulation LOD session")?;
        let result = session.request_physics(self, id, enabled, priority);
        self.simulation_session = Some(session);
        result
    }
    pub fn simulation_physics_pending(&self, id: AgentId) -> bool {
        self.simulation_session.as_ref().is_some_and(|s| {
            s.living
                .system
                .subsystems
                .pending(physics_key(id))
                .is_some()
        })
    }
    pub fn simulation_physics_suspended(&self, id: AgentId) -> bool {
        self.simulation_session
            .as_ref()
            .is_some_and(|s| s.suspended_physics.contains_key(&id))
    }
    pub fn simulation_physics_body(&self, id: AgentId) -> bool {
        self.simulation_object(id).is_some_and(|o| {
            self.play_physics
                .as_ref()
                .is_some_and(|p| p.body_kind(o.payload().node_uid).is_some())
        })
    }
}
