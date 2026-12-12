//! Domain snapshot adapter for the common simulation trace.
use crate::{
    AgentId, AiLod, AssetUid, FactionId, LivingWorld, RegionId, SimulationTick, TerritoryRecord,
};
pub use graphon_simulation::{DebugStage, DebuggerCheckpoint, TimingQuantiles, TraceRecord};
use std::ops::{Deref, DerefMut};

#[derive(Clone, Debug, PartialEq)]
pub struct AgentDebugSnapshot {
    pub id: AgentId,
    pub region: RegionId,
    pub faction: Option<FactionId>,
    pub lod: AiLod,
    pub position: [f32; 3],
    pub health: f32,
    pub revision: u64,
    pub goal: Option<AssetUid>,
    pub action: Option<AssetUid>,
    pub utility: Vec<crate::ScoreDetail>,
    pub knowledge: Vec<crate::KnownTarget>,
    pub task: Option<crate::TaskId>,
    pub claim: Option<crate::ClaimKey>,
    pub threat: f32,
    pub travel: Option<crate::OfflineTravel>,
}
#[derive(Clone, Debug, PartialEq)]
pub struct WorldDebugSnapshot {
    pub tick: SimulationTick,
    pub agents: Vec<AgentDebugSnapshot>,
    pub territories: Vec<TerritoryRecord>,
    pub faction_scores: Vec<(FactionId, FactionId, i32)>,
    pub markets: Vec<crate::Market>,
    pub event_history: Vec<crate::WorldEvent>,
    pub total_agents: usize,
    pub active_agents: usize,
    pub pending_ticks: u64,
    pub jobs_due: usize,
    pub estimated_agent_bytes: usize,
}
#[derive(Default)]
pub struct SimulationDebugger(graphon_simulation::SimulationTrace);
impl Deref for SimulationDebugger {
    type Target = graphon_simulation::SimulationTrace;
    fn deref(&self) -> &Self::Target {
        &self.0
    }
}
impl DerefMut for SimulationDebugger {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.0
    }
}
impl SimulationDebugger {
    pub fn new(capacity: usize, sample_limit: usize) -> Self {
        Self(graphon_simulation::SimulationTrace::new(
            capacity,
            sample_limit,
        ))
    }
    pub fn agent_snapshot(&self, world: &LivingWorld, id: AgentId) -> Option<AgentDebugSnapshot> {
        let r = world
            .runtime()
            .registry()
            .get(id)
            .filter(|r| r.is_alive())?;
        let tick = world.runtime().clock().tick();
        Some(AgentDebugSnapshot {
            id: r.id,
            region: r.region,
            faction: r.faction,
            lod: world.lod.current(r.id),
            position: r.position,
            health: r.health,
            revision: r.revision,
            goal: world.cognition.selector.current(r.id).map(|g| g.id),
            action: world.cognition.active_action(r.id).map(|t| t.action),
            utility: world.cognition.selector.diagnostics(r.id).to_vec(),
            knowledge: world.cognition.knowledge.all(r.id, tick, 600),
            task: r.task,
            claim: r.claim,
            threat: world.strategic.hazards.get(&r.region).map_or(0.0, |h| h.0),
            travel: world.travel(r.id).cloned(),
        })
    }
    pub fn snapshot(
        &self,
        world: &LivingWorld,
        region: Option<RegionId>,
        max_agents: usize,
    ) -> WorldDebugSnapshot {
        let tick = world.runtime().clock().tick();
        let registry = world.runtime().registry();
        let agents = registry
            .records()
            .filter(|r| r.is_alive() && region.is_none_or(|id| r.region == id))
            .take(max_agents)
            .filter_map(|r| self.agent_snapshot(world, r.id))
            .collect();
        let factions: Vec<_> = world.strategic.factions.policies().map(|p| p.id).collect();
        let mut faction_scores = Vec::new();
        for (i, &a) in factions.iter().enumerate() {
            for &b in factions.iter().skip(i + 1) {
                faction_scores.push((a, b, world.strategic.factions.standing(a, b)));
            }
        }
        let total_agents = registry.records().filter(|r| r.is_alive()).count();
        let active_agents = registry
            .records()
            .filter(|r| r.life() == crate::LifeState::Active)
            .count();
        WorldDebugSnapshot {
            tick,
            agents,
            territories: world.strategic.territories.regions().cloned().collect(),
            faction_scores,
            markets: world.strategic.economy.markets().cloned().collect(),
            event_history: world.strategic.events.history().cloned().collect(),
            total_agents,
            active_agents,
            pending_ticks: world.runtime().metrics().pending_ticks,
            jobs_due: world.runtime().scheduler().due_count(tick),
            estimated_agent_bytes: std::mem::size_of::<crate::AgentRecord>(),
        }
    }
}
