//! Data-driven faction diplomacy and individual reputation.
use crate::{AgentId, AgentRecord, FactionId, SimulationTick};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Diplomacy {
    Hostile,
    Neutral,
    Allied,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct FactionPolicy {
    pub id: FactionId,
    pub expansion: bool,
    pub military: bool,
    pub allow_trade: bool,
    pub hostility_below: i32,
    pub alliance_above: i32,
    pub max_territories: u32,
    pub morale_to_obey: f32,
}
impl FactionPolicy {
    pub fn valid(&self) -> bool {
        self.hostility_below < self.alliance_above
            && self.morale_to_obey.is_finite()
            && (0.0..=1.0).contains(&self.morale_to_obey)
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReputationChange {
    pub at: SimulationTick,
    pub delta: i32,
    pub reason: u64,
}
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct FactionsCheckpoint {
    pub policies: Vec<FactionPolicy>,
    pub relationships: BTreeMap<(FactionId, FactionId), i32>,
    pub reputation: BTreeMap<(AgentId, FactionId), i32>,
    #[serde(default)]
    pub last_changes: BTreeMap<(AgentId, FactionId), ReputationChange>,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FactionError {
    Duplicate,
    Unknown,
    Invalid,
    Overflow,
}
#[derive(Clone, Debug, Default)]
pub struct FactionSystem {
    policies: BTreeMap<FactionId, FactionPolicy>,
    relationships: BTreeMap<(FactionId, FactionId), i32>,
    reputation: BTreeMap<(AgentId, FactionId), i32>,
    last_changes: BTreeMap<(AgentId, FactionId), ReputationChange>,
}
impl FactionSystem {
    pub fn define(&mut self, policy: FactionPolicy) -> Result<(), FactionError> {
        if !policy.valid() {
            return Err(FactionError::Invalid);
        }
        if self.policies.contains_key(&policy.id) {
            return Err(FactionError::Duplicate);
        }
        self.policies.insert(policy.id, policy);
        Ok(())
    }
    pub fn policy(&self, id: FactionId) -> Option<&FactionPolicy> {
        self.policies.get(&id)
    }
    pub fn policies(&self) -> impl Iterator<Item = &FactionPolicy> {
        self.policies.values()
    }
    fn ordered(a: FactionId, b: FactionId) -> (FactionId, FactionId) {
        if a <= b {
            (a, b)
        } else {
            (b, a)
        }
    }
    pub fn standing(&self, a: FactionId, b: FactionId) -> i32 {
        if a == b {
            100
        } else {
            *self.relationships.get(&Self::ordered(a, b)).unwrap_or(&0)
        }
    }
    pub fn set_standing(
        &mut self,
        a: FactionId,
        b: FactionId,
        value: i32,
    ) -> Result<(), FactionError> {
        if a == b || !(-100..=100).contains(&value) {
            return Err(FactionError::Invalid);
        }
        if !self.policies.contains_key(&a) || !self.policies.contains_key(&b) {
            return Err(FactionError::Unknown);
        }
        self.relationships.insert(Self::ordered(a, b), value);
        Ok(())
    }
    pub fn adjust_standing(
        &mut self,
        a: FactionId,
        b: FactionId,
        delta: i32,
    ) -> Result<i32, FactionError> {
        let value = self.standing(a, b).saturating_add(delta).clamp(-100, 100);
        self.set_standing(a, b, value)?;
        Ok(value)
    }
    pub fn diplomacy(&self, a: FactionId, b: FactionId) -> Diplomacy {
        if a == b {
            return Diplomacy::Allied;
        }
        let value = self.standing(a, b);
        let Some(p) = self.policy(a) else {
            return Diplomacy::Neutral;
        };
        if value <= p.hostility_below {
            Diplomacy::Hostile
        } else if value >= p.alliance_above {
            Diplomacy::Allied
        } else {
            Diplomacy::Neutral
        }
    }
    pub fn hostile(&self, a: Option<FactionId>, b: Option<FactionId>) -> bool {
        match (a, b) {
            (Some(a), Some(b)) => {
                self.diplomacy(a, b) == Diplomacy::Hostile
                    || self.diplomacy(b, a) == Diplomacy::Hostile
            }
            _ => false,
        }
    }
    pub fn can_trade(&self, a: Option<FactionId>, b: Option<FactionId>) -> bool {
        let allowed = |f: Option<FactionId>| {
            f.is_none_or(|id| self.policy(id).is_some_and(|p| p.allow_trade))
        };
        allowed(a) && allowed(b) && !self.hostile(a, b)
    }
    pub fn can_attack(&self, a: Option<FactionId>, b: Option<FactionId>) -> bool {
        a.is_some_and(|id| self.policy(id).is_some_and(|p| p.military)) && self.hostile(a, b)
    }
    pub fn should_obey(&self, member: &AgentRecord, morale: f32) -> bool {
        member
            .faction
            .is_none_or(|id| self.policy(id).is_none_or(|p| morale >= p.morale_to_obey))
    }
    pub fn route_danger(&self, agent: Option<FactionId>, territory: Option<FactionId>) -> u32 {
        if self.hostile(agent, territory) {
            1000
        } else {
            0
        }
    }
    pub fn reputation(&self, agent: AgentId, faction: FactionId) -> i32 {
        self.reputation.get(&(agent, faction)).copied().unwrap_or(0)
    }
    pub fn adjust_reputation(
        &mut self,
        agent: AgentId,
        faction: FactionId,
        delta: i32,
        tick: SimulationTick,
        reason: u64,
    ) -> Result<i32, FactionError> {
        if !self.policies.contains_key(&faction) {
            return Err(FactionError::Unknown);
        }
        let value = self
            .reputation(agent, faction)
            .saturating_add(delta)
            .clamp(-100, 100);
        self.reputation.insert((agent, faction), value);
        self.last_changes.insert(
            (agent, faction),
            ReputationChange {
                at: tick,
                delta,
                reason,
            },
        );
        Ok(value)
    }
    pub fn checkpoint(&self) -> FactionsCheckpoint {
        FactionsCheckpoint {
            policies: self.policies.values().cloned().collect(),
            relationships: self.relationships.clone(),
            reputation: self.reputation.clone(),
            last_changes: self.last_changes.clone(),
        }
    }
    pub fn restore(saved: FactionsCheckpoint) -> Result<Self, FactionError> {
        let mut result = Self::default();
        for p in saved.policies {
            result.define(p)?;
        }
        for ((a, b), value) in saved.relationships {
            result.set_standing(a, b, value)?;
        }
        if saved.reputation.iter().any(|((_, f), score)| {
            !result.policies.contains_key(f) || !(-100..=100).contains(score)
        }) {
            return Err(FactionError::Invalid);
        }
        result.reputation = saved.reputation;
        result.last_changes = saved.last_changes;
        Ok(result)
    }
}
