//! Opt-in autonomous policy coordination. All mutations run on the simulation
//! owner thread; GOAP and scoring never access live entity handles.
use crate::*;
use graphon_behavior::{
    portable_action::{PortableActionError, PortableActionOutcome, PortableActionPlan},
    BehaviorGraph, BgRuntime, BgRuntimeSave,
};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GoalProgram {
    pub goal: GoalDefinition,
    pub desired: Vec<Condition>,
    pub actions: Vec<ActionSpec>,
    #[serde(default)]
    pub relief: BTreeMap<AssetUid, BTreeMap<NeedKind, f32>>,
}
impl GoalProgram {
    pub fn valid(&self) -> bool {
        self.goal.valid()
            && !self.actions.is_empty()
            && self.actions.iter().all(ActionSpec::valid)
            && self
                .actions
                .iter()
                .map(|a| a.id)
                .collect::<BTreeSet<_>>()
                .len()
                == self.actions.len()
            && self
                .desired
                .iter()
                .map(|f| f.key)
                .collect::<BTreeSet<_>>()
                .len()
                == self.desired.len()
            && self.relief.iter().all(|(id, relief)| {
                self.actions.iter().any(|a| a.id == *id)
                    && relief
                        .values()
                        .all(|v| v.is_finite() && (0.0..=1.0).contains(v))
            })
    }
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct LogicalGraphContext {
    pub archetype: AssetUid,
    pub runtime: BgRuntimeSave,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct CognitionCheckpoint {
    pub terrain: Option<TerrainCheckpoint>,
    pub needs: NeedsCheckpoint,
    pub utility: UtilityCheckpoint,
    pub knowledge: KnowledgeCheckpoint,
    pub behavior: BehaviorCheckpoint,
    pub programs: BTreeMap<AssetUid, Vec<GoalProgram>>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub logical_graphs: BTreeMap<AssetUid, BehaviorGraph>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub logical_dependencies: BTreeMap<AssetUid, BTreeMap<String, BehaviorGraph>>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub logical_contexts: BTreeMap<AgentId, LogicalGraphContext>,
    pub facts: BTreeMap<AgentId, WorldFacts>,
    #[serde(default)]
    pub contexts: BTreeMap<AgentId, UtilityContext>,
    pub fact_revision: BTreeMap<AgentId, u64>,
    pub next_decision: BTreeMap<AgentId, SimulationTick>,
    pub offline_finish: BTreeMap<AgentId, SimulationTick>,
    pub retry_after: BTreeMap<AgentId, SimulationTick>,
    pub failure_count: BTreeMap<AgentId, u32>,
    #[serde(default)]
    pub blocked_actions: BTreeMap<AgentId, BTreeMap<AssetUid, SimulationTick>>,
    pub requested: BTreeMap<AgentId, AssetUid>,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CognitionError {
    InvalidPolicy,
    MissingAgent,
    UnknownGoal,
    NoAction,
    Stale,
    Terrain(TerrainError),
    Needs(NeedsError),
    Behavior(ActionBridgeError),
    Registry(RegistryError),
}
impl From<TerrainError> for CognitionError {
    fn from(e: TerrainError) -> Self {
        Self::Terrain(e)
    }
}
impl From<NeedsError> for CognitionError {
    fn from(e: NeedsError) -> Self {
        Self::Needs(e)
    }
}
impl From<RegistryError> for CognitionError {
    fn from(e: RegistryError) -> Self {
        Self::Registry(e)
    }
}
impl From<ActionBridgeError> for CognitionError {
    fn from(e: ActionBridgeError) -> Self {
        Self::Behavior(e)
    }
}

pub struct CognitionRuntime {
    pub terrains: TerrainSystem,
    pub needs: NeedsSystem,
    pub selector: UtilitySelector,
    pub planner: GoapPlanner,
    pub knowledge: KnowledgeSystem,
    pub behavior: BehaviorBridge,
    programs: BTreeMap<AssetUid, Vec<GoalProgram>>,
    logical_graphs: BTreeMap<AssetUid, PortableActionPlan>,
    logical_contexts: BTreeMap<AgentId, (AssetUid, BgRuntime)>,
    facts: BTreeMap<AgentId, WorldFacts>,
    fact_revision: BTreeMap<AgentId, u64>,
    next_decision: BTreeMap<AgentId, SimulationTick>,
    offline_finish: BTreeMap<AgentId, SimulationTick>,
    retry_after: BTreeMap<AgentId, SimulationTick>,
    failure_count: BTreeMap<AgentId, u32>,
    blocked_actions: BTreeMap<AgentId, BTreeMap<AssetUid, SimulationTick>>,
    requested: BTreeMap<AgentId, AssetUid>,
    contexts: BTreeMap<AgentId, UtilityContext>,
}
impl CognitionRuntime {
    pub fn new(day_ticks: u64) -> Self {
        Self {
            terrains: TerrainSystem::new(day_ticks.max(1)).expect("nonzero day"),
            needs: NeedsSystem::default(),
            selector: UtilitySelector::default(),
            planner: GoapPlanner::new(128),
            knowledge: KnowledgeSystem::default(),
            behavior: BehaviorBridge::default(),
            programs: BTreeMap::new(),
            logical_graphs: BTreeMap::new(),
            logical_contexts: BTreeMap::new(),
            facts: BTreeMap::new(),
            fact_revision: BTreeMap::new(),
            next_decision: BTreeMap::new(),
            offline_finish: BTreeMap::new(),
            retry_after: BTreeMap::new(),
            failure_count: BTreeMap::new(),
            blocked_actions: BTreeMap::new(),
            requested: BTreeMap::new(),
            contexts: BTreeMap::new(),
        }
    }
    pub fn configure(
        &mut self,
        archetype: AssetUid,
        goals: Vec<GoalProgram>,
    ) -> Result<(), CognitionError> {
        if goals.iter().any(|g| !g.valid())
            || goals
                .iter()
                .map(|g| g.goal.id)
                .collect::<BTreeSet<_>>()
                .len()
                != goals.len()
        {
            return Err(CognitionError::InvalidPolicy);
        }
        self.programs.insert(archetype, goals);
        self.planner.clear();
        Ok(())
    }
    pub fn configure_logical_graph(
        &mut self,
        archetype: AssetUid,
        graph: BehaviorGraph,
    ) -> Result<(), CognitionError> {
        self.configure_logical_bundle(archetype, graph, BTreeMap::new())
    }

    pub fn configure_logical_bundle(
        &mut self,
        archetype: AssetUid,
        graph: BehaviorGraph,
        dependencies: BTreeMap<String, BehaviorGraph>,
    ) -> Result<(), CognitionError> {
        let plan = PortableActionPlan::compile_bundle(graph, dependencies)
            .map_err(|_| CognitionError::InvalidPolicy)?;
        if self.logical_graphs.get(&archetype).is_some_and(|old| {
            old.graph() != plan.graph() || old.dependencies() != plan.dependencies()
        }) {
            self.logical_contexts
                .retain(|_, (owner, _)| *owner != archetype);
        }
        self.logical_graphs.insert(archetype, plan);
        Ok(())
    }

    pub fn portable_subgraph(
        &self,
        archetype: AssetUid,
        path: &str,
    ) -> Option<std::sync::Arc<graphon_behavior::BgPlan>> {
        self.logical_graphs.get(&archetype)?.subplan(path)
    }

    /// Same timed activation rule for both owners. Pending work resumes at
    /// its own wake tick; stale invocation state never bypasses the rule.
    pub fn portable_ready_at(
        &self,
        agent: &AgentRecord,
        runtime: Option<&BgRuntime>,
        now: SimulationTick,
    ) -> Option<SimulationTick> {
        if !self.logical_graphs.contains_key(&agent.archetype) {
            return None;
        }
        let ticket = self.active_action(agent.id)?;
        if now >= ticket.due || !self.claim_valid(agent, ticket, now) {
            return None;
        }
        let (_, action) = self.ticket_spec(agent, ticket)?;
        if action.online_only {
            return None;
        }
        let intent = agent
            .intent
            .filter(|i| i.action == ticket.action && i.cursor <= action.cost)?;
        let started = ticket.progress_tick?;
        let matching = runtime.filter(|rt| {
            rt.has_continuation() && rt.continuation.work == ticket.invocation_id().to_string()
        });
        let target = if let Some(rt) = matching {
            rt.portable_wake_tick().unwrap_or(now.get())
        } else {
            started
                .get()
                .saturating_add(u64::from(action.cost - intent.cursor))
        };
        let next = runtime
            .and_then(|rt| rt.portable_slice_tick)
            .map_or(target, |last| target.max(last.saturating_add(1)));
        Some(SimulationTick::new(next))
    }

    pub fn matches_logical_graph(&self, archetype: AssetUid, graph: &BehaviorGraph) -> bool {
        self.logical_graphs
            .get(&archetype)
            .is_some_and(|plan| plan.graph() == graph)
    }

    /// The persistent entity owns the context; physical handles never key it.
    pub fn capture_physical_context(
        &mut self,
        id: AgentId,
        archetype: AssetUid,
        graph: &BehaviorGraph,
        runtime: &BgRuntime,
    ) -> Result<bool, PortableActionError> {
        let Some(plan) = self
            .logical_graphs
            .get(&archetype)
            .filter(|p| p.graph() == graph)
        else {
            return Ok(false);
        };
        let save = plan.capture_context(runtime)?;
        let (owner, target) = self
            .logical_contexts
            .entry(id)
            .or_insert_with(|| (archetype, plan.new_runtime()));
        if *owner != archetype {
            *owner = archetype;
            *target = plan.new_runtime();
        }
        plan.restore_context(target, &save)?;
        Ok(true)
    }

    pub fn restore_physical_context(
        &self,
        id: AgentId,
        archetype: AssetUid,
        graph: &BehaviorGraph,
        runtime: &mut BgRuntime,
    ) -> Result<bool, PortableActionError> {
        let Some(plan) = self
            .logical_graphs
            .get(&archetype)
            .filter(|p| p.graph() == graph)
        else {
            return Ok(false);
        };
        let Some((owner, source)) = self.logical_contexts.get(&id) else {
            return Ok(false);
        };
        if *owner != archetype {
            return Err(PortableActionError::InvalidContext);
        }
        let save = plan.capture_context(source)?;
        plan.restore_context(runtime, &save)?;
        Ok(true)
    }

    pub fn logical_context(&self, id: AgentId) -> Option<LogicalGraphContext> {
        let (archetype, runtime) = self.logical_contexts.get(&id)?;
        let plan = self.logical_graphs.get(archetype)?;
        Some(LogicalGraphContext {
            archetype: *archetype,
            runtime: plan
                .capture_context(runtime)
                .expect("validated portable runtime"),
        })
    }

    pub fn forget_logical_context(&mut self, id: AgentId) {
        self.logical_contexts.remove(&id);
    }
    pub fn programs(&self, archetype: AssetUid) -> Option<&[GoalProgram]> {
        self.programs.get(&archetype).map(Vec::as_slice)
    }
    pub fn set_facts(&mut self, agent: AgentId, facts: WorldFacts) {
        self.facts.insert(agent, facts);
        *self.fact_revision.entry(agent).or_default() += 1;
        self.planner.clear();
        self.wake(agent, SimulationTick::ZERO);
    }
    pub fn facts(&self, agent: AgentId) -> Option<&WorldFacts> {
        self.facts.get(&agent)
    }
    pub fn set_context(
        &mut self,
        agent: AgentId,
        context: UtilityContext,
        now: SimulationTick,
    ) -> Result<(), CognitionError> {
        if !context.valid() {
            return Err(CognitionError::InvalidPolicy);
        }
        self.contexts.insert(agent, context);
        self.wake(agent, now);
        Ok(())
    }
    pub fn set_threat(&mut self, agent: AgentId, threat: f32, now: SimulationTick) {
        if threat.is_finite() && (0.0..=1.0).contains(&threat) {
            let context = self.contexts.entry(agent).or_default();
            if context.threat != threat {
                context.threat = threat;
                self.wake(agent, now);
            }
        }
    }
    pub fn request_goal(&mut self, agent: AgentId, goal: AssetUid, now: SimulationTick) {
        self.requested.insert(agent, goal);
        self.wake(agent, now);
    }
    pub fn clear_requested_goal(&mut self, agent: AgentId, now: SimulationTick) {
        if self.requested.remove(&agent).is_some() {
            self.wake(agent, now);
        }
    }
    pub fn wake(&mut self, agent: AgentId, now: SimulationTick) {
        self.next_decision
            .entry(agent)
            .and_modify(|due| *due = (*due).min(now))
            .or_insert(now);
    }
    pub fn seed(&mut self, registry: &AgentRegistry, now: SimulationTick) {
        for agent in registry.records().filter(|r| r.is_alive()) {
            if self.programs.contains_key(&agent.archetype)
                || self.needs.profiles().contains_key(&agent.archetype)
            {
                self.next_decision.entry(agent.id).or_insert(now);
                self.needs.initialize(agent, now);
            }
        }
    }
    pub fn active_action(&self, agent: AgentId) -> Option<&ActionTicket> {
        self.behavior.active(agent)
    }
    pub fn action_spec(&self, agent: &AgentRecord, action: AssetUid) -> Option<&ActionSpec> {
        self.programs
            .get(&agent.archetype)?
            .iter()
            .flat_map(|p| &p.actions)
            .find(|a| a.id == action)
    }
    fn release_claim(&mut self, agent: AgentId) {
        if let Some(lease) = self.terrains.lease(agent) {
            let _ = self.terrains.release(lease);
        }
    }
    fn backoff(&mut self, agent: AgentId, now: SimulationTick) {
        let failures = self.failure_count.entry(agent).or_default();
        *failures = failures.saturating_add(1);
        let delay = 1u64 << (*failures).min(8);
        self.retry_after
            .insert(agent, SimulationTick::new(now.get().saturating_add(delay)));
        self.next_decision
            .insert(agent, SimulationTick::new(now.get().saturating_add(delay)));
    }
    fn ticket_spec<'a>(
        &'a self,
        agent: &AgentRecord,
        ticket: &ActionTicket,
    ) -> Option<(&'a GoalProgram, &'a ActionSpec)> {
        let program = self
            .programs
            .get(&agent.archetype)?
            .iter()
            .find(|p| Some(p.goal.id) == ticket.goal)?;
        let action = program.actions.iter().find(|a| a.id == ticket.action)?;
        Some((program, action))
    }
    fn claim_valid(&self, agent: &AgentRecord, ticket: &ActionTicket, now: SimulationTick) -> bool {
        if let Some(task) = ticket.task {
            if agent.task != Some(task)
                || !self
                    .terrains
                    .lease(agent.id)
                    .is_some_and(|l| l.job == task && self.terrains.lease_valid(l, agent, now))
            {
                return false;
            }
        }
        ticket.claim.is_none_or(|claim| agent.claim == Some(claim))
    }
    /// Graph and logical executor share the persistent invocation.
    pub fn set_progress(
        &mut self,
        registry: &mut AgentRegistry,
        token: ActionToken,
        execution: ActionExecution,
        cursor: u32,
        now: SimulationTick,
    ) -> Result<(), CognitionError> {
        if !self.behavior.accepts(token, execution, now) {
            return Err(CognitionError::Stale);
        }
        let record = registry
            .get(token.agent)
            .filter(|r| r.is_alive())
            .ok_or(CognitionError::MissingAgent)?;
        let ticket = self
            .behavior
            .active(token.agent)
            .ok_or(CognitionError::Stale)?;
        let (_, action) = self
            .ticket_spec(record, ticket)
            .ok_or(CognitionError::NoAction)?;
        let intent = record
            .intent
            .filter(|i| i.action == ticket.action)
            .ok_or(CognitionError::Stale)?;
        if cursor < intent.cursor || cursor > action.cost {
            return Err(CognitionError::Stale);
        }
        if !self.claim_valid(record, ticket, now) {
            return Err(CognitionError::Stale);
        }
        if cursor != intent.cursor {
            registry.set_intent(
                token.agent,
                record.revision,
                Some(AgentIntent { cursor, ..intent }),
            )?;
        }
        self.behavior.mark_progress(token, now)?;
        Ok(())
    }
    /// Time-based implementation for a portable action graph. Physical graphs
    /// with real movement/animation may instead report explicit cursor/success.
    pub fn advance_timed_online(
        &mut self,
        registry: &mut AgentRegistry,
        token: ActionToken,
        now: SimulationTick,
    ) -> Result<(), CognitionError> {
        self.advance_timed(registry, token, ActionExecution::Online, now)
    }
    fn advance_timed(
        &mut self,
        registry: &mut AgentRegistry,
        token: ActionToken,
        mode: ActionExecution,
        now: SimulationTick,
    ) -> Result<(), CognitionError> {
        self.advance_timed_pose(registry, token, mode, now, None)
    }
    pub fn advance_timed_pose(
        &mut self,
        registry: &mut AgentRegistry,
        token: ActionToken,
        mode: ActionExecution,
        now: SimulationTick,
        pose: Option<graphon_behavior::runtime::BgPoseChange>,
    ) -> Result<(), CognitionError> {
        if !self.behavior.accepts(token, mode, now) {
            return Err(CognitionError::Stale);
        }
        let ticket = self
            .active_action(token.agent)
            .cloned()
            .ok_or(CognitionError::Stale)?;
        let record = registry
            .get(token.agent)
            .filter(|r| r.is_alive())
            .ok_or(CognitionError::MissingAgent)?;
        let (_, action) = self
            .ticket_spec(record, &ticket)
            .ok_or(CognitionError::NoAction)?;
        if action.online_only {
            return Err(ActionBridgeError::OnlineRequired.into());
        }
        let intent = record
            .intent
            .filter(|i| i.action == ticket.action)
            .ok_or(CognitionError::Stale)?;
        let elapsed = ticket.progress_tick.map_or_else(
            || {
                if mode == ActionExecution::Offline
                    && self
                        .offline_finish
                        .get(&token.agent)
                        .is_some_and(|t| *t <= now)
                {
                    u64::from(action.cost)
                } else {
                    0
                }
            },
            |t| now.get().saturating_sub(t.get()),
        );
        let cursor = intent
            .cursor
            .saturating_add(elapsed.min(u64::from(u32::MAX)) as u32)
            .min(action.cost);
        let cost = action.cost;
        if pose.is_some_and(|p| !p.valid() || p.base != record.position || cursor != cost) {
            return Err(CognitionError::Stale);
        }
        if cursor == cost {
            return self.complete_at(registry, token, mode, now, pose.map(|p| p.position));
        }
        self.set_progress(registry, token, mode, cursor, now)?;
        if mode == ActionExecution::Offline {
            let finish = SimulationTick::new(now.get().saturating_add(u64::from(cost - cursor)));
            self.offline_finish.insert(token.agent, finish);
            self.next_decision
                .insert(token.agent, finish.min(ticket.due));
        }
        Ok(())
    }
    pub fn complete(
        &mut self,
        registry: &mut AgentRegistry,
        token: ActionToken,
        execution: ActionExecution,
        now: SimulationTick,
    ) -> Result<(), CognitionError> {
        self.complete_at(registry, token, execution, now, None)
    }
    fn complete_at(
        &mut self,
        registry: &mut AgentRegistry,
        token: ActionToken,
        execution: ActionExecution,
        now: SimulationTick,
        position: Option<[f32; 3]>,
    ) -> Result<(), CognitionError> {
        if !self.behavior.accepts(token, execution, now) {
            return Err(CognitionError::Stale);
        }
        let ticket = self
            .behavior
            .active(token.agent)
            .cloned()
            .ok_or(CognitionError::Stale)?;
        let agent = registry
            .get(token.agent)
            .filter(|r| r.is_alive())
            .ok_or(CognitionError::MissingAgent)?;
        let (program, action) = self
            .ticket_spec(agent, &ticket)
            .ok_or(CognitionError::NoAction)?;
        if execution == ActionExecution::Offline && action.online_only {
            return Err(ActionBridgeError::OnlineRequired.into());
        }
        if !self.claim_valid(agent, &ticket, now) {
            return Err(CognitionError::Stale);
        }
        let facts = self.facts.get(&token.agent).cloned().unwrap_or_default();
        if !action.applicable(&facts) {
            return Err(CognitionError::Stale);
        }
        let result = action.result(&facts);
        let relief = program.relief.get(&ticket.action).cloned();
        let revision = self
            .fact_revision
            .get(&token.agent)
            .copied()
            .unwrap_or_default()
            .checked_add(1)
            .ok_or(CognitionError::InvalidPolicy)?;
        registry.finish_intent_at(
            token.agent,
            agent.revision,
            ticket.action,
            ticket.task,
            position,
        )?;
        self.behavior
            .complete(token, now)
            .expect("prevalidated action completion");
        self.facts.insert(token.agent, result);
        self.fact_revision.insert(token.agent, revision);
        if let Some(relief) = relief {
            for (need, amount) in relief {
                let _ = self.needs.apply_relief(token.agent, need, amount);
            }
        }
        self.release_claim(token.agent);
        self.offline_finish.remove(&token.agent);
        self.failure_count.remove(&token.agent);
        self.retry_after.remove(&token.agent);
        self.blocked_actions.remove(&token.agent);
        self.wake(token.agent, now);
        Ok(())
    }
    pub fn fail(
        &mut self,
        token: ActionToken,
        reason: ActionFailure,
        now: SimulationTick,
    ) -> Result<(), CognitionError> {
        let action = self
            .behavior
            .ticket(token.agent)
            .filter(|ticket| ticket.token == token)
            .map(|ticket| ticket.action)
            .ok_or(CognitionError::Stale)?;
        self.behavior.fail(token, reason)?;
        if !matches!(reason, ActionFailure::Interrupted) {
            self.blocked_actions
                .entry(token.agent)
                .or_default()
                .insert(action, SimulationTick::new(now.get().saturating_add(32)));
        }
        self.planner.clear();
        self.release_claim(token.agent);
        self.offline_finish.remove(&token.agent);
        self.backoff(token.agent, now);
        Ok(())
    }
    pub fn cancel(&mut self, agent: AgentId, now: SimulationTick) {
        self.behavior.cancel(agent);
        self.release_claim(agent);
        self.offline_finish.remove(&agent);
        self.wake(agent, now);
    }
    pub fn cancel_with_registry(
        &mut self,
        registry: &mut AgentRegistry,
        agent: AgentId,
        now: SimulationTick,
    ) {
        if let Some(ticket) = self.active_action(agent).cloned() {
            if let Some(r) = registry
                .get(agent)
                .filter(|r| r.is_alive() && r.intent.is_some_and(|i| i.action == ticket.action))
            {
                let _ = registry.finish_intent(agent, r.revision, ticket.action, ticket.task);
            }
        }
        self.cancel(agent, now);
        if !registry.get(agent).is_some_and(|r| r.is_alive()) {
            self.forget_logical_context(agent);
        }
    }
    pub fn fail_with_registry(
        &mut self,
        registry: &mut AgentRegistry,
        token: ActionToken,
        execution: ActionExecution,
        reason: ActionFailure,
        now: SimulationTick,
    ) -> Result<(), CognitionError> {
        let ticket = self
            .active_action(token.agent)
            .filter(|t| t.token == token && t.execution == execution)
            .cloned()
            .ok_or(CognitionError::Stale)?;
        if let Some(r) = registry
            .get(token.agent)
            .filter(|r| r.is_alive() && r.intent.is_some_and(|i| i.action == ticket.action))
        {
            registry.finish_intent(token.agent, r.revision, ticket.action, ticket.task)?;
        }
        self.fail(token, reason, now)
    }
    pub fn on_materialized(&mut self, agent: AgentId, _now: SimulationTick) {
        self.behavior.materialized(agent);
    }
    pub fn on_dematerialized(&mut self, agent: AgentId, _now: SimulationTick) {
        self.behavior.dematerialized(agent);
    }
    /// Mode transfer preserves the invocation and progress, but rotates the execution
    /// token. An online-only action is interrupted, never simulated as a success.
    pub fn reconcile_execution(
        &mut self,
        registry: &mut AgentRegistry,
        id: AgentId,
        mode: ActionExecution,
        now: SimulationTick,
        force: bool,
    ) {
        let Some(ticket) = self.active_action(id).cloned() else {
            return;
        };
        if ticket.execution == mode && !force {
            return;
        }
        let Some(agent) = registry.get(id).cloned().filter(|r| r.is_alive()) else {
            self.cancel(id, now);
            return;
        };
        let Some((_, action)) = self.ticket_spec(&agent, &ticket) else {
            self.cancel_with_registry(registry, id, now);
            return;
        };
        let cost = action.cost;
        if now >= ticket.due
            || !self.claim_valid(&agent, &ticket, now)
            || (mode == ActionExecution::Offline && action.online_only)
        {
            self.cancel_with_registry(registry, id, now);
            return;
        }
        let Some(intent) = agent
            .intent
            .filter(|i| i.action == ticket.action && i.cursor <= cost)
        else {
            self.cancel_with_registry(registry, id, now);
            return;
        };
        let cursor = if ticket.execution == ActionExecution::Offline {
            self.offline_finish
                .get(&id)
                .map_or(intent.cursor, |finish| {
                    cost.saturating_sub(
                        finish.get().saturating_sub(now.get()).min(u64::from(cost)) as u32
                    )
                    .max(intent.cursor)
                })
        } else if self.logical_graphs.contains_key(&agent.archetype) {
            // A timed portable action accrues the same progress online as
            // offline even if its completion graph has not run yet.
            let elapsed = ticket
                .progress_tick
                .map_or(0, |t| now.get().saturating_sub(t.get()));
            intent
                .cursor
                .saturating_add(elapsed.min(u64::from(u32::MAX)) as u32)
                .min(cost)
        } else {
            intent.cursor
        };
        if self
            .set_progress(registry, ticket.token, ticket.execution, cursor, now)
            .is_err()
        {
            self.cancel_with_registry(registry, id, now);
            return;
        }
        let Ok(token) = self.behavior.handoff(id, mode, now, force) else {
            self.cancel_with_registry(registry, id, now);
            return;
        };
        self.offline_finish.remove(&id);
        if mode == ActionExecution::Offline {
            let _ = self.behavior.start(token, now);
            let finish = SimulationTick::new(now.get().saturating_add(u64::from(cost - cursor)));
            self.offline_finish.insert(id, finish);
            let wake = registry
                .get(id)
                .and_then(|record| {
                    self.portable_ready_at(
                        record,
                        self.logical_contexts.get(&id).map(|(_, rt)| rt),
                        now,
                    )
                })
                .unwrap_or(finish)
                .max(SimulationTick::new(now.get().saturating_add(1)));
            self.next_decision.insert(id, wake.min(ticket.due));
        } else {
            self.next_decision.insert(id, ticket.due);
        }
    }
    /// Lease ownership is a consistency invariant, not budgeted AI work.
    /// Retire the action with ClaimLost even when it is sleeping or locked.
    pub(crate) fn reconcile_terrain_leases(
        &mut self,
        registry: &mut AgentRegistry,
        now: SimulationTick,
    ) {
        for lease in self.terrains.reap_invalid(now, registry) {
            let id = lease.agent;
            if !registry.get(id).is_some_and(|r| r.is_alive()) {
                self.clear(id);
                continue;
            }
            if let Some(ticket) = self
                .active_action(id)
                .cloned()
                .filter(|t| t.task == Some(lease.job))
            {
                if self
                    .fail_with_registry(
                        registry,
                        ticket.token,
                        ticket.execution,
                        ActionFailure::ClaimLost,
                        now,
                    )
                    .is_err()
                {
                    self.cancel_with_registry(registry, id, now);
                }
            } else {
                self.wake(id, now);
            }
        }
    }
    pub fn tick(
        &mut self,
        now: SimulationTick,
        tick_micros: u64,
        registry: &mut AgentRegistry,
        max_work: usize,
    ) {
        self.tick_filtered(
            now,
            tick_micros,
            registry,
            max_work,
            |_| false,
            |_, _, _| true,
        )
    }
    /// Quest schedule locks suspend autonomous decisions without deleting
    /// persistent state or consuming a pending action completion.
    pub fn tick_filtered(
        &mut self,
        now: SimulationTick,
        tick_micros: u64,
        registry: &mut AgentRegistry,
        max_work: usize,
        locked: impl FnMut(AgentId) -> bool,
        claim_allowed: impl FnMut(AgentId, TerrainId, TaskId) -> bool,
    ) {
        self.tick_with_lod(
            now,
            tick_micros,
            registry,
            max_work,
            locked,
            claim_allowed,
            |_| None,
        )
    }
    pub fn tick_with_lod(
        &mut self,
        now: SimulationTick,
        tick_micros: u64,
        registry: &mut AgentRegistry,
        max_work: usize,
        mut locked: impl FnMut(AgentId) -> bool,
        mut claim_allowed: impl FnMut(AgentId, TerrainId, TaskId) -> bool,
        lod_for: impl FnMut(AgentId) -> Option<AiLod>,
    ) {
        self.tick_with_lod_and_pose(
            now,
            tick_micros,
            registry,
            max_work,
            locked,
            claim_allowed,
            lod_for,
            |_| true,
        )
    }
    pub fn tick_with_lod_and_pose(
        &mut self,
        now: SimulationTick,
        tick_micros: u64,
        registry: &mut AgentRegistry,
        max_work: usize,
        mut locked: impl FnMut(AgentId) -> bool,
        mut claim_allowed: impl FnMut(AgentId, TerrainId, TaskId) -> bool,
        mut lod_for: impl FnMut(AgentId) -> Option<AiLod>,
        mut pose_allowed: impl FnMut(AgentId) -> bool,
    ) {
        self.reconcile_terrain_leases(registry, now);
        if max_work == 0 {
            return;
        }
        // Bounded logical work: advance needs analytically since the last
        // evaluated tick, so distant NPCs do not depend on frame rate.
        // Keep only the earliest max_work deadlines. A 100k-agent world
        // must not allocate/sort the entire ready set on every tick.
        let mut heap = std::collections::BinaryHeap::<(SimulationTick, AgentId)>::new();
        for (&id, &due) in &self.next_decision {
            if due > now {
                continue;
            }
            let rank = (due, id);
            if heap.len() < max_work {
                heap.push(rank);
            } else if heap.peek().is_some_and(|worst| rank < *worst) {
                heap.pop();
                heap.push(rank);
            }
        }
        let mut due = heap.into_vec();
        due.sort_unstable();
        for (_, id) in due {
            self.next_decision.remove(&id);
            if locked(id) {
                self.next_decision
                    .insert(id, SimulationTick::new(now.get().saturating_add(1)));
                continue;
            }
            let Some(agent) = registry.get(id).cloned().filter(|r| r.is_alive()) else {
                self.clear(id);
                continue;
            };
            let lod = lod_for(id);
            let mode = ActionExecution::from_lod(
                agent.life() == LifeState::Active,
                lod.unwrap_or(AiLod::Full),
            );
            let cadence = lod.map_or(10, |l| {
                agent.simulation_profile.interval_ticks(l, tick_micros)
            });
            self.reconcile_execution(registry, id, mode, now, false);
            let Some(agent) = registry.get(id).cloned().filter(|r| r.is_alive()) else {
                self.clear(id);
                continue;
            };
            let _ = self.needs.advance(&agent, now, tick_micros);
            if let Some(ticket) = self.active_action(id).cloned() {
                let portable = self.logical_graphs.contains_key(&agent.archetype);
                let ready = self.portable_ready_at(
                    &agent,
                    self.logical_contexts.get(&id).map(|(_, rt)| rt),
                    now,
                );
                if ticket.due <= now {
                    let _ = self.fail_with_registry(
                        registry,
                        ticket.token,
                        ticket.execution,
                        ActionFailure::Timeout,
                        now,
                    );
                } else if !self.claim_valid(&agent, &ticket, now) {
                    let _ = self.fail_with_registry(
                        registry,
                        ticket.token,
                        ticket.execution,
                        ActionFailure::ClaimLost,
                        now,
                    );
                } else if ticket.execution == ActionExecution::Offline
                    && (if portable {
                        ready.is_some_and(|t| t <= now)
                    } else {
                        self.offline_finish.get(&id).is_some_and(|t| *t <= now)
                    })
                {
                    let graph_result = self.logical_graphs.get(&agent.archetype).map_or(
                        Ok((PortableActionOutcome::Advanced, None)),
                        |plan| {
                            let (owner, runtime) = self
                                .logical_contexts
                                .entry(id)
                                .or_insert_with(|| (agent.archetype, plan.new_runtime()));
                            if *owner != agent.archetype {
                                *owner = agent.archetype;
                                *runtime = plan.new_runtime();
                            }
                            plan.advance_world_at(
                                runtime,
                                id.get(),
                                &ticket.action.get().to_string(),
                                &ticket.token.generation.to_string(),
                                &ticket.goal.map(|g| g.get().to_string()).unwrap_or_default(),
                                &ticket.invocation_id().to_string(),
                                &agent
                                    .intent
                                    .map(|i| i.cursor.to_string())
                                    .unwrap_or_default(),
                                &format!("{:?}", lod.unwrap_or(AiLod::Abstract)),
                                now.get(),
                                tick_micros,
                                agent.position,
                            )
                        },
                    );
                    match graph_result {
                        Err(_) => {
                            let _ = self.fail_with_registry(
                                registry,
                                ticket.token,
                                ActionExecution::Offline,
                                ActionFailure::Backend,
                                now,
                            );
                        }
                        Ok((PortableActionOutcome::Pending, _)) => {
                            let next = now.get().saturating_add(1);
                            let wake = self
                                .logical_contexts
                                .get(&id)
                                .and_then(|(_, rt)| rt.portable_wake_tick())
                                .unwrap_or(next)
                                .max(next);
                            self.next_decision
                                .insert(id, SimulationTick::new(wake).min(ticket.due));
                        }
                        Ok((PortableActionOutcome::Advanced, pose)) => {
                            if (pose.is_some() && !pose_allowed(id))
                                || self
                                    .advance_timed_pose(
                                        registry,
                                        ticket.token,
                                        ActionExecution::Offline,
                                        now,
                                        pose,
                                    )
                                    .is_err()
                            {
                                let _ = self.fail_with_registry(
                                    registry,
                                    ticket.token,
                                    ActionExecution::Offline,
                                    ActionFailure::Preconditions,
                                    now,
                                );
                            }
                        }
                    }
                } else {
                    let wake = if ticket.execution == ActionExecution::Offline && portable {
                        ready
                    } else {
                        self.offline_finish.get(&id).copied()
                    };
                    self.next_decision
                        .insert(id, wake.unwrap_or(ticket.due).min(ticket.due));
                }
                continue;
            }
            if self.retry_after.get(&id).is_some_and(|until| *until > now) {
                self.next_decision.insert(id, self.retry_after[&id]);
                continue;
            }
            let Some(programs) = self.programs.get(&agent.archetype).cloned() else {
                self.next_decision
                    .insert(id, SimulationTick::new(now.get().saturating_add(cadence)));
                continue;
            };
            let context = self.contexts.get(&id).cloned().unwrap_or_default();
            let requested = self.requested.get(&id).copied();
            let previous = self.selector.current(id).map(|g| g.id);
            let defs: Vec<_> = programs.iter().map(|p| p.goal.clone()).collect();
            let chosen =
                self.selector
                    .evaluate(id, now, &defs, self.needs.state(id), &context, |goal| {
                        requested.is_none_or(|wanted| wanted == goal)
                    });
            if previous != chosen {
                self.cancel_with_registry(registry, id, now);
            }
            let Some(goal) = chosen else {
                self.next_decision
                    .insert(id, SimulationTick::new(now.get().saturating_add(cadence)));
                continue;
            };
            let Some(program) = programs.iter().find(|p| p.goal.id == goal) else {
                continue;
            };
            let facts = self.facts.get(&id).cloned().unwrap_or_default();
            let revision = self.fact_revision.get(&id).copied().unwrap_or_default();
            let actions: Vec<_> = program
                .actions
                .iter()
                .filter(|action| {
                    if mode == ActionExecution::Offline && action.online_only {
                        return false;
                    }
                    if self
                        .blocked_actions
                        .get(&id)
                        .and_then(|b| b.get(&action.id))
                        .is_some_and(|until| *until > now)
                    {
                        return false;
                    }
                    if action.needs_claim
                        && !self
                            .terrains
                            .offers(&agent, now, context.threat)
                            .iter()
                            .any(|(terrain, job, _)| {
                                self.terrains.get(*terrain).is_some_and(|t| {
                                    t.jobs.iter().any(|j| j.id == *job && j.action == action.id)
                                })
                            })
                    {
                        return false;
                    }
                    true
                })
                .cloned()
                .collect();
            let result = self.planner.plan(
                goal,
                revision,
                &facts,
                &program.desired,
                &actions,
                PlannerLimits::default(),
            );
            let Some(action_id) = result.next() else {
                self.next_decision
                    .insert(id, SimulationTick::new(now.get().saturating_add(cadence)));
                continue;
            };
            let Some(action) = actions.iter().find(|a| a.id == action_id) else {
                continue;
            };
            let execution = mode;
            if execution == ActionExecution::Offline && action.online_only {
                self.next_decision
                    .insert(id, SimulationTick::new(now.get().saturating_add(cadence)));
                continue;
            }
            let mut claim = None;
            if action.needs_claim {
                for (terrain, job, _) in self.terrains.offers(&agent, now, context.threat) {
                    if !claim_allowed(id, terrain, job) {
                        continue;
                    }
                    if self.terrains.get(terrain).is_some_and(|t| {
                        t.jobs.iter().any(|j| j.id == job && j.action == action_id)
                    }) {
                        if let Ok(lease) = self.terrains.claim(
                            &agent,
                            terrain,
                            job,
                            now,
                            (action.cost as u64).saturating_mul(4).max(10),
                            context.threat,
                        ) {
                            claim = Some(lease);
                            break;
                        }
                    }
                }
                if claim.is_none() {
                    self.backoff(id, now);
                    continue;
                }
            }
            let time = action.cost.max(1) as u64;
            let timeout = time.saturating_mul(4).max(10);
            let token = match self.behavior.request(
                id,
                action_id,
                Some(goal),
                claim.map(|l| l.job),
                None,
                execution,
                now,
                timeout,
            ) {
                Ok(token) => token,
                Err(_) => {
                    self.release_claim(id);
                    self.backoff(id, now);
                    continue;
                }
            };
            if registry
                .begin_intent(
                    id,
                    agent.revision,
                    AgentIntent {
                        action: action_id,
                        cursor: 0,
                    },
                    claim.map(|l| l.job),
                )
                .is_err()
            {
                self.cancel_with_registry(registry, id, now);
                self.backoff(id, now);
                continue;
            }
            if execution == ActionExecution::Offline {
                let _ = self.behavior.start(token, now);
                self.offline_finish
                    .insert(id, SimulationTick::new(now.get().saturating_add(time)));
                self.next_decision
                    .insert(id, SimulationTick::new(now.get().saturating_add(time)));
            } else {
                self.next_decision
                    .insert(id, SimulationTick::new(now.get().saturating_add(timeout)));
            }
        }
    }
    fn clear(&mut self, agent: AgentId) {
        self.cancel(agent, SimulationTick::ZERO);
        self.forget_logical_context(agent);
        self.next_decision.remove(&agent);
        self.requested.remove(&agent);
        self.contexts.remove(&agent);
        self.facts.remove(&agent);
        self.fact_revision.remove(&agent);
        self.failure_count.remove(&agent);
        self.retry_after.remove(&agent);
        self.blocked_actions.remove(&agent);
        self.selector.clear(agent);
    }
    pub fn checkpoint(&self) -> CognitionCheckpoint {
        CognitionCheckpoint {
            terrain: Some(self.terrains.checkpoint()),
            needs: self.needs.checkpoint(),
            utility: self.selector.checkpoint(),
            knowledge: self.knowledge.checkpoint(),
            behavior: self.behavior.checkpoint(),
            programs: self.programs.clone(),
            logical_graphs: self
                .logical_graphs
                .iter()
                .map(|(id, plan)| (*id, plan.graph().clone()))
                .collect(),
            logical_dependencies: self
                .logical_graphs
                .iter()
                .filter(|(_, p)| !p.dependencies().is_empty())
                .map(|(id, p)| (*id, p.dependencies().clone()))
                .collect(),
            logical_contexts: self
                .logical_contexts
                .keys()
                .map(|&id| (id, self.logical_context(id).expect("owned portable plan")))
                .collect(),
            facts: self.facts.clone(),
            contexts: self.contexts.clone(),
            fact_revision: self.fact_revision.clone(),
            next_decision: self.next_decision.clone(),
            offline_finish: self.offline_finish.clone(),
            retry_after: self.retry_after.clone(),
            failure_count: self.failure_count.clone(),
            requested: self.requested.clone(),
            blocked_actions: self.blocked_actions.clone(),
        }
    }
    pub fn restore(
        saved: CognitionCheckpoint,
        registry: &AgentRegistry,
        now: SimulationTick,
        day_ticks: u64,
    ) -> Result<Self, CognitionError> {
        let mut system = Self::new(day_ticks);
        for (archetype, programs) in saved.programs {
            system.configure(archetype, programs)?;
        }
        let mut dependencies = saved.logical_dependencies;
        for (archetype, graph) in saved.logical_graphs {
            system.configure_logical_bundle(
                archetype,
                graph,
                dependencies.remove(&archetype).unwrap_or_default(),
            )?;
        }
        if !dependencies.is_empty() {
            return Err(CognitionError::InvalidPolicy);
        }
        for (id, context) in saved.logical_contexts {
            let agent = registry
                .get(id)
                .filter(|r| r.is_alive())
                .ok_or(CognitionError::MissingAgent)?;
            if agent.archetype != context.archetype {
                return Err(CognitionError::InvalidPolicy);
            }
            let plan = system
                .logical_graphs
                .get(&context.archetype)
                .ok_or(CognitionError::InvalidPolicy)?;
            let mut runtime = plan.new_runtime();
            plan.restore_context(&mut runtime, &context.runtime)
                .map_err(|_| CognitionError::InvalidPolicy)?;
            system
                .logical_contexts
                .insert(id, (context.archetype, runtime));
        }
        system.terrains = match saved.terrain {
            Some(data) => TerrainSystem::restore(data, |id| registry.get(id).cloned(), now)?,
            None => TerrainSystem::new(day_ticks).map_err(CognitionError::Terrain)?,
        };
        system.needs = NeedsSystem::restore(saved.needs, now, |id| registry.get(id).cloned())?;
        system.selector =
            UtilitySelector::restore(saved.utility, now).ok_or(CognitionError::InvalidPolicy)?;
        system.knowledge = KnowledgeSystem::restore(saved.knowledge, now, |id| {
            registry.get(id).is_some_and(|r| r.is_alive())
        })
        .ok_or(CognitionError::InvalidPolicy)?;
        system.behavior =
            BehaviorBridge::restore(saved.behavior, now).ok_or(CognitionError::InvalidPolicy)?;
        let valid = |id: &AgentId| registry.get(*id).is_some_and(|r| r.is_alive());
        if saved
            .facts
            .keys()
            .chain(saved.contexts.keys())
            .chain(saved.fact_revision.keys())
            .chain(saved.next_decision.keys())
            .chain(saved.offline_finish.keys())
            .chain(saved.requested.keys())
            .any(|id| !valid(id))
        {
            return Err(CognitionError::MissingAgent);
        }
        if saved.contexts.values().any(|context| !context.valid()) {
            return Err(CognitionError::InvalidPolicy);
        }
        system.facts = saved.facts;
        system.contexts = saved.contexts;
        system.fact_revision = saved.fact_revision;
        system.next_decision = saved.next_decision;
        system.offline_finish = saved.offline_finish;
        system.retry_after = saved.retry_after;
        system.failure_count = saved.failure_count;
        system.requested = saved.requested;
        system.blocked_actions = saved.blocked_actions;
        for t in system.behavior.checkpoint().tickets {
            let r = registry
                .get(t.token.agent)
                .filter(|r| r.is_alive())
                .ok_or(CognitionError::MissingAgent)?;
            let (_, spec) = system
                .ticket_spec(r, &t)
                .ok_or(CognitionError::InvalidPolicy)?;
            if r.intent
                .is_none_or(|i| i.action != t.action || i.cursor > spec.cost)
                || (t.execution == ActionExecution::Offline
                    && (spec.online_only || !system.offline_finish.contains_key(&r.id)))
                || (t.execution == ActionExecution::Online
                    && (r.life() != LifeState::Active || system.offline_finish.contains_key(&r.id)))
            {
                return Err(CognitionError::InvalidPolicy);
            }
        }
        if system.offline_finish.keys().any(|id| {
            !system
                .behavior
                .active(*id)
                .is_some_and(|t| t.execution == ActionExecution::Offline)
        }) {
            return Err(CognitionError::InvalidPolicy);
        }
        Ok(system)
    }
}
