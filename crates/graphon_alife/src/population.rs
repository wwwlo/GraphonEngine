//! Persistent population with explicit spawn markers, finite resources and
//! no resurrection of dead AgentId. Online agents are never culled by LOD.
use crate::{
    AgentId, AssetUid, EconomySystem, FactionId, LifeState, NpcDomain, RegionId, SimulationTick,
    SpawnerId,
};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

/// Calendar season supplied by the owning simulation scene. Not an A-Life tick count.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[repr(u8)]
pub enum CalendarSeason {
    Spring,
    Summer,
    Autumn,
    Winter,
}
impl CalendarSeason {
    pub const ALL: [Self; 4] = [Self::Spring, Self::Summer, Self::Autumn, Self::Winter];
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Spring => "spring",
            Self::Summer => "summer",
            Self::Autumn => "autumn",
            Self::Winter => "winter",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PopulationRule {
    pub id: SpawnerId,
    pub archetype: AssetUid,
    pub faction: Option<FactionId>,
    pub region: RegionId,
    pub markers: Vec<[f32; 3]>,
    pub capacity: u32,
    pub target: u32,
    pub max_global: u32,
    pub min_cooldown_ticks: u64,
    pub max_health: f32,
    pub resource: Option<(AssetUid, u64)>,
    pub max_age_ticks: u64,
    #[serde(default)]
    pub migration_destinations: Vec<RegionId>,
    #[serde(default)]
    pub prey: Option<AssetUid>,
    #[serde(default)]
    pub predator_pressure: f32,
    #[serde(default)]
    pub active_window: Option<(u64, u64)>,
    /// (inclusive day, exclusive day, repeating season length in days).
    #[serde(default)]
    pub season_days: Option<(u64, u64, u64)>,
    /// Optional civil season, ANDed with season_days. Missing input never spawns.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub calendar_season: Option<CalendarSeason>,
}
impl PopulationRule {
    pub fn valid(&self) -> bool {
        self.capacity > 0
            && self.target <= self.capacity
            && self.max_global >= self.target
            && self.min_cooldown_ticks > 0
            && self.max_health.is_finite()
            && self.max_health > 0.0
            && !self.markers.is_empty()
            && self.markers.iter().flatten().all(|v| v.is_finite())
            && self.predator_pressure.is_finite()
            && (0.0..=1.0).contains(&self.predator_pressure)
            && self.resource.is_none_or(|(_, cost)| cost > 0)
            && self.prey.is_none_or(|prey| prey != self.archetype)
            && self.active_window.is_none_or(|(from, to)| from < to)
            && self
                .season_days
                .is_none_or(|(from, to, cycle)| cycle > 0 && from < to && to <= cycle)
    }
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PopulationSpawner {
    pub rule: PopulationRule,
    pub next_spawn: SimulationTick,
    pub counter: u64,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PopulationError {
    Invalid,
    Duplicate,
    Missing,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PopulationEvent {
    pub region: RegionId,
    pub archetype: AssetUid,
    pub agent: AgentId,
    pub born: bool,
}
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct PopulationCheckpoint {
    pub spawners: Vec<PopulationSpawner>,
    pub born_at: BTreeMap<AgentId, SimulationTick>,
    pub protected: BTreeSet<AgentId>,
}
#[derive(Default)]
pub struct PopulationSystem {
    has_calendar_rules: bool,
    calendar: Option<CalendarSeason>,
    spawners: BTreeMap<SpawnerId, PopulationSpawner>,
    born_at: BTreeMap<AgentId, SimulationTick>,
    protected: BTreeSet<AgentId>,
}
impl PopulationSystem {
    pub fn define(&mut self, spawner: PopulationSpawner) -> Result<(), PopulationError> {
        if !spawner.rule.valid() {
            return Err(PopulationError::Invalid);
        }
        if self.spawners.contains_key(&spawner.rule.id) {
            return Err(PopulationError::Duplicate);
        }
        self.has_calendar_rules |= spawner.rule.calendar_season.is_some();
        self.spawners.insert(spawner.rule.id, spawner);
        Ok(())
    }
    pub fn has_calendar_rules(&self) -> bool {
        self.has_calendar_rules
    }
    pub fn set_calendar_season(&mut self, season: Option<CalendarSeason>) {
        self.calendar = season;
    }
    pub fn protect(&mut self, agent: AgentId, protected: bool) {
        if protected {
            self.protected.insert(agent);
        } else {
            self.protected.remove(&agent);
        }
    }
    pub fn spawners(&self) -> impl Iterator<Item = &PopulationSpawner> {
        self.spawners.values()
    }
    pub fn count(
        &self,
        registry: &NpcDomain,
        archetype: AssetUid,
        region: Option<RegionId>,
    ) -> usize {
        registry
            .records()
            .filter(|r| {
                r.is_alive() && r.archetype == archetype && region.is_none_or(|id| r.region == id)
            })
            .count()
    }
    pub fn tick(
        &mut self,
        now: SimulationTick,
        day_ticks: u64,
        seed: u64,
        max_spawns: usize,
        registry: &mut NpcDomain,
        economy: &mut EconomySystem,
        visible: impl Fn(RegionId, [f32; 3]) -> bool,
        quest_protected: impl Fn(AgentId) -> bool,
    ) -> Vec<PopulationEvent> {
        // Mortality is optional and never affects protected or active agents.
        let mut events = Vec::new();
        let aged: Vec<_> = self
            .born_at
            .iter()
            .filter_map(|(&id, &born)| {
                let record = registry.get(id)?;
                let rule = self.spawners.values().find(|s| {
                    s.rule.archetype == record.archetype && s.rule.region == record.region
                })?;
                (rule.rule.max_age_ticks > 0
                    && now.get().saturating_sub(born.get()) >= rule.rule.max_age_ticks
                    && record.life() == LifeState::Unmaterialized
                    && !self.protected.contains(&id)
                    && !quest_protected(id))
                .then_some((id, record.region, record.archetype))
            })
            .collect();
        for (id, region, archetype) in aged {
            if let Some(record) = registry.get(id) {
                if registry.kill(id, record.revision).is_ok() {
                    events.push(PopulationEvent {
                        region,
                        archetype,
                        agent: id,
                        born: false,
                    });
                }
            }
        }
        let mut remaining = max_spawns;
        for spawner in self.spawners.values_mut() {
            if remaining == 0 {
                break;
            }
            if spawner.next_spawn > now {
                continue;
            }
            let rule = &spawner.rule;
            let tick_window = if day_ticks == 0 {
                0
            } else {
                now.get() % day_ticks
            };
            if rule
                .active_window
                .is_some_and(|(from, to)| tick_window < from || tick_window >= to)
            {
                spawner.next_spawn =
                    SimulationTick::new(now.get().saturating_add(rule.min_cooldown_ticks));
                continue;
            }
            if (rule.calendar_season.is_some() && self.calendar != rule.calendar_season)
                || rule.season_days.is_some_and(|(from, to, cycle)| {
                    let day = now.get() / day_ticks.max(1) % cycle;
                    day < from || day >= to
                })
            {
                spawner.next_spawn =
                    SimulationTick::new(now.get().saturating_add(rule.min_cooldown_ticks));
                continue;
            }
            let local = registry
                .by_region(rule.region)
                .filter(|id| {
                    registry
                        .get(*id)
                        .is_some_and(|r| r.archetype == rule.archetype && r.is_alive())
                })
                .count();
            let global = registry
                .records()
                .filter(|r| r.archetype == rule.archetype && r.is_alive())
                .count();
            let deficit = (rule.target as usize)
                .saturating_sub(local)
                .min((rule.capacity as usize).saturating_sub(local))
                .min((rule.max_global as usize).saturating_sub(global));
            if deficit == 0 {
                spawner.next_spawn =
                    SimulationTick::new(now.get().saturating_add(rule.min_cooldown_ticks));
                continue;
            }
            let predator_penalty = if let Some(prey) = rule.prey {
                let prey_agents: Vec<_> = registry
                    .by_region(rule.region)
                    .filter(|id| {
                        registry.get(*id).is_some_and(|r| {
                            r.life() == LifeState::Unmaterialized
                                && r.archetype == prey
                                && r.task.is_none()
                                && !self.protected.contains(id)
                                && !quest_protected(*id)
                        })
                    })
                    .collect();
                if !prey_agents.is_empty() && rule.predator_pressure > 0.0 {
                    let predators = registry
                        .by_region(rule.region)
                        .filter(|id| {
                            registry
                                .get(*id)
                                .is_some_and(|r| r.is_alive() && r.archetype == rule.archetype)
                        })
                        .count();
                    if predators > 0 {
                        let entropy = seed
                            ^ rule.id.get().rotate_left(17)
                            ^ now.get().wrapping_mul(0x9e3779b97f4a7c15);
                        let sample = (entropy ^ entropy.rotate_left(11)) as f64 / u64::MAX as f64;
                        let chance = (f64::from(rule.predator_pressure) * predators as f64
                            / prey_agents.len() as f64)
                            .min(1.0);
                        if sample < chance {
                            let victim = prey_agents[(entropy as usize) % prey_agents.len()];
                            if let Some(record) = registry.get(victim).cloned() {
                                if registry.kill(victim, record.revision).is_ok() {
                                    events.push(PopulationEvent {
                                        region: rule.region,
                                        archetype: prey,
                                        agent: victim,
                                        born: false,
                                    });
                                }
                            }
                        }
                    }
                }
                prey_agents.is_empty() && rule.predator_pressure > 0.0
            } else {
                false
            };
            if predator_penalty {
                spawner.next_spawn =
                    SimulationTick::new(now.get().saturating_add(rule.min_cooldown_ticks));
                continue;
            }
            let mut spawned = false;
            for step in 0..rule.markers.len() {
                let idx = (spawner.counter as usize + step) % rule.markers.len();
                let point = rule.markers[idx];
                if visible(rule.region, point) {
                    continue;
                }
                // Seeded, stable rotation over authored spawn markers.
                let preferred = (spawner.counter.wrapping_add(seed ^ rule.id.get()) as usize)
                    % rule.markers.len();
                if rule.markers.len() > 1 && idx != preferred {
                    continue;
                }
                if let Some((item, cost)) = rule.resource {
                    if economy
                        .market(rule.region)
                        .and_then(|m| m.stock.get(&item))
                        .copied()
                        .unwrap_or(0)
                        < cost
                    {
                        break;
                    }
                }
                let Ok(id) = registry.spawn(rule.archetype, rule.region, rule.max_health) else {
                    break;
                };
                if let Some(record) = registry.get(id).cloned() {
                    let _ = registry.set_location(id, record.revision, rule.region, point);
                }
                if let (Some(faction), Some(record)) = (rule.faction, registry.get(id).cloned()) {
                    let _ = registry.set_membership(id, record.revision, Some(faction), None);
                }
                if let Some((item, cost)) = rule.resource {
                    let _ = economy.consume(rule.region, item, cost);
                }
                self.born_at.insert(id, now);
                spawner.counter = spawner.counter.saturating_add(1);
                spawner.next_spawn =
                    SimulationTick::new(now.get().saturating_add(rule.min_cooldown_ticks));
                events.push(PopulationEvent {
                    region: rule.region,
                    archetype: rule.archetype,
                    agent: id,
                    born: true,
                });
                spawned = true;
                remaining -= 1;
                break;
            }
            if !spawned {
                spawner.next_spawn =
                    SimulationTick::new(now.get().saturating_add(rule.min_cooldown_ticks));
            }
        }
        self.born_at
            .retain(|id, _| registry.get(*id).is_some_and(|r| r.is_alive()));
        events
    }
    /// Migrants remain the same persistent AgentIds. Movement is performed
    /// by the existing LivingWorld global navigation layer.
    pub fn migrations(&self, registry: &NpcDomain, max_moves: usize) -> Vec<(AgentId, RegionId)> {
        let mut result = Vec::new();
        for spawner in self.spawners.values() {
            if result.len() >= max_moves {
                break;
            }
            let rule = &spawner.rule;
            let local: Vec<_> = registry
                .by_region(rule.region)
                .filter(|id| {
                    registry.get(*id).is_some_and(|r| {
                        r.archetype == rule.archetype
                            && r.life() == LifeState::Unmaterialized
                            && !self.protected.contains(id)
                    })
                })
                .collect();
            if local.len() <= rule.capacity as usize {
                continue;
            }
            if let Some(destination) = rule.migration_destinations.first() {
                for &agent in local.iter().take(local.len() - rule.capacity as usize) {
                    if result.len() == max_moves {
                        break;
                    }
                    result.push((agent, *destination));
                }
            }
        }
        result
    }
    pub fn checkpoint(&self) -> PopulationCheckpoint {
        PopulationCheckpoint {
            spawners: self.spawners.values().cloned().collect(),
            born_at: self.born_at.clone(),
            protected: self.protected.clone(),
        }
    }
    pub fn restore(
        saved: PopulationCheckpoint,
        registry: &NpcDomain,
        now: SimulationTick,
    ) -> Result<Self, PopulationError> {
        let mut system = Self::default();
        for s in saved.spawners {
            if s.next_spawn.get() == u64::MAX || !s.rule.valid() {
                return Err(PopulationError::Invalid);
            }
            system.define(s)?;
        }
        for (&id, &born) in &saved.born_at {
            if born > now || !registry.get(id).is_some_and(|r| r.is_alive()) {
                return Err(PopulationError::Missing);
            }
        }
        system.born_at = saved.born_at;
        system.protected = saved.protected;
        Ok(system)
    }
}

#[cfg(test)]
mod calendar_tests {
    use super::*;
    #[test]
    fn time_of_day_calendar_filter_does_not_replace_season_days() {
        let yaml = "id: 1\narchetype: 2\nfaction: null\nregion: 3\nmarkers: [[0,0,0]]\ncapacity: 3\ntarget: 3\nmax_global: 3\nmin_cooldown_ticks: 1\nmax_health: 100\nresource: null\nmax_age_ticks: 0\nseason_days: [1,2,3]\ncalendar_season: winter";
        let rule: PopulationRule = serde_yaml_ng::from_str(yaml).unwrap();
        let mut p = PopulationSystem::default();
        p.define(PopulationSpawner {
            rule,
            next_spawn: SimulationTick::new(0),
            counter: 0,
        })
        .unwrap();
        let mut registry = NpcDomain::default();
        let mut eco = EconomySystem::default();
        // Missing civil calendar must fail closed even when day 1 qualifies.
        let advance =
            |p: &mut PopulationSystem, n, registry: &mut NpcDomain, eco: &mut EconomySystem| {
                p.tick(
                    SimulationTick::new(n),
                    1,
                    0,
                    1,
                    registry,
                    eco,
                    |_, _| false,
                    |_| false,
                )
                .len()
            };
        assert_eq!(advance(&mut p, 1, &mut registry, &mut eco), 0);
        p.set_calendar_season(Some(CalendarSeason::Winter));
        assert_eq!(advance(&mut p, 2, &mut registry, &mut eco), 0);
        assert_eq!(advance(&mut p, 4, &mut registry, &mut eco), 1);
        p.set_calendar_season(Some(CalendarSeason::Summer));
        assert_eq!(advance(&mut p, 7, &mut registry, &mut eco), 0);
        let mut p =
            PopulationSystem::restore(p.checkpoint(), &registry, SimulationTick::new(7)).unwrap();
        assert!(p.has_calendar_rules());
        assert_eq!(advance(&mut p, 10, &mut registry, &mut eco), 0);
        p.set_calendar_season(Some(CalendarSeason::Winter));
        assert_eq!(advance(&mut p, 13, &mut registry, &mut eco), 1);
    }
}
