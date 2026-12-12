//! Independent local navigation query admission for a persistent mesh.
//! Global region transit and already-consumed movement paths are separate.
use super::*;
use graphon_simulation::{SubsystemCompletion, SubsystemKey, SubsystemOperation, SubsystemToken};

pub(super) fn navigation_key(id: AgentId) -> SubsystemKey {
    SubsystemKey {
        entity: id,
        channel: SimulationChannel::Navigation,
    }
}

fn navigation_node(world: &World, node: u64) -> Result<(), String> {
    if !world
        .instances
        .iter()
        .any(|o| o.id == node && !o.nav_source)
    {
        return Err("navigation LOD requires a registered non-nav-source mesh".into());
    }
    Ok(())
}

fn retire_local_queries(world: &mut World, node: u64) -> Result<(), String> {
    // Keep ownership of any running job until the normal completion drain.
    // Reusing its TaskKey after cancel could otherwise admit an old result.
    if world.nav_inflight.keys().any(|(id, _, _)| *id == node) {
        return Err("navigation worker is still in flight".into());
    }
    world.nav_requests.retain(|(id, _, _), _| *id != node);
    world.nav_queue.retain(|(id, _, _)| *id != node);
    world.nav_ready.retain(|(id, _, _), _| *id != node);
    Ok(())
}
impl AlifeSession {
    fn navigation_owner(&self, id: AgentId) -> Result<(u64, RegionId, u64), String> {
        let r = self
            .living
            .runtime()
            .registry()
            .object(id)
            .ok_or("unknown navigation owner")?;
        if r.lifecycle().representation() != graphon_simulation::RepresentationPhase::Attached
            || self.living.residency.owner(r.payload().node_uid) != Some(r.payload().region)
        {
            return Err("navigation owner is not resident".into());
        }
        Ok((r.payload().node_uid, r.payload().region, r.generation()))
    }
    fn request_navigation(
        &mut self,
        world: &World,
        id: AgentId,
        enabled: bool,
        priority: i32,
    ) -> Result<(), String> {
        let (node, region, generation) = self.navigation_owner(id)?;
        navigation_node(world, node)?;
        let key = navigation_key(id);
        if self.subsystems.pending(key).is_some() {
            return Err("navigation transition pending".into());
        }
        let suspended = self.suspended_navigation.get(&id);
        if suspended.is_some_and(|n| *n != node) {
            return Err("navigation owner mismatch".into());
        }
        if suspended.is_some() != enabled {
            return Ok(());
        }
        if !enabled {
            if world.nav_inflight.keys().any(|(id, _, _)| *id == node) {
                return Err("navigation worker is still in flight".into());
            }
            if self.subsystems.active(key).is_none() {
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
        }
        self.subsystems
            .request(
                key,
                if enabled {
                    SubsystemOperation::Attach
                } else {
                    SubsystemOperation::Detach
                },
                generation,
                priority,
            )
            .map_err(|e| format!("{e:?}"))?;
        Ok(())
    }
    pub(super) fn execute_navigation(
        &mut self,
        world: &mut World,
        token: SubsystemToken,
    ) -> Result<SubsystemCompletion<RegionId>, String> {
        let id = token.key.entity;
        let (node, region, generation) = self.navigation_owner(id)?;
        if generation != token.owner_generation {
            return Err("stale navigation owner".into());
        }
        navigation_node(world, node)?;
        match token.operation {
            SubsystemOperation::Detach => {
                if self.suspended_navigation.contains_key(&id) {
                    return Err("navigation already suspended".into());
                }
                retire_local_queries(world, node)?;
                self.suspended_navigation.insert(id, node);
                Ok(SubsystemCompletion::Detached)
            }
            SubsystemOperation::Attach => {
                if self.suspended_navigation.get(&id) != Some(&node) {
                    return Err("missing suspended navigation".into());
                }
                // Old queued/ready results must never cross the transition.
                retire_local_queries(world, node)?;
                self.suspended_navigation.remove(&id);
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
    pub(super) fn validate_navigation_node(
        &self,
        world: &World,
        id: AgentId,
    ) -> Result<(), String> {
        if let Some(node) = self.suspended_navigation.get(&id) {
            navigation_node(world, *node)?;
            if world.nav_inflight.keys().any(|(n, _, _)| n == node)
                || world.nav_requests.keys().any(|(n, _, _)| n == node)
                || world.nav_ready.keys().any(|(n, _, _)| n == node)
                || world.nav_queue.iter().any(|(n, _, _)| n == node)
            {
                return Err("suspended navigation owns outstanding local queries".into());
            }
        }
        Ok(())
    }
    pub(super) fn validate_suspended_navigation(&self, world: &World) -> Result<(), String> {
        for (id, node) in &self.suspended_navigation {
            let record = self
                .living
                .runtime()
                .registry()
                .object(*id)
                .ok_or("missing navigation owner")?;
            if !record.lifecycle().existence().is_alive() || *node != record.payload().node_uid {
                return Err("invalid suspended navigation owner".into());
            }
            if self.living.residency.loaded(record.payload().region) {
                self.validate_navigation_node(world, *id)?;
            } else {
                let dormant = self
                    .dormant
                    .get(&record.payload().region)
                    .ok_or("missing dormant navigation region")?;
                let scene = crate::scene::SceneData::from_ges_str(&dormant.ges, &world.assets)?;
                if !scene.objects.iter().any(|o| o.id == *node && !o.nav_source) {
                    return Err("invalid dormant navigation mesh".into());
                }
            }
        }
        Ok(())
    }
}
impl World {
    pub fn simulation_request_navigation(
        &mut self,
        id: AgentId,
        enabled: bool,
        priority: i32,
    ) -> Result<(), String> {
        let mut s = self
            .alife_session
            .take()
            .ok_or("no Simulation LOD session")?;
        let result = s.request_navigation(self, id, enabled, priority);
        self.alife_session = Some(s);
        result
    }
    pub fn simulation_navigation_pending(&self, id: AgentId) -> bool {
        self.alife_session
            .as_ref()
            .is_some_and(|s| s.subsystems.pending(navigation_key(id)).is_some())
    }
    pub fn simulation_navigation_suspended(&self, id: AgentId) -> bool {
        self.alife_session
            .as_ref()
            .is_some_and(|s| s.suspended_navigation.contains_key(&id))
    }
    /// Pending queue, running A* jobs and ready result counts for diagnostics.
    pub fn simulation_local_navigation_work(&self, id: AgentId) -> Option<(usize, usize, usize)> {
        let node = self.simulation_object(id)?.payload().node_uid;
        Some((
            self.nav_requests
                .keys()
                .filter(|(n, _, _)| *n == node)
                .count(),
            self.nav_inflight
                .keys()
                .filter(|(n, _, _)| *n == node)
                .count(),
            self.nav_ready.keys().filter(|(n, _, _)| *n == node).count(),
        ))
    }
    pub(crate) fn simulation_local_navigation_enabled(&self, node: u64) -> bool {
        self.alife_session.as_ref().is_none_or(|s| {
            s.suspended_navigation.is_empty()
                || s.living
                    .runtime()
                    .registry()
                    .object_for_node(node)
                    .is_none_or(|id| !s.suspended_navigation.contains_key(&id))
        })
    }
}
