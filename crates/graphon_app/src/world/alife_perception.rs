//! Independent live FindTarget sensor residency for registered mesh owners.
//! Shared spatial indices and authoritative logical cognition remain intact.
use super::*;
use graphon_simulation::{SubsystemCompletion, SubsystemKey, SubsystemOperation, SubsystemToken};

pub(super) fn perception_key(id: AgentId) -> SubsystemKey {
    SubsystemKey {
        entity: id,
        channel: SimulationChannel::Perception,
    }
}

fn perception_node(world: &World, node: u64) -> Result<(), String> {
    let object = world
        .instances
        .iter()
        .find(|o| o.id == node && !o.nav_source)
        .ok_or("perception LOD requires a registered mesh")?;
    if !object.behavior_graph.iter().any(|uid| {
        world
            .behavior_graphs
            .get(uid)
            .is_some_and(|graph| graph.nodes.iter().any(|n| n.kind == "find-target"))
    }) {
        return Err("perception LOD requires an assigned FindTarget sensor".into());
    }
    Ok(())
}

fn retire_sensor_cache(world: &mut World, node: u64) {
    for entry in world.play_bg.iter_mut().filter(|p| p.entity == node) {
        for sensor in entry
            .plan
            .graph
            .nodes
            .iter()
            .filter(|n| n.kind == "find-target")
        {
            entry.rt.local_remove(sensor.id);
            entry.rt.payloads.remove(&sensor.id);
        }
    }
}

impl SimulationSession {
    fn perception_owner(&self, id: AgentId) -> Result<(u64, RegionId, u64), String> {
        self.living
            .system
            .resident_object(id)
            .map_err(|e| format!("invalid perception owner: {e:?}"))
    }
    fn request_perception(
        &mut self,
        world: &World,
        id: AgentId,
        enabled: bool,
        priority: i32,
    ) -> Result<(), String> {
        let (node, region, generation) = self.perception_owner(id)?;
        perception_node(world, node)?;
        let key = perception_key(id);
        if self.living.system.subsystems.pending(key).is_some() {
            return Err("perception transition pending".into());
        }
        let suspended = self.suspended_perception.get(&id);
        if suspended.is_some_and(|n| *n != node) {
            return Err("perception owner mismatch".into());
        }
        if suspended.is_some() != enabled {
            return Ok(());
        }
        if !enabled && self.living.system.subsystems.active(key).is_none() {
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
        self.living
            .system
            .request_representation(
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
    pub(super) fn execute_perception(
        &mut self,
        world: &mut World,
        token: SubsystemToken,
    ) -> Result<SubsystemCompletion<RegionId>, String> {
        let id = token.key.entity;
        let (node, region, generation) = self.perception_owner(id)?;
        if generation != token.owner_generation {
            return Err("stale perception owner".into());
        }
        perception_node(world, node)?;
        match token.operation {
            SubsystemOperation::Detach => {
                if self.suspended_perception.contains_key(&id) {
                    return Err("perception already suspended".into());
                }
                retire_sensor_cache(world, node);
                self.suspended_perception.insert(id, node);
                Ok(SubsystemCompletion::Detached)
            }
            SubsystemOperation::Attach => {
                if self.suspended_perception.get(&id) != Some(&node) {
                    return Err("missing suspended perception".into());
                }
                // Re-admission always starts with a fresh scan.
                retire_sensor_cache(world, node);
                self.suspended_perception.remove(&id);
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
    pub(super) fn validate_perception_node(
        &self,
        world: &World,
        id: AgentId,
    ) -> Result<(), String> {
        if let Some(node) = self.suspended_perception.get(&id) {
            perception_node(world, *node)?;
        }
        Ok(())
    }
    pub(super) fn validate_suspended_perception(&self, world: &World) -> Result<(), String> {
        for (id, node) in &self.suspended_perception {
            let record = self
                .living
                .system
                .entities()
                .object(*id)
                .ok_or("missing perception owner")?;
            if !record.lifecycle().existence().is_alive() || *node != record.payload().node_uid {
                return Err("invalid suspended perception owner".into());
            }
            if self.living.system.residency.loaded(record.payload().region) {
                self.validate_perception_node(world, *id)?;
            } else {
                let dormant = self
                    .dormant
                    .get(&record.payload().region)
                    .ok_or("missing dormant perception region")?;
                let scene = crate::scene::SceneData::from_ges_str(&dormant.ges, &world.assets)?;
                let object = scene
                    .objects
                    .iter()
                    .find(|o| o.id == *node && !o.nav_source)
                    .ok_or("missing dormant perception mesh")?;
                let mut sensor = false;
                for path in &object.behavior_graph {
                    let (_, graph) = crate::behavior_graph::load_asset(path)?;
                    sensor |= graph.nodes.iter().any(|n| n.kind == "find-target");
                }
                if !sensor {
                    return Err("missing dormant FindTarget sensor".into());
                }
            }
        }
        Ok(())
    }
    pub(super) fn strip_suspended_perception(&self, world: &mut World, region: Option<RegionId>) {
        for (id, node) in &self.suspended_perception {
            if self
                .living
                .system
                .entities()
                .object(*id)
                .is_some_and(|r| region.is_none_or(|v| v == r.payload().region))
            {
                retire_sensor_cache(world, *node);
            }
        }
    }
}
impl World {
    pub fn simulation_request_perception(
        &mut self,
        id: AgentId,
        enabled: bool,
        priority: i32,
    ) -> Result<(), String> {
        let mut s = self
            .simulation_session
            .take()
            .ok_or("no Simulation LOD session")?;
        let result = s.request_perception(self, id, enabled, priority);
        self.simulation_session = Some(s);
        result
    }
    pub fn simulation_perception_pending(&self, id: AgentId) -> bool {
        self.simulation_session.as_ref().is_some_and(|s| {
            s.living
                .system
                .subsystems
                .pending(perception_key(id))
                .is_some()
        })
    }
    pub fn simulation_perception_suspended(&self, id: AgentId) -> bool {
        self.simulation_session
            .as_ref()
            .is_some_and(|s| s.suspended_perception.contains_key(&id))
    }
    pub(crate) fn simulation_local_perception_enabled(&self, node: u64) -> bool {
        self.simulation_session.as_ref().is_none_or(|s| {
            s.suspended_perception.is_empty()
                || s.living
                    .system
                    .entities()
                    .object_for_node(node)
                    .is_none_or(|id| !s.suspended_perception.contains_key(&id))
        })
    }
}
