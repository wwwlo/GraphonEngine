//! Subjective agent memory: observation does not reveal authoritative World state.
use crate::{deterministic_random, AgentId, RegionId, SimulationTick};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum EvidenceSource {
    Sight,
    Hearing,
    Message(AgentId),
    Squad(AgentId),
    Rumor,
    WorldEvent,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct KnownTarget {
    pub target: AgentId,
    pub region: RegionId,
    pub last_position: [f32; 3],
    pub observed: SimulationTick,
    pub confidence: f32,
    pub source: EvidenceSource,
}
impl KnownTarget {
    pub fn valid(&self) -> bool {
        self.last_position.iter().all(|p| p.is_finite())
            && self.confidence.is_finite()
            && (0.0..=1.0).contains(&self.confidence)
    }
}
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct KnowledgeCheckpoint {
    pub memories: BTreeMap<AgentId, BTreeMap<AgentId, KnownTarget>>,
}
#[derive(Clone, Debug, Default)]
pub struct KnowledgeSystem {
    memories: BTreeMap<AgentId, BTreeMap<AgentId, KnownTarget>>,
}
impl KnowledgeSystem {
    pub fn observe(&mut self, observer: AgentId, fact: KnownTarget) -> bool {
        if observer == fact.target || !fact.valid() {
            return false;
        }
        let entry = self.memories.entry(observer).or_default();
        let replace = entry.get(&fact.target).is_none_or(|old| {
            fact.observed > old.observed
                || fact.observed == old.observed && fact.confidence > old.confidence
        });
        if replace {
            entry.insert(fact.target, fact);
        }
        replace
    }
    pub fn remembered(
        &self,
        observer: AgentId,
        target: AgentId,
        now: SimulationTick,
        half_life_ticks: u64,
    ) -> Option<KnownTarget> {
        let mut fact = self.memories.get(&observer)?.get(&target)?.clone();
        if fact.observed > now {
            return None;
        }
        let elapsed = now.get() - fact.observed.get();
        fact.confidence *= if half_life_ticks == 0 {
            if elapsed == 0 {
                1.0
            } else {
                0.0
            }
        } else {
            2.0f32.powf(-(elapsed as f32) / (half_life_ticks as f32))
        };
        (fact.confidence >= 0.001).then_some(fact)
    }
    pub fn all(
        &self,
        observer: AgentId,
        now: SimulationTick,
        half_life_ticks: u64,
    ) -> Vec<KnownTarget> {
        self.memories.get(&observer).map_or_else(Vec::new, |m| {
            m.keys()
                .filter_map(|id| self.remembered(observer, *id, now, half_life_ticks))
                .collect()
        })
    }
    pub fn share(
        &mut self,
        from: AgentId,
        to: AgentId,
        target: AgentId,
        now: SimulationTick,
        half_life_ticks: u64,
        attenuation: f32,
        source: EvidenceSource,
    ) -> bool {
        if from == to || !attenuation.is_finite() || !(0.0..=1.0).contains(&attenuation) {
            return false;
        }
        let Some(mut remembered) = self.remembered(from, target, now, half_life_ticks) else {
            return false;
        };
        remembered.observed = now;
        remembered.confidence *= attenuation;
        remembered.source = source;
        self.observe(to, remembered)
    }
    /// Offline encounters require explicit co-location, event visibility and
    /// seeded chance; NPCs never read an arbitrary hidden target's record.
    pub fn witnessed_event(
        &mut self,
        observer: AgentId,
        fact: KnownTarget,
        probability: f32,
        seed: u64,
    ) -> bool {
        if !probability.is_finite() || !(0.0..=1.0).contains(&probability) {
            return false;
        }
        let draw = deterministic_random(seed, observer, fact.observed, 11, fact.target.get());
        let value = (draw as f64) / (u64::MAX as f64);
        value < probability as f64 && self.observe(observer, fact)
    }
    pub fn forget(&mut self, observer: AgentId, target: AgentId) {
        if let Some(map) = self.memories.get_mut(&observer) {
            map.remove(&target);
        }
    }
    pub fn prune(&mut self, mut alive: impl FnMut(AgentId) -> bool) {
        self.memories.retain(|observer, _| alive(*observer));
    }
    pub fn checkpoint(&self) -> KnowledgeCheckpoint {
        KnowledgeCheckpoint {
            memories: self.memories.clone(),
        }
    }
    pub fn restore(
        saved: KnowledgeCheckpoint,
        now: SimulationTick,
        alive: impl Fn(AgentId) -> bool,
    ) -> Option<Self> {
        if saved.memories.iter().any(|(observer, memory)| {
            !alive(*observer)
                || memory.iter().any(|(id, f)| {
                    *id != f.target || *id == *observer || f.observed > now || !f.valid()
                })
        }) {
            return None;
        }
        Some(Self {
            memories: saved.memories,
        })
    }
}
