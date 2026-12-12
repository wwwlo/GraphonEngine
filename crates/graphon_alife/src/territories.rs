//! Strategic regional control. A region can be protected or fully peaceful.
use crate::{
    AgentRegistry, AssetUid, EconomySystem, FactionId, FactionSystem, RegionId, SimulationTick,
};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct TerritoryDefinition {
    pub region: RegionId,
    pub neighbors: BTreeSet<RegionId>,
    pub strategic_value: u32,
    pub capture_threshold: u32,
    pub contest_per_agent: u32,
    pub cooldown_ticks: u64,
    pub peaceful: bool,
    pub protected: bool,
    pub supply_item: Option<AssetUid>,
    pub minimum_supply: u64,
}
impl TerritoryDefinition {
    pub fn valid(&self) -> bool {
        self.capture_threshold > 0
            && self.contest_per_agent > 0
            && !self.neighbors.contains(&self.region)
    }
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct TerritoryRecord {
    pub definition: TerritoryDefinition,
    pub owner: Option<FactionId>,
    pub influence: BTreeMap<FactionId, u32>,
    pub cooldown_until: SimulationTick,
    pub last_tick: SimulationTick,
    pub supply_ratio: f32,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StrategicAction {
    Defend,
    Capture,
    Reinforce,
    Supply,
    Scout,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StrategyDirective {
    pub faction: FactionId,
    pub region: RegionId,
    pub action: StrategicAction,
    pub priority: u32,
}
#[derive(Clone, Debug, PartialEq)]
pub struct TerritoryTransition {
    pub region: RegionId,
    pub previous: Option<FactionId>,
    pub current: Option<FactionId>,
    pub at: SimulationTick,
}
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct TerritoriesCheckpoint {
    pub regions: Vec<TerritoryRecord>,
    #[serde(default)]
    pub cursor: Option<RegionId>,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TerritoryError {
    Duplicate,
    Missing,
    Invalid,
}
#[derive(Default)]
pub struct TerritorySystem {
    regions: BTreeMap<RegionId, TerritoryRecord>,
    directives: Vec<StrategyDirective>,
    cursor: Option<RegionId>,
}
impl TerritorySystem {
    pub fn define(&mut self, record: TerritoryRecord) -> Result<(), TerritoryError> {
        if self.regions.contains_key(&record.definition.region) {
            return Err(TerritoryError::Duplicate);
        }
        if !record.definition.valid()
            || !record.supply_ratio.is_finite()
            || !(0.0..=1.0).contains(&record.supply_ratio)
        {
            return Err(TerritoryError::Invalid);
        }
        self.regions.insert(record.definition.region, record);
        Ok(())
    }
    pub fn record(&self, region: RegionId) -> Option<&TerritoryRecord> {
        self.regions.get(&region)
    }
    pub fn regions(&self) -> impl Iterator<Item = &TerritoryRecord> {
        self.regions.values()
    }
    pub fn directives(&self) -> &[StrategyDirective] {
        &self.directives
    }
    pub fn owner(&self, region: RegionId) -> Option<FactionId> {
        self.record(region)?.owner
    }
    pub fn set_owner(
        &mut self,
        region: RegionId,
        faction: Option<FactionId>,
    ) -> Result<(), TerritoryError> {
        let r = self
            .regions
            .get_mut(&region)
            .ok_or(TerritoryError::Missing)?;
        if r.definition.protected {
            return Err(TerritoryError::Invalid);
        }
        r.owner = faction;
        r.influence.clear();
        Ok(())
    }
    pub fn tick(
        &mut self,
        now: SimulationTick,
        registry: &AgentRegistry,
        factions: &FactionSystem,
        economy: &EconomySystem,
        max_regions: usize,
    ) -> Vec<TerritoryTransition> {
        self.directives.clear();
        let ownership: BTreeMap<_, _> = self.regions.iter().map(|(r, t)| (*r, t.owner)).collect();
        let counts: BTreeMap<FactionId, usize> = self
            .regions
            .values()
            .filter_map(|t| t.owner)
            .fold(BTreeMap::new(), |mut map, id| {
                *map.entry(id).or_default() += 1;
                map
            });
        let ids: Vec<_> = self.regions.keys().copied().collect();
        let start = self
            .cursor
            .map_or(0, |cursor| ids.partition_point(|id| *id <= cursor));
        let candidates: Vec<_> = if ids.is_empty() {
            Vec::new()
        } else {
            (0..max_regions.min(ids.len()))
                .map(|i| ids[(start + i) % ids.len()])
                .collect()
        };
        if let Some(last) = candidates.last() {
            self.cursor = Some(*last);
        }
        let mut changes = Vec::new();
        for region in candidates {
            let Some(state) = self.regions.get_mut(&region) else {
                continue;
            };
            if state.last_tick >= now {
                continue;
            }
            let delta = now.get().saturating_sub(state.last_tick.get());
            state.last_tick = now;
            let definition = &state.definition;
            let stock = definition.supply_item.and_then(|item| {
                economy
                    .market(region)
                    .and_then(|m| m.stock.get(&item))
                    .copied()
            });
            state.supply_ratio = match (definition.supply_item, stock) {
                (Some(_), Some(q)) if definition.minimum_supply > 0 => {
                    (q as f64 / definition.minimum_supply as f64).min(1.0) as f32
                }
                (Some(_), _) if definition.minimum_supply > 0 => 0.0,
                _ => 1.0,
            };
            let mut stationed = BTreeMap::<FactionId, u32>::new();
            for agent in registry.by_region(region) {
                if let Some(record) = registry.get(agent).filter(|r| r.is_alive()) {
                    if let Some(faction) = record.faction {
                        *stationed.entry(faction).or_default() += 1;
                    }
                }
            }
            if state.supply_ratio < 0.5 {
                if let Some(faction) = state.owner {
                    self.directives.push(StrategyDirective {
                        faction,
                        region,
                        action: StrategicAction::Supply,
                        priority: definition.strategic_value.saturating_mul(2),
                    });
                }
            }
            if definition.peaceful || definition.protected {
                continue;
            }
            let owner = state.owner;
            let defender = owner.and_then(|f| stationed.get(&f)).copied().unwrap_or(0);
            let mut contenders: Vec<_> = stationed
                .iter()
                .filter(|(f, _)| {
                    if owner == Some(**f) {
                        return false;
                    }
                    let policy = factions.policy(**f);
                    policy.is_some_and(|p| {
                        p.expansion
                            && p.military
                            && (counts.get(*f).copied().unwrap_or(0) < p.max_territories as usize)
                            && (owner.is_none() || factions.can_attack(Some(**f), owner))
                            && definition.neighbors.iter().any(|neighbor| {
                                ownership.get(neighbor).copied().flatten() == Some(**f)
                            })
                    })
                })
                .map(|(f, count)| (*f, *count))
                .collect();
            contenders.sort_by_key(|(f, c)| (std::cmp::Reverse(*c), *f));
            if let Some(&(attacker, force)) = contenders.first() {
                if state.cooldown_until > now {
                    continue;
                }
                let pressure = force
                    .saturating_mul(definition.contest_per_agent)
                    .saturating_mul(delta.min(100) as u32);
                // Defenders lose up to half their value if supply is severed.
                let defense = (defender.saturating_mul(definition.contest_per_agent) / 2)
                    .saturating_mul(if state.supply_ratio >= 0.5 { 2 } else { 1 });
                let advance = pressure.saturating_sub(defense);
                let current = state.influence.get(&attacker).copied().unwrap_or(0);
                let value = current
                    .saturating_add(advance)
                    .min(definition.capture_threshold);
                state.influence.insert(attacker, value);
                self.directives.push(StrategyDirective {
                    faction: attacker,
                    region,
                    action: StrategicAction::Capture,
                    priority: definition.strategic_value,
                });
                if let Some(owner) = owner {
                    self.directives.push(StrategyDirective {
                        faction: owner,
                        region,
                        action: StrategicAction::Defend,
                        priority: definition.strategic_value,
                    });
                }
                if value >= definition.capture_threshold {
                    state.owner = Some(attacker);
                    state.influence.clear();
                    state.cooldown_until =
                        SimulationTick::new(now.get().saturating_add(definition.cooldown_ticks));
                    changes.push(TerritoryTransition {
                        region,
                        previous: owner,
                        current: state.owner,
                        at: now,
                    });
                }
            } else {
                for influence in state.influence.values_mut() {
                    *influence = influence.saturating_sub(delta.min(100) as u32);
                }
                state.influence.retain(|_, v| *v > 0);
            }
        }
        changes
    }
    pub fn checkpoint(&self) -> TerritoriesCheckpoint {
        TerritoriesCheckpoint {
            regions: self.regions.values().cloned().collect(),
            cursor: self.cursor,
        }
    }
    pub fn restore(
        saved: TerritoriesCheckpoint,
        now: SimulationTick,
    ) -> Result<Self, TerritoryError> {
        let mut sys = Self::default();
        for state in saved.regions {
            if state.last_tick > now || !state.definition.valid() {
                return Err(TerritoryError::Invalid);
            }
            sys.define(state)?;
        }
        if saved
            .cursor
            .is_some_and(|id| !sys.regions.contains_key(&id))
        {
            return Err(TerritoryError::Invalid);
        }
        sys.cursor = saved.cursor;
        if sys.regions.values().any(|s| {
            s.definition
                .neighbors
                .iter()
                .any(|id| !sys.regions.contains_key(id))
        }) {
            return Err(TerritoryError::Missing);
        }
        Ok(sys)
    }
}
