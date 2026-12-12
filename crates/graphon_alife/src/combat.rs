//! Deterministic short-interval offline combat; never runs for active bodies.
//! All damage uses authoritative registry revisions and existing death/loot.
use crate::{
    deterministic_random, AgentId, AgentRegistry, AssetUid, FactionSystem, KnowledgeSystem,
    LifeState, RegistryError, SimulationTick,
};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CombatProfile {
    pub power: f32,
    pub accuracy: f32,
    pub cover: f32,
    pub morale: f32,
    pub retreat_below: f32,
    pub range: f32,
    pub ammo: Option<AssetUid>,
    pub ammo_per_volley: u32,
}
impl CombatProfile {
    pub fn valid(&self) -> bool {
        [
            self.power,
            self.accuracy,
            self.cover,
            self.morale,
            self.retreat_below,
            self.range,
        ]
        .iter()
        .all(|v| v.is_finite())
            && (0.0..=1_000_000.0).contains(&self.power)
            && self.range >= 0.0
            && self.accuracy >= 0.0
            && self.accuracy <= 1.0
            && (self.ammo.is_none() || self.ammo_per_volley > 0)
            && (0.0..=1.0).contains(&self.cover)
            && (0.0..=1.0).contains(&self.morale)
            && (0.0..=1.0).contains(&self.retreat_below)
    }
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Engagement {
    pub id: u64,
    pub a: AgentId,
    pub b: AgentId,
    pub a_profile: CombatProfile,
    pub b_profile: CombatProfile,
    pub interval_ticks: u64,
    pub next_due: SimulationTick,
    pub seed: u64,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CombatError {
    Duplicate,
    Missing,
    Invalid,
    Online,
    NotHostile,
    Unobserved,
    Overflow,
    Registry(RegistryError),
}
impl From<RegistryError> for CombatError {
    fn from(v: RegistryError) -> Self {
        Self::Registry(v)
    }
}
#[derive(Clone, Debug, PartialEq)]
pub struct CombatReport {
    pub id: u64,
    pub tick: SimulationTick,
    pub attacker: AgentId,
    pub defender: AgentId,
    pub damage_to_a: f32,
    pub damage_to_b: f32,
    pub ammo_a: u32,
    pub ammo_b: u32,
    pub retreat: Option<AgentId>,
    pub dead: Vec<AgentId>,
}
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct CombatCheckpoint {
    pub engagements: Vec<Engagement>,
    pub next_id: u64,
}
#[derive(Default)]
pub struct CombatSystem {
    engagements: BTreeMap<u64, Engagement>,
    by_agent: BTreeMap<AgentId, u64>,
    next_id: u64,
}
impl CombatSystem {
    pub fn engagements(&self) -> impl Iterator<Item = &Engagement> {
        self.engagements.values()
    }
    pub fn active_for(&self, agent: AgentId) -> Option<&Engagement> {
        self.engagements.get(self.by_agent.get(&agent)?)
    }
    pub fn begin(
        &mut self,
        a: AgentId,
        b: AgentId,
        a_profile: CombatProfile,
        b_profile: CombatProfile,
        interval_ticks: u64,
        now: SimulationTick,
        seed: u64,
        registry: &AgentRegistry,
        factions: &FactionSystem,
        knowledge: &KnowledgeSystem,
        half_life: u64,
    ) -> Result<u64, CombatError> {
        if a == b
            || interval_ticks == 0
            || !a_profile.valid()
            || !b_profile.valid()
            || self.by_agent.contains_key(&a)
            || self.by_agent.contains_key(&b)
        {
            return Err(CombatError::Invalid);
        }
        let ar = registry.get(a).ok_or(CombatError::Missing)?;
        let br = registry.get(b).ok_or(CombatError::Missing)?;
        if ar.life() != LifeState::Unmaterialized || br.life() != LifeState::Unmaterialized {
            return Err(CombatError::Online);
        }
        if ar.region != br.region
            || !factions.hostile(ar.faction, br.faction)
            || !factions.can_attack(ar.faction, br.faction)
                && !factions.can_attack(br.faction, ar.faction)
        {
            return Err(CombatError::NotHostile);
        }
        let aware = knowledge.remembered(a, b, now, half_life).is_some()
            || knowledge.remembered(b, a, now, half_life).is_some();
        if !aware {
            return Err(CombatError::Unobserved);
        }
        let next_due = SimulationTick::new(
            now.get()
                .checked_add(interval_ticks)
                .ok_or(CombatError::Overflow)?,
        );
        let id = self.next_id.max(1);
        self.next_id = id.checked_add(1).ok_or(CombatError::Overflow)?;
        self.engagements.insert(
            id,
            Engagement {
                id,
                a,
                b,
                a_profile,
                b_profile,
                interval_ticks,
                next_due,
                seed,
            },
        );
        self.by_agent.insert(a, id);
        self.by_agent.insert(b, id);
        Ok(id)
    }
    pub fn stop_for(&mut self, agent: AgentId) -> bool {
        let Some(id) = self.by_agent.get(&agent).copied() else {
            return false;
        };
        self.stop(id);
        true
    }
    pub fn stop(&mut self, id: u64) {
        if let Some(engagement) = self.engagements.remove(&id) {
            self.by_agent.remove(&engagement.a);
            self.by_agent.remove(&engagement.b);
        }
    }
    fn fire(profile: &CombatProfile, range: f32, health: f32, seed: u64) -> (f32, bool) {
        if range > profile.range {
            return (0.0, false);
        }
        if health <= 0.0 {
            return (0.0, false);
        }
        let draw = seed as f64 / u64::MAX as f64;
        let chance = f64::from(profile.accuracy) * f64::from(profile.morale);
        if draw > chance {
            return (0.0, true);
        }
        (profile.power * profile.morale, true)
    }
    fn ammo(registry: &AgentRegistry, id: AgentId, profile: &CombatProfile) -> u32 {
        if profile.ammo.is_none() {
            return profile.ammo_per_volley;
        }
        let Some(agent) = registry.get(id) else {
            return 0;
        };
        agent
            .inventory
            .iter()
            .filter(|i| Some(i.asset) == profile.ammo)
            .map(|i| i.quantity)
            .sum::<u32>()
            .min(profile.ammo_per_volley)
    }
    fn spend(
        registry: &mut AgentRegistry,
        id: AgentId,
        profile: &CombatProfile,
        count: u32,
    ) -> Result<(), RegistryError> {
        if count == 0 || profile.ammo.is_none() {
            return Ok(());
        }
        let agent = registry
            .get(id)
            .cloned()
            .ok_or(RegistryError::MissingAgent)?;
        let mut inventory = agent.inventory.clone();
        let mut remaining = count;
        for stack in &mut inventory {
            if Some(stack.asset) == profile.ammo {
                let spent = remaining.min(stack.quantity);
                stack.quantity -= spent;
                remaining -= spent;
                if remaining == 0 {
                    break;
                }
            }
        }
        inventory.retain(|i| i.quantity > 0);
        registry.set_inventory(id, agent.revision, inventory)
    }
    pub fn advance(
        &mut self,
        now: SimulationTick,
        registry: &mut AgentRegistry,
        factions: &FactionSystem,
        max_rounds: usize,
    ) -> Vec<CombatReport> {
        let due: Vec<_> = self
            .engagements
            .values()
            .filter(|e| e.next_due <= now)
            .map(|e| (e.next_due, e.id))
            .collect();
        let mut due = due;
        due.sort();
        let mut reports = Vec::new();
        for (_, id) in due.into_iter().take(max_rounds) {
            let Some(mut engagement) = self.engagements.get(&id).cloned() else {
                continue;
            };
            let Some(a) = registry.get(engagement.a).cloned() else {
                self.stop(id);
                continue;
            };
            let Some(b) = registry.get(engagement.b).cloned() else {
                self.stop(id);
                continue;
            };
            if a.life() != LifeState::Unmaterialized
                || b.life() != LifeState::Unmaterialized
                || a.region != b.region
                || !factions.hostile(a.faction, b.faction)
            {
                self.stop(id);
                continue;
            }
            let distance = (0..3)
                .map(|i| (a.position[i] - b.position[i]).powi(2))
                .sum::<f32>()
                .sqrt();
            let interval = engagement.next_due;
            let seed_a = deterministic_random(engagement.seed, a.id, interval, 20, b.id.get());
            let seed_b = deterministic_random(engagement.seed, b.id, interval, 20, a.id.get());
            let ammo_a = Self::ammo(registry, a.id, &engagement.a_profile);
            let ammo_b = Self::ammo(registry, b.id, &engagement.b_profile);
            let (raw_a, fired_a) = Self::fire(&engagement.a_profile, distance, a.health, seed_a);
            let (raw_b, fired_b) = Self::fire(&engagement.b_profile, distance, b.health, seed_b);
            let a_shot = fired_a && ammo_a >= engagement.a_profile.ammo_per_volley;
            let b_shot = fired_b && ammo_b >= engagement.b_profile.ammo_per_volley;
            let to_b = if a_shot {
                raw_a * (1.0 - engagement.b_profile.cover)
            } else {
                0.0
            };
            let to_a = if b_shot {
                raw_b * (1.0 - engagement.a_profile.cover)
            } else {
                0.0
            };
            let spend_a = if a_shot {
                engagement.a_profile.ammo_per_volley
            } else {
                0
            };
            let spend_b = if b_shot {
                engagement.b_profile.ammo_per_volley
            } else {
                0
            };
            // Revisions are current after consumption, never from a stale
            // pre-combat snapshot; both shot outcomes are computed first.
            if Self::spend(registry, a.id, &engagement.a_profile, spend_a).is_err()
                || Self::spend(registry, b.id, &engagement.b_profile, spend_b).is_err()
            {
                self.stop(id);
                continue;
            }
            let damage_a = to_a.min(a.health);
            let damage_b = to_b.min(b.health);
            if let Some(record) = registry.get(a.id).cloned() {
                if damage_a > 0.0 {
                    let _ = registry.set_health(
                        a.id,
                        record.revision,
                        (record.health - damage_a).max(0.0),
                    );
                }
            }
            if let Some(record) = registry.get(b.id).cloned() {
                if damage_b > 0.0 {
                    let _ = registry.set_health(
                        b.id,
                        record.revision,
                        (record.health - damage_b).max(0.0),
                    );
                }
            }
            let mut dead = Vec::new();
            for agent in [a.id, b.id] {
                if registry.get(agent).is_some_and(|r| !r.is_alive()) {
                    dead.push(agent);
                }
            }
            let low_a = registry
                .get(a.id)
                .is_some_and(|r| r.health / r.max_health < engagement.a_profile.retreat_below);
            let low_b = registry
                .get(b.id)
                .is_some_and(|r| r.health / r.max_health < engagement.b_profile.retreat_below);
            let retreat = if low_a {
                Some(a.id)
            } else if low_b {
                Some(b.id)
            } else {
                None
            };
            reports.push(CombatReport {
                id,
                tick: interval,
                attacker: a.id,
                defender: b.id,
                damage_to_a: damage_a,
                damage_to_b: damage_b,
                ammo_a: spend_a,
                ammo_b: spend_b,
                retreat,
                dead,
            });
            if !reports.last().unwrap().dead.is_empty() || retreat.is_some() {
                self.stop(id);
            } else {
                engagement.next_due = SimulationTick::new(
                    engagement
                        .next_due
                        .get()
                        .saturating_add(engagement.interval_ticks),
                );
                self.engagements.insert(id, engagement);
            }
        }
        reports
    }
    pub fn checkpoint(&self) -> CombatCheckpoint {
        CombatCheckpoint {
            engagements: self.engagements.values().cloned().collect(),
            next_id: self.next_id,
        }
    }
    pub fn restore(
        saved: CombatCheckpoint,
        now: SimulationTick,
        registry: &AgentRegistry,
    ) -> Result<Self, CombatError> {
        let mut system = Self::default();
        for e in saved.engagements {
            if e.id == 0
                || e.id >= saved.next_id
                || e.interval_ticks == 0
                || e.next_due == SimulationTick::ZERO
                || !e.a_profile.valid()
                || !e.b_profile.valid()
                || e.a == e.b
                || !registry
                    .get(e.a)
                    .is_some_and(|r| r.life() == LifeState::Unmaterialized)
                || !registry
                    .get(e.b)
                    .is_some_and(|r| r.life() == LifeState::Unmaterialized)
                || system.by_agent.contains_key(&e.a)
                || system.by_agent.contains_key(&e.b)
                || system.engagements.insert(e.id, e.clone()).is_some()
            {
                return Err(CombatError::Invalid);
            }
            system.by_agent.insert(e.a, e.id);
            system.by_agent.insert(e.b, e.id);
        }
        system.next_id = saved.next_id;
        Ok(system)
    }
}
