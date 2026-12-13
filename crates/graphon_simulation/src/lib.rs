//! Engine-independent simulation LOD. Representation changes are confirmed by callers.
#![forbid(unsafe_code)]
mod job_graph;
pub use job_graph::*;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::num::NonZeroU64;

/// Stable identity in the persistent simulation domain, not a transient scene handle.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct PersistentEntityId(NonZeroU64);
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InvalidEntityId;
impl std::fmt::Display for InvalidEntityId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("persistent entity ID must be nonzero")
    }
}
impl std::error::Error for InvalidEntityId {}
impl PersistentEntityId {
    pub fn new(raw: u64) -> Result<Self, InvalidEntityId> {
        NonZeroU64::new(raw).map(Self).ok_or(InvalidEntityId)
    }
    pub const fn get(self) -> u64 {
        self.0.get()
    }
}
impl TryFrom<u64> for PersistentEntityId {
    type Error = InvalidEntityId;
    fn try_from(raw: u64) -> Result<Self, Self::Error> {
        Self::new(raw)
    }
}
/// Simulation cadence for any persistent entity. Zero intervals are invalid.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct SimulationProfile {
    pub full_micros: NonZeroU64,
    pub reduced_micros: NonZeroU64,
    pub abstract_micros: NonZeroU64,
    pub strategic_micros: NonZeroU64,
}
impl Default for SimulationProfile {
    fn default() -> Self {
        Self {
            full_micros: NonZeroU64::new(100_000).unwrap(),
            reduced_micros: NonZeroU64::new(200_000).unwrap(),
            abstract_micros: NonZeroU64::new(1_000_000).unwrap(),
            strategic_micros: NonZeroU64::new(10_000_000).unwrap(),
        }
    }
}
impl SimulationProfile {
    pub fn is_default(&self) -> bool {
        *self == Self::default()
    }
    pub fn interval_ticks(self, lod: SimulationLod, tick_micros: u64) -> u64 {
        let micros = match lod {
            SimulationLod::Full => self.full_micros,
            SimulationLod::Reduced => self.reduced_micros,
            SimulationLod::Abstract => self.abstract_micros,
            SimulationLod::Strategic => self.strategic_micros,
        };
        micros.get().div_ceil(tick_micros.max(1)).max(1)
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum SimulationLod {
    Full,
    Reduced,
    Abstract,
    #[serde(alias = "Event")]
    Strategic,
}
pub const fn lod_index(lod: SimulationLod) -> usize {
    match lod {
        SimulationLod::Full => 0,
        SimulationLod::Reduced => 1,
        SimulationLod::Abstract => 2,
        SimulationLod::Strategic => 3,
    }
}
impl SimulationLod {
    pub fn online(self) -> bool {
        matches!(self, Self::Full | Self::Reduced)
    }
    pub fn interval_ticks(self, tick_micros: u64) -> u64 {
        SimulationProfile::default().interval_ticks(self, tick_micros)
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LodReason {
    Distance,
    Critical,
    Visible,
    Audible,
    Override,
    NotResident,
    Budget,
    Hysteresis,
    Dwell,
    ChangeBudget,
}
#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct SimulationLodConfig {
    pub full: f32,
    pub reduced: f32,
    pub strategic: f32,
    #[serde(rename = "event", skip_serializing)]
    _legacy_event: Option<f32>,
    pub hysteresis: f32,
    pub dwell_ticks: u64,
    pub max_online: usize,
    pub max_changes: usize,
}
impl Default for SimulationLodConfig {
    fn default() -> Self {
        Self {
            full: 50.,
            reduced: 100.,
            strategic: 500.,
            _legacy_event: None,
            hysteresis: 10.,
            dwell_ticks: 5,
            max_online: 64,
            max_changes: 8,
        }
    }
}
impl SimulationLodConfig {
    pub fn valid(self) -> bool {
        [self.full, self.reduced, self.strategic, self.hysteresis]
            .iter()
            .all(|n| n.is_finite() && *n >= 0.)
            && self.full < self.reduced
            && self.reduced < self.strategic
            && self.hysteresis < self.full
            && self.max_online > 0
            && self.max_changes > 0
    }
}
#[derive(Clone, Copy, Debug)]
pub struct SimulationLodInput {
    pub entity: PersistentEntityId,
    pub distance: f32,
    pub resident: bool,
    pub critical: bool,
    pub visible: bool,
    pub audible: bool,
    pub override_lod: Option<SimulationLod>,
}
#[derive(Clone, Copy, Debug)]
pub struct SimulationLodDecision {
    pub entity: PersistentEntityId,
    pub previous: SimulationLod,
    pub desired: SimulationLod,
    pub reason: LodReason,
}
#[derive(Clone, Copy, Debug)]
pub struct SimulationLodAssessment {
    pub decision: SimulationLodDecision,
    pub allowed: bool,
}
#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
pub struct SimulationLodState {
    pub entity: PersistentEntityId,
    pub lod: SimulationLod,
    pub changed: u64,
}
#[derive(Default)]
pub struct SimulationLodManager {
    states: BTreeMap<PersistentEntityId, (SimulationLod, u64)>,
}
impl SimulationLodManager {
    pub fn checkpoint(&self) -> Vec<SimulationLodState> {
        self.states
            .iter()
            .map(|(entity, (lod, changed))| SimulationLodState {
                entity: *entity,
                lod: *lod,
                changed: *changed,
            })
            .collect()
    }
    pub fn restore(states: Vec<SimulationLodState>) -> Option<Self> {
        let mut c = Self::default();
        for s in states {
            if c.states.insert(s.entity, (s.lod, s.changed)).is_some() {
                return None;
            }
        }
        Some(c)
    }
    pub fn tracked(&self) -> impl Iterator<Item = PersistentEntityId> + '_ {
        self.states
            .iter()
            .filter(|(_, s)| s.0 != SimulationLod::Strategic)
            .map(|(id, _)| *id)
    }
    pub fn current(&self, id: PersistentEntityId) -> SimulationLod {
        self.states
            .get(&id)
            .map_or(SimulationLod::Strategic, |s| s.0)
    }
    /// Commit only after the presentation adapter confirms the transition.
    pub fn confirm(&mut self, id: PersistentEntityId, lod: SimulationLod, tick: u64) {
        if self.current(id) != lod {
            self.states.insert(id, (lod, tick));
        }
    }
    pub fn forget(&mut self, id: PersistentEntityId) {
        self.states.remove(&id);
    }
    pub fn assess(
        &self,
        config: SimulationLodConfig,
        tick: u64,
        inputs: &[SimulationLodInput],
    ) -> Vec<SimulationLodAssessment> {
        self.assess_owned(config, tick, inputs.to_vec())
    }
    pub fn assess_owned(
        &self,
        config: SimulationLodConfig,
        tick: u64,
        mut candidates: Vec<SimulationLodInput>,
    ) -> Vec<SimulationLodAssessment> {
        if !config.valid() {
            return Vec::new();
        }
        candidates.sort_by(|a, b| {
            b.critical
                .cmp(&a.critical)
                .then_with(|| b.visible.cmp(&a.visible))
                .then_with(|| b.audible.cmp(&a.audible))
                .then_with(|| a.distance.total_cmp(&b.distance))
                .then_with(|| a.entity.cmp(&b.entity))
        });
        let mut online = self.states.values().filter(|s| s.0.online()).count();
        let mut changes = 0usize;
        let mut result = Vec::new();
        let mut seen = BTreeSet::new();
        for input in candidates {
            if !seen.insert(input.entity) || !input.distance.is_finite() || input.distance < 0. {
                continue;
            }
            let previous = self.current(input.entity);
            let d = input.distance;
            let raw = if d <= config.full {
                SimulationLod::Full
            } else if d <= config.reduced {
                SimulationLod::Reduced
            } else if d <= config.strategic {
                SimulationLod::Abstract
            } else {
                SimulationLod::Strategic
            };
            let h = if previous.online() {
                config.hysteresis
            } else {
                0.
            };
            let mut desired = if d
                <= config.full
                    + if previous == SimulationLod::Full {
                        h
                    } else {
                        0.
                    } {
                SimulationLod::Full
            } else if d <= config.reduced + h {
                SimulationLod::Reduced
            } else if d <= config.strategic {
                SimulationLod::Abstract
            } else {
                SimulationLod::Strategic
            };
            let mut reason = if desired == previous && raw != previous {
                LodReason::Hysteresis
            } else {
                LodReason::Distance
            };
            if input.critical {
                desired = SimulationLod::Full;
                reason = LodReason::Critical;
            } else if input.visible {
                desired = SimulationLod::Full;
                reason = LodReason::Visible;
            } else if input.audible {
                desired = SimulationLod::Full;
                reason = LodReason::Audible;
            } else if let Some(lod) = input.override_lod {
                desired = lod;
                reason = LodReason::Override;
            }
            if desired.online() && !input.resident {
                desired = SimulationLod::Abstract;
                reason = LodReason::NotResident;
            }
            if !input.critical
                && !input.visible
                && !input.audible
                && desired.online()
                && !previous.online()
                && online >= config.max_online
            {
                desired = SimulationLod::Abstract;
                reason = LodReason::Budget;
            }
            let mut allowed = desired != previous;
            if allowed
                && !input.critical
                && !input.visible
                && !input.audible
                && reason != LodReason::NotResident
                && self
                    .states
                    .get(&input.entity)
                    .is_some_and(|s| tick.saturating_sub(s.1) < config.dwell_ticks)
            {
                allowed = false;
                reason = LodReason::Dwell;
            }
            if allowed && changes >= config.max_changes {
                allowed = false;
                reason = LodReason::ChangeBudget;
            }
            if allowed {
                changes += 1;
                if desired.online() && !previous.online() {
                    online += 1;
                } else if previous.online() && !desired.online() {
                    online = online.saturating_sub(1);
                }
            }
            result.push(SimulationLodAssessment {
                decision: SimulationLodDecision {
                    entity: input.entity,
                    previous,
                    desired,
                    reason,
                },
                allowed,
            });
        }
        result
    }
    pub fn classify(
        &self,
        config: SimulationLodConfig,
        tick: u64,
        inputs: &[SimulationLodInput],
    ) -> Vec<SimulationLodDecision> {
        self.assess(config, tick, inputs)
            .into_iter()
            .filter(|a| a.allowed)
            .map(|a| a.decision)
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn input(id: u64, distance: f32) -> SimulationLodInput {
        SimulationLodInput {
            entity: PersistentEntityId::new(id).unwrap(),
            distance,
            resident: true,
            critical: false,
            visible: false,
            audible: false,
            override_lod: None,
        }
    }
    #[test]
    fn stable_identity_roundtrip_and_zero_rejection() {
        let id = PersistentEntityId::new(u64::MAX).unwrap();
        assert_eq!(
            serde_yaml_ng::from_str::<PersistentEntityId>(&serde_yaml_ng::to_string(&id).unwrap())
                .unwrap(),
            id
        );
        assert!(PersistentEntityId::new(0).is_err());
        assert!(serde_yaml_ng::from_str::<PersistentEntityId>("0").is_err());
    }
    #[test]
    fn profiles_preserve_default_cadence_and_support_custom_intervals() {
        let p = SimulationProfile::default();
        for (lod, ticks) in [
            (SimulationLod::Full, 1),
            (SimulationLod::Reduced, 2),
            (SimulationLod::Abstract, 10),
            (SimulationLod::Strategic, 100),
        ] {
            assert_eq!(p.interval_ticks(lod, 100_000), ticks);
            assert_eq!(lod.interval_ticks(100_000), ticks);
        }
        let custom: SimulationProfile = serde_yaml_ng::from_str("full_micros: 125000").unwrap();
        assert_eq!(custom.interval_ticks(SimulationLod::Full, 100_000), 2);
        assert_eq!(custom.interval_ticks(SimulationLod::Full, u64::MAX), 1);
        assert!(serde_yaml_ng::from_str::<SimulationProfile>("full_micros: 0").is_err());
    }
    #[test]
    fn four_levels_and_confirmation_preserve_identity() {
        let mut manager = SimulationLodManager::default();
        let cfg = SimulationLodConfig::default();
        let entity = input(7, 0.).entity;
        for (tick, distance, lod) in [
            (10, 0., SimulationLod::Full),
            (20, 75., SimulationLod::Reduced),
            (30, 250., SimulationLod::Abstract),
            (40, 1000., SimulationLod::Strategic),
        ] {
            let previous = manager.current(entity);
            let d = manager.classify(cfg, tick, &[input(7, distance)])[0];
            assert_eq!(d.entity, entity);
            assert_eq!(d.desired, lod);
            assert_eq!(manager.current(entity), previous);
            manager.confirm(entity, lod, tick);
            assert_eq!(manager.current(entity), lod);
            assert_eq!(manager.checkpoint()[0].entity, entity);
        }
        let state = manager.checkpoint();
        assert_eq!(
            SimulationLodManager::restore(state.clone())
                .unwrap()
                .current(entity),
            SimulationLod::Strategic
        );
        assert!(SimulationLodManager::restore(vec![state[0], state[0]]).is_none());
        assert_eq!(
            serde_yaml_ng::from_str::<SimulationLod>("Event").unwrap(),
            SimulationLod::Strategic
        );
    }
    #[test]
    fn residency_and_budget_apply_to_generic_entities() {
        let manager = SimulationLodManager::default();
        let mut cfg = SimulationLodConfig::default();
        cfg.max_online = 1;
        let mut remote = input(3, 0.);
        remote.resident = false;
        let results = manager.assess(cfg, 10, &[input(2, 20.), remote, input(1, 10.)]);
        assert_eq!(results[0].decision.reason, LodReason::NotResident);
        assert_eq!(results[1].decision.entity, input(1, 10.).entity);
        assert_eq!(results[1].decision.desired, SimulationLod::Full);
        assert_eq!(results[2].decision.reason, LodReason::Budget);
    }
}

mod lifecycle;
pub use lifecycle::*;

mod entity_registry;
pub use entity_registry::*;
mod scene_entities;
pub use scene_entities::*;
mod entity_header;
pub use entity_header::*;

mod representation;
pub use representation::*;
mod system;
pub use system::*;
mod subsystem;
pub use subsystem::*;
mod epoch;
pub use epoch::*;

mod channels;
pub use channels::*;

mod error;
pub use error::*;
mod identity;
pub use identity::*;

mod gameplay;
pub use gameplay::*;
mod actions;
pub use actions::*;

mod scheduler;
pub use scheduler::*;

mod residency;
pub use residency::*;

mod streaming;
pub use streaming::*;

mod debugger;
pub use debugger::*;

mod config;
pub use config::*;
