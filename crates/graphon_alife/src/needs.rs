//! Opt-in, time-integrated individual needs. Value 1 means maximum urgency.
use crate::{AgentId, AgentRecord, AssetUid, SimulationTick};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum NeedKind {
    Hunger,
    Thirst,
    Fatigue,
    Safety,
    Health,
    Social,
    Resources,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NeedRule {
    pub initial: f32,
    pub rate_per_second: f32,
    pub urgent_at: f32,
    pub critical_at: f32,
    #[serde(default = "default_trait_multiplier")]
    pub trait_multiplier: f32,
}
fn default_trait_multiplier() -> f32 {
    1.0
}
impl NeedRule {
    pub fn valid(&self) -> bool {
        self.initial.is_finite()
            && (0.0..=1.0).contains(&self.initial)
            && self.rate_per_second.is_finite()
            && self.rate_per_second >= 0.0
            && self.urgent_at.is_finite()
            && self.critical_at.is_finite()
            && (0.0..=1.0).contains(&self.urgent_at)
            && (self.urgent_at..=1.0).contains(&self.critical_at)
            && self.trait_multiplier.is_finite()
            && self.trait_multiplier >= 0.0
    }
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub struct NeedProfile {
    #[serde(default)]
    pub rules: BTreeMap<NeedKind, NeedRule>,
    #[serde(default)]
    pub traits: BTreeMap<AssetUid, f32>,
}
impl NeedProfile {
    pub fn valid(&self) -> bool {
        self.rules.values().all(NeedRule::valid)
            && self
                .traits
                .values()
                .all(|v| v.is_finite() && *v >= 0.0 && *v <= 10.0)
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct StatusModifier {
    pub need: NeedKind,
    pub rate_multiplier: f32,
    pub until: SimulationTick,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct NeedsState {
    pub last_tick: SimulationTick,
    pub urgency: BTreeMap<NeedKind, f32>,
    #[serde(default)]
    pub modifiers: Vec<StatusModifier>,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NeedsError {
    Invalid,
    TimeReversal,
    UnknownNeed,
    Overflow,
}
#[derive(Clone, Debug, Default)]
pub struct NeedsSystem {
    profiles: BTreeMap<AssetUid, NeedProfile>,
    states: BTreeMap<AgentId, NeedsState>,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Default)]
pub struct NeedsCheckpoint {
    pub profiles: BTreeMap<AssetUid, NeedProfile>,
    pub states: BTreeMap<AgentId, NeedsState>,
}
impl NeedsSystem {
    pub fn profile(&mut self, archetype: AssetUid, profile: NeedProfile) -> Result<(), NeedsError> {
        if !profile.valid() {
            return Err(NeedsError::Invalid);
        }
        self.profiles.insert(archetype, profile);
        Ok(())
    }
    pub fn profiles(&self) -> &BTreeMap<AssetUid, NeedProfile> {
        &self.profiles
    }
    pub fn state(&self, id: AgentId) -> Option<&NeedsState> {
        self.states.get(&id)
    }
    pub fn initialize(&mut self, agent: &AgentRecord, tick: SimulationTick) {
        if self.states.contains_key(&agent.id) {
            return;
        }
        if let Some(profile) = self.profiles.get(&agent.archetype) {
            self.states.insert(
                agent.id,
                NeedsState {
                    last_tick: tick,
                    urgency: profile
                        .rules
                        .iter()
                        .map(|(need, rule)| (*need, rule.initial))
                        .collect(),
                    modifiers: Vec::new(),
                },
            );
        }
    }
    pub fn advance(
        &mut self,
        agent: &AgentRecord,
        tick: SimulationTick,
        tick_micros: u64,
    ) -> Result<(), NeedsError> {
        if !agent.is_alive() {
            self.states.remove(&agent.id);
            return Ok(());
        }
        self.initialize(agent, tick);
        let Some(profile) = self.profiles.get(&agent.archetype) else {
            return Ok(());
        };
        let Some(state) = self.states.get_mut(&agent.id) else {
            return Ok(());
        };
        if tick < state.last_tick {
            return Err(NeedsError::TimeReversal);
        }
        let elapsed = tick.get() - state.last_tick.get();
        let delta_seconds = (elapsed as f64) * (tick_micros as f64) / 1_000_000.0;
        if !delta_seconds.is_finite() {
            return Err(NeedsError::Overflow);
        }
        for (need, rule) in &profile.rules {
            let mut scaled_seconds = delta_seconds;
            for modifier in &state.modifiers {
                if modifier.need == *need && modifier.until > state.last_tick {
                    let end = modifier.until.get().min(tick.get());
                    let active = end.saturating_sub(state.last_tick.get());
                    if !modifier.rate_multiplier.is_finite() || modifier.rate_multiplier < 0.0 {
                        return Err(NeedsError::Invalid);
                    }
                    scaled_seconds += (modifier.rate_multiplier as f64 - 1.0)
                        * (active as f64 * tick_micros as f64 / 1_000_000.0);
                }
            }
            let increase =
                scaled_seconds * f64::from(rule.rate_per_second) * f64::from(rule.trait_multiplier);
            let current = state.urgency.entry(*need).or_insert(rule.initial);
            *current = (f64::from(*current) + increase).clamp(0.0, 1.0) as f32;
            if *need == NeedKind::Health && agent.max_health > 0.0 {
                *current = (*current).max((1.0 - agent.health / agent.max_health).clamp(0.0, 1.0));
            }
        }
        state.modifiers.retain(|m| m.until > tick);
        state.last_tick = tick;
        Ok(())
    }
    pub fn apply_relief(
        &mut self,
        agent: AgentId,
        need: NeedKind,
        amount: f32,
    ) -> Result<f32, NeedsError> {
        if !amount.is_finite() || !(0.0..=1.0).contains(&amount) {
            return Err(NeedsError::Invalid);
        }
        let value = self
            .states
            .get_mut(&agent)
            .and_then(|state| state.urgency.get_mut(&need))
            .ok_or(NeedsError::UnknownNeed)?;
        *value = (*value - amount).max(0.0);
        Ok(*value)
    }
    pub fn add_modifier(
        &mut self,
        id: AgentId,
        modifier: StatusModifier,
    ) -> Result<(), NeedsError> {
        if !modifier.rate_multiplier.is_finite() || modifier.rate_multiplier < 0.0 {
            return Err(NeedsError::Invalid);
        }
        let state = self.states.get_mut(&id).ok_or(NeedsError::UnknownNeed)?;
        if modifier.until <= state.last_tick {
            return Err(NeedsError::Invalid);
        }
        state.modifiers.push(modifier);
        Ok(())
    }
    pub fn urgency(&self, id: AgentId, need: NeedKind) -> Option<f32> {
        self.state(id)?.urgency.get(&need).copied()
    }
    pub fn urgent(&self, agent: &AgentRecord) -> Vec<(NeedKind, f32, bool)> {
        let Some(state) = self.state(agent.id) else {
            return Vec::new();
        };
        let Some(profile) = self.profiles.get(&agent.archetype) else {
            return Vec::new();
        };
        let mut list: Vec<_> = state
            .urgency
            .iter()
            .filter_map(|(need, urgency)| {
                let rule = profile.rules.get(need)?;
                (*urgency >= rule.urgent_at).then_some((
                    *need,
                    *urgency,
                    *urgency >= rule.critical_at,
                ))
            })
            .collect();
        list.sort_by(|a, b| {
            b.2.cmp(&a.2)
                .then_with(|| b.1.total_cmp(&a.1))
                .then_with(|| a.0.cmp(&b.0))
        });
        list
    }
    pub fn prune(&mut self, mut alive: impl FnMut(AgentId) -> bool) {
        self.states.retain(|id, _| alive(*id));
    }
    pub fn checkpoint(&self) -> NeedsCheckpoint {
        NeedsCheckpoint {
            profiles: self.profiles.clone(),
            states: self.states.clone(),
        }
    }
    pub fn restore(
        checkpoint: NeedsCheckpoint,
        now: SimulationTick,
        agents: impl Fn(AgentId) -> Option<AgentRecord>,
    ) -> Result<Self, NeedsError> {
        if checkpoint.profiles.values().any(|p| !p.valid()) {
            return Err(NeedsError::Invalid);
        }
        for (id, state) in &checkpoint.states {
            let agent = agents(*id).ok_or(NeedsError::Invalid)?;
            if !agent.is_alive()
                || state.last_tick > now
                || state.urgency.iter().any(|(k, v)| {
                    !checkpoint
                        .profiles
                        .get(&agent.archetype)
                        .is_some_and(|p| p.rules.contains_key(k))
                        || !v.is_finite()
                        || !(0.0..=1.0).contains(v)
                })
                || state
                    .modifiers
                    .iter()
                    .any(|m| !m.rate_multiplier.is_finite() || m.rate_multiplier < 0.0)
            {
                return Err(NeedsError::Invalid);
            }
        }
        Ok(Self {
            profiles: checkpoint.profiles,
            states: checkpoint.states,
        })
    }
}
