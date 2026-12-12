//! Independent render submission for registered mesh nodes.
//! Shared mesh/material assets remain owned by the scene.
use super::*;
use graphon_simulation::{SubsystemCompletion, SubsystemKey, SubsystemOperation, SubsystemToken};

pub(super) fn rendering_key(id: AgentId) -> SubsystemKey {
    SubsystemKey {
        entity: id,
        channel: SimulationChannel::Rendering,
    }
}
pub(super) fn rendering_node(world: &World, node: u64) -> Result<usize, String> {
    let index = world
        .instances
        .iter()
        .position(|o| o.id == node)
        .ok_or("missing rendering mesh")?;
    let o = &world.instances[index];
    if o.nav_source
        || o.grass.is_some()
        || o.scatter.is_some()
        || world.requires_deformable_pose(node)
    {
        return Err(
            "unsupported render representation: navigation, scatter or deformable mesh".into(),
        );
    }
    Ok(index)
}
/// Synchronous CPU submission transition. Complete binding admission before
/// the infallible snapshot gate update. No GPU acknowledgement is implied.
pub(super) fn apply_rendering_submission(
    world: &mut World,
    subsystems: &mut graphon_simulation::SubsystemRepresentations<RegionId>,
    suspended: &mut BTreeMap<AgentId, u64>,
    id: AgentId,
    index: usize,
    node: u64,
    region: RegionId,
    generation: u64,
    enabled: bool,
) -> Result<(), String> {
    let key = rendering_key(id);
    if subsystems.pending(key).is_some() {
        return Err("rendering transition pending".into());
    }
    if world.instances.get(index).is_none_or(|o| o.id != node) {
        return Err("stale render node".into());
    }
    if suspended.get(&id).is_some_and(|n| *n != node) {
        return Err("render owner mismatch".into());
    }
    if suspended.contains_key(&id) != enabled {
        return Ok(());
    }
    let binding = EntityBinding {
        root: node,
        entities: vec![node],
    };
    if !enabled && subsystems.active(key).is_none() {
        subsystems
            .adopt(key, binding.clone(), region)
            .map_err(|e| format!("{e:?}"))?;
    }
    let op = if enabled {
        SubsystemOperation::Attach
    } else {
        SubsystemOperation::Detach
    };
    let token = subsystems
        .request(key, op, generation, 0)
        .map_err(|e| format!("{e:?}"))?;
    if subsystems.dispatch_where(1, |k| k == key).first() != Some(&token) {
        subsystems
            .cancel_queued(token)
            .map_err(|e| format!("{e:?}"))?;
        return Err("render transition has no flight capacity".into());
    }
    let completion = if enabled {
        SubsystemCompletion::Attached { binding, region }
    } else {
        SubsystemCompletion::Detached
    };
    subsystems
        .complete(token, generation, completion)
        .map_err(|e| format!("{e:?}"))?;
    if enabled {
        suspended.remove(&id);
        let o = &mut world.instances[index];
        o.instance.prev_transform = o.instance.transform;
        let cache = world.play_render_cache.get_mut();
        cache.previous.remove(&node);
        cache.current.remove(&node);
    } else {
        suspended.insert(id, node);
    }
    Ok(())
}
impl AlifeSession {
    fn rendering_owner(&self, id: AgentId) -> Result<(u64, RegionId, u64), String> {
        let r = self
            .living
            .runtime()
            .registry()
            .object(id)
            .ok_or("unknown rendering owner")?;
        if r.lifecycle().representation() != graphon_simulation::RepresentationPhase::Attached
            || self.living.residency.owner(r.payload().node_uid) != Some(r.payload().region)
        {
            return Err("rendering owner is not resident".into());
        }
        Ok((r.payload().node_uid, r.payload().region, r.generation()))
    }
    fn request_rendering(
        &mut self,
        world: &World,
        id: AgentId,
        enabled: bool,
        priority: i32,
    ) -> Result<(), String> {
        let (node, region, generation) = self.rendering_owner(id)?;
        rendering_node(world, node)?;
        let key = rendering_key(id);
        if self.subsystems.pending(key).is_some() {
            return Err("rendering transition pending".into());
        }
        let detached = self.suspended_rendering.contains_key(&id);
        if detached != enabled {
            return Ok(());
        }
        if !enabled && self.subsystems.active(key).is_none() {
            self.subsystems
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
        let op = if enabled {
            SubsystemOperation::Attach
        } else {
            SubsystemOperation::Detach
        };
        self.subsystems
            .request(key, op, generation, priority)
            .map_err(|e| format!("{e:?}"))?;
        Ok(())
    }
    pub(super) fn execute_rendering(
        &mut self,
        world: &mut World,
        token: SubsystemToken,
    ) -> Result<SubsystemCompletion<RegionId>, String> {
        let id = token.key.entity;
        let (node, region, generation) = self.rendering_owner(id)?;
        if generation != token.owner_generation {
            return Err("stale rendering owner".into());
        }
        let index = rendering_node(world, node)?;
        // Reset object-level motion history for re-entry. Never modify
        // enabled, collision, authored materials or mesh LOD overrides.
        match token.operation {
            SubsystemOperation::Detach => {
                if self.suspended_rendering.contains_key(&id) {
                    return Err("already detached".into());
                }
                self.suspended_rendering.insert(id, node);
                Ok(SubsystemCompletion::Detached)
            }
            SubsystemOperation::Attach => {
                if self.suspended_rendering.get(&id) != Some(&node) {
                    return Err("missing detached rendering record".into());
                }
                self.suspended_rendering.remove(&id);
                let o = &mut world.instances[index];
                o.instance.prev_transform = o.instance.transform;
                let cache = world.play_render_cache.get_mut();
                cache.previous.remove(&node);
                cache.current.remove(&node);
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
    pub(super) fn validate_rendering_node(&self, world: &World, id: AgentId) -> Result<(), String> {
        if let Some(node) = self.suspended_rendering.get(&id) {
            rendering_node(world, *node)?;
        }
        Ok(())
    }
    pub(super) fn validate_suspended_rendering(&self, world: &World) -> Result<(), String> {
        for (id, node) in &self.suspended_rendering {
            let record = self
                .living
                .runtime()
                .registry()
                .object(*id)
                .ok_or("missing rendering owner")?;
            if !record.lifecycle().existence().is_alive() || *node != record.payload().node_uid {
                return Err("invalid suspended rendering owner".into());
            }
            if self.living.residency.loaded(record.payload().region) {
                self.validate_rendering_node(world, *id)?;
            } else {
                let dormant = self
                    .dormant
                    .get(&record.payload().region)
                    .ok_or("missing rendering region")?;
                let scene = crate::scene::SceneData::from_ges_str(&dormant.ges, &world.assets)?;
                if !scene.objects.iter().any(|o| {
                    o.id == *node && !o.nav_source && o.grass.is_none() && o.scatter.is_none()
                }) {
                    return Err("invalid dormant rendering node".into());
                }
            }
        }
        Ok(())
    }
}
impl World {
    /// Queue a render-only transition; the next extract consumes its state.
    pub fn simulation_request_rendering(
        &mut self,
        id: AgentId,
        enabled: bool,
        priority: i32,
    ) -> Result<(), String> {
        let mut s = self
            .alife_session
            .take()
            .ok_or("no Simulation LOD session")?;
        let result = s.request_rendering(self, id, enabled, priority);
        if result.is_ok() {
            s.disable_auto_rendering(id);
        }
        self.alife_session = Some(s);
        result
    }
    pub fn simulation_rendering_pending(&self, id: AgentId) -> bool {
        self.alife_session
            .as_ref()
            .is_some_and(|s| s.subsystems.pending(rendering_key(id)).is_some())
    }
    pub fn simulation_rendering_suspended(&self, id: AgentId) -> bool {
        self.alife_session
            .as_ref()
            .is_some_and(|s| s.suspended_rendering.contains_key(&id))
    }
    pub(crate) fn simulation_rendering_enabled(&self, node: u64) -> bool {
        self.alife_session.as_ref().is_none_or(|s| {
            s.suspended_rendering.is_empty()
                || s.living
                    .runtime()
                    .registry()
                    .object_for_node(node)
                    .is_none_or(|id| !s.suspended_rendering.contains_key(&id))
        })
    }
}
