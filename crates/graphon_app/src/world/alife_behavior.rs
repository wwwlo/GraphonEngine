//! Independent scheduler residency for a drained standalone Frame graph.
use super::*;
use graphon_behavior::{BgRuntimeSave, BgSuspensionCheckpoint};
use graphon_simulation::{SubsystemCompletion, SubsystemKey, SubsystemOperation, SubsystemToken};

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SuspendedBehavior {
    pub node_uid: u64,
    pub graph_uid: u64,
    #[serde(default)]
    component_id: u64,
    graph_definition: String,
    checkpoint: BgSuspensionCheckpoint,
    captured_at: f32,
    tick_accum: f32,
}
impl SuspendedBehavior {
    fn validate_graph(
        &self,
        graph: &crate::behavior_graph::BehaviorGraph,
    ) -> Result<BgRuntimeSave, String> {
        if self.node_uid == 0
            || self.graph_uid == 0
            || !self.captured_at.is_finite()
            || self.captured_at < 0.
            || !self.tick_accum.is_finite()
            || self.tick_accum < 0.
            || serde_yaml_ng::to_string(graph).map_err(|e| e.to_string())? != self.graph_definition
        {
            return Err("suspended Behavior graph identity or clock mismatch".into());
        }
        let save = self
            .checkpoint
            .runtime_for_graph(graph)
            .map_err(|e| format!("{e:?}"))?;
        if self.checkpoint.resumable() || !save.locals.is_empty() || !save.continuation.is_empty() {
            return Err("unsupported suspended Behavior execution state".into());
        }
        Ok(save)
    }
}
pub(super) fn behavior_key(id: AgentId) -> SubsystemKey {
    SubsystemKey {
        entity: id,
        channel: SimulationChannel::Behavior,
    }
}
fn assignment(world: &World, node: u64) -> Result<crate::scene::ComponentGraphSlot, String> {
    let object = world
        .instances
        .iter()
        .find(|o| o.id == node)
        .ok_or("missing Behavior mesh")?;
    if object.behavior_graph.len()>1 {
        return Err("Behavior LOD requires one assigned graph".into());
    }
    let slots=world.authored_runtime_slots(object);
    let [slot]=slots.as_slice() else {
        return Err("Behavior LOD requires one enabled component graph".into());
    };
    if !object.enabled
        || world
            .prefab_instances
            .iter()
            .any(|p| p.entity_ids.contains(&node))
    {
        return Err("Behavior LOD requires an enabled standalone mesh".into());
    }
    Ok(*slot)
}
fn capture(world: &World, node: u64) -> Result<SuspendedBehavior, String> {
    let slot = assignment(world, node)?;
    let uid=slot.uid;
    let mut entries = world.play_bg.iter().filter(|p| p.entity == node);
    let entry = entries.next().ok_or("missing live Behavior graph")?;
    if entries.next().is_some()
        || entry.graph_uid != uid
        || entry.plan.schedule != crate::behavior_graph::BgSchedule::Frame
        || !entry.pending_events.is_empty()
        || entry.skipped_frame
        || world.nav_requests.keys().any(|(id, _, _)| *id == node)
        || world.nav_inflight.keys().any(|(id, _, _)| *id == node)
        || world.nav_ready.keys().any(|(id, _, _)| *id == node)
        || world.bg_sounds.iter().any(|s| s.owner == node)
        || world.bg_slots.contains_key(&node)
        || world
            .bg_slots
            .values()
            .flatten()
            .any(|c| c.claimant == node)
    {
        return Err("Behavior LOD requires a drained Frame graph without external work".into());
    }
    let graph = world
        .behavior_graphs
        .get(&uid)
        .ok_or("missing Behavior asset")?;
    if &entry.plan.graph != graph {
        return Err("live Behavior graph differs from asset".into());
    }
    let checkpoint =
        BgSuspensionCheckpoint::capture(&entry.rt, graph, &crate::behavior_graph::bg_registry())
            .map_err(|e| format!("{e:?}"))?;
    let state = SuspendedBehavior {
        node_uid: node,
        graph_uid: uid,
        component_id: slot.id,
        graph_definition: serde_yaml_ng::to_string(graph).map_err(|e| e.to_string())?,
        checkpoint,
        captured_at: world.play_time_s,
        tick_accum: entry.tick_accum,
    };
    state.validate_graph(graph)?;
    Ok(state)
}
fn recreate(world: &mut World, state: &SuspendedBehavior) -> Result<(), String> {
    let node = state.node_uid;
    let slot=assignment(world,node)?;
    if slot.uid != state.graph_uid || !crate::scene::object_components::matches_saved_component(slot.id,state.component_id)
        || world.play_bg.iter().any(|p| p.entity == node)
    {
        return Err("Behavior assignment or live runtime conflict".into());
    }
    let graph = world
        .behavior_graphs
        .get(&state.graph_uid)
        .ok_or("missing Behavior asset")?;
    let save = state.validate_graph(graph)?;
    let plan = world
        .bg_plan(state.graph_uid)
        .ok_or("Behavior graph compile failed")?;
    if plan.schedule != crate::behavior_graph::BgSchedule::Frame {
        return Err("Behavior schedule changed".into());
    }
    state.validate_graph(&plan.graph)?;
    let mut rt = crate::behavior_graph::BgRuntime::from_graph(&plan.graph);
    rt.vars = save.vars;
    rt.started = save.started;
    for (due, id) in save.pending {
        let remaining = (due - state.captured_at).max(0.);
        let shifted = world.play_time_s + remaining;
        if !shifted.is_finite() {
            return Err("Behavior delay overflow".into());
        }
        rt.pending.push((shifted, id));
    }
    world.play_bg.push_back(PlayBg {
        component_id: slot.id,
        entity: node,
        graph_uid: state.graph_uid,
        plan,
        rt,
        tick_accum: state.tick_accum,
        pending_events: Vec::new(),
        skipped_frame: false,
    });
    Ok(())
}
impl SimulationSession {
    fn behavior_owner(&self, id: AgentId) -> Result<(u64, RegionId, u64), String> {
        self.living
            .system
            .resident_object(id)
            .map_err(|e| format!("invalid behavior owner: {e:?}"))
    }
    fn request_behavior(
        &mut self,
        world: &World,
        id: AgentId,
        enabled: bool,
        priority: i32,
    ) -> Result<(), String> {
        let (node, region, generation) = self.behavior_owner(id)?;
        assignment(world, node)?;
        let key = behavior_key(id);
        if self.living.system.subsystems.pending(key).is_some() {
            return Err("Behavior transition pending".into());
        }
        let active = world.play_bg.iter().any(|p| p.entity == node);
        let suspended = self.suspended_behavior.get(&id);
        if active == suspended.is_some() {
            return Err("inconsistent Behavior runtime ownership".into());
        }
        if enabled == active {
            return Ok(());
        }
        if enabled {
            self.validate_behavior_node(world, id, true)?;
        } else {
            capture(world, node)?;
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
    pub(super) fn execute_behavior(
        &mut self,
        world: &mut World,
        token: SubsystemToken,
    ) -> Result<SubsystemCompletion<RegionId>, String> {
        let id = token.key.entity;
        let (node, region, generation) = self.behavior_owner(id)?;
        if generation != token.owner_generation {
            return Err("stale Behavior owner".into());
        }
        match token.operation {
            SubsystemOperation::Detach => {
                if self.suspended_behavior.contains_key(&id) {
                    return Err("Behavior already suspended".into());
                }
                let state = capture(world, node)?;
                world.play_bg.retain(|p| p.entity != node);
                self.suspended_behavior.insert(id, state);
                Ok(SubsystemCompletion::Detached)
            }
            SubsystemOperation::Attach => {
                let state = self
                    .suspended_behavior
                    .get(&id)
                    .ok_or("missing suspended Behavior")?;
                if state.node_uid != node {
                    return Err("Behavior owner mismatch".into());
                }
                recreate(world, state)?;
                self.suspended_behavior.remove(&id);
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
    pub(super) fn validate_behavior_node(
        &self,
        world: &World,
        id: AgentId,
        require_detached: bool,
    ) -> Result<(), String> {
        if let Some(state) = self.suspended_behavior.get(&id) {
            let owner = self
                .living
                .system
                .entities()
                .object(id)
                .ok_or("missing Behavior owner")?;
            if state.node_uid != owner.payload().node_uid
                || { let slot=assignment(world,state.node_uid)?; slot.uid!=state.graph_uid || !crate::scene::object_components::matches_saved_component(slot.id,state.component_id) }
            {
                return Err("suspended Behavior node mismatch".into());
            }
            let graph = world
                .behavior_graphs
                .get(&state.graph_uid)
                .ok_or("missing suspended Behavior asset")?;
            state.validate_graph(graph)?;
            if require_detached && world.play_bg.iter().any(|p| p.entity == state.node_uid) {
                return Err("suspended Behavior has live runtime".into());
            }
        }
        Ok(())
    }
    pub(super) fn validate_suspended_behavior(
        &self,
        world: &World,
        require_detached: bool,
    ) -> Result<(), String> {
        for (id, state) in &self.suspended_behavior {
            let record = self
                .living
                .system
                .entities()
                .object(*id)
                .ok_or("missing Behavior owner")?;
            if !record.lifecycle().existence().is_alive()
                || state.node_uid != record.payload().node_uid
            {
                return Err("invalid suspended Behavior owner".into());
            }
            if self.living.system.residency.loaded(record.payload().region) {
                self.validate_behavior_node(world, *id, require_detached)?;
            } else {
                let dormant = self
                    .dormant
                    .get(&record.payload().region)
                    .ok_or("missing dormant Behavior region")?;
                let scene = crate::scene::SceneData::from_ges_str(&dormant.ges, &world.assets)?;
                let object = scene
                    .objects
                    .iter()
                    .find(|o| o.id == state.node_uid)
                    .ok_or("missing dormant Behavior mesh")?;
                let [path] = object.behavior_graph.as_slice() else {
                    return Err("invalid dormant Behavior assignment".into());
                };
                let (uid, graph) = crate::behavior_graph::load_asset(path)?;
                if uid != state.graph_uid {
                    return Err("dormant Behavior UID mismatch".into());
                }
                state.validate_graph(&graph)?;
                let ids = dormant.entities.iter().copied().collect();
                let runtime = World::parse_alife_region_runtime(&dormant.runtime, &ids)?;
                if runtime.bg.iter().any(|p| p.entity == state.node_uid) {
                    return Err("dormant Behavior has conflicting live runtime".into());
                }
            }
        }
        Ok(())
    }
    pub(super) fn strip_suspended_behavior(&self, world: &mut World, region: Option<RegionId>) {
        let nodes: BTreeSet<_> = self
            .suspended_behavior
            .iter()
            .filter_map(|(id, state)| {
                let r = self.living.system.entities().object(*id)?;
                (region.is_none_or(|v| v == r.payload().region)).then_some(state.node_uid)
            })
            .collect();
        world.play_bg.retain(|p| !nodes.contains(&p.entity));
    }
}
impl World {
    pub fn simulation_request_behavior(
        &mut self,
        id: AgentId,
        enabled: bool,
        priority: i32,
    ) -> Result<(), String> {
        let mut s = self
            .simulation_session
            .take()
            .ok_or("no Simulation LOD session")?;
        let result = s.request_behavior(self, id, enabled, priority);
        self.simulation_session = Some(s);
        result
    }
    pub fn simulation_behavior_pending(&self, id: AgentId) -> bool {
        self.simulation_session.as_ref().is_some_and(|s| {
            s.living
                .system
                .subsystems
                .pending(behavior_key(id))
                .is_some()
        })
    }
    pub fn simulation_behavior_suspended(&self, id: AgentId) -> bool {
        self.simulation_session
            .as_ref()
            .is_some_and(|s| s.suspended_behavior.contains_key(&id))
    }
    pub(crate) fn simulation_behavior_assignment_locked(&self, node: u64) -> bool {
        self.simulation_object_for_node(node).is_some_and(|id| {
            self.simulation_behavior_suspended(id) || self.simulation_behavior_pending(id)
        })
    }
}
