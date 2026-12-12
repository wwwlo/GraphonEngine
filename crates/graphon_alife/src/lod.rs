use crate::{AgentId, RegionId, SimulationTick};
pub use graphon_simulation::{
    ChannelDecision, ChannelInput, ChannelLodCheckpoint, ChannelLodConfig, ChannelLodManager,
    ChannelLodPolicy, ChannelPlan, ChannelPreference, SimulationChannel,
};
pub use graphon_simulation::{
    LodReason, PersistentEntityId, SimulationLod as AiLod, SimulationLodConfig as LodConfig,
    SimulationProfile,
};
use graphon_simulation::{
    SimulationLodDecision, SimulationLodInput, SimulationLodManager, SimulationLodState,
};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Copy, Debug)]
pub struct LodInput {
    pub agent: AgentId,
    pub distance: f32,
    pub resident: bool,
    pub critical: bool,
    pub visible: bool,
    pub audible: bool,
    pub override_lod: Option<AiLod>,
}
#[derive(Clone, Copy, Debug)]
pub struct LodDecision {
    pub agent: AgentId,
    pub previous: AiLod,
    pub desired: AiLod,
    pub reason: LodReason,
}
#[derive(Clone, Copy, Debug)]
pub struct LodAssessment {
    pub decision: LodDecision,
    pub allowed: bool,
}
#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
pub struct LodState {
    pub agent: AgentId,
    pub lod: AiLod,
    pub changed: SimulationTick,
}

impl From<SimulationLodDecision> for LodDecision {
    fn from(d: SimulationLodDecision) -> Self {
        Self {
            agent: d.entity,
            previous: d.previous,
            desired: d.desired,
            reason: d.reason,
        }
    }
}
/// Legacy A-Life adapter; policy and transition state belong to the shared core.
#[derive(Default)]
pub struct LodController {
    core: SimulationLodManager,
}
impl LodController {
    pub fn checkpoint(&self) -> Vec<LodState> {
        self.core
            .checkpoint()
            .into_iter()
            .map(|s| LodState {
                agent: s.entity,
                lod: s.lod,
                changed: SimulationTick::new(s.changed),
            })
            .collect()
    }
    pub fn restore(states: Vec<LodState>) -> Option<Self> {
        let core = SimulationLodManager::restore(
            states
                .into_iter()
                .map(|s| SimulationLodState {
                    entity: s.agent,
                    lod: s.lod,
                    changed: s.changed.get(),
                })
                .collect(),
        )?;
        Some(Self { core })
    }
    pub fn tracked(&self) -> impl Iterator<Item = AgentId> + '_ {
        self.core.tracked()
    }
    pub fn current(&self, id: AgentId) -> AiLod {
        self.core.current(id)
    }
    pub fn confirm(&mut self, id: AgentId, lod: AiLod, tick: SimulationTick) {
        self.core.confirm(id, lod, tick.get())
    }
    pub fn forget(&mut self, id: AgentId) {
        self.core.forget(id)
    }
    pub fn assess(
        &self,
        config: LodConfig,
        tick: SimulationTick,
        inputs: &[LodInput],
    ) -> Vec<LodAssessment> {
        let inputs: Vec<_> = inputs
            .iter()
            .map(|i| SimulationLodInput {
                entity: i.agent,
                distance: i.distance,
                resident: i.resident,
                critical: i.critical,
                visible: i.visible,
                audible: i.audible,
                override_lod: i.override_lod,
            })
            .collect();
        self.core
            .assess_owned(config, tick.get(), inputs)
            .into_iter()
            .map(|a| LodAssessment {
                decision: a.decision.into(),
                allowed: a.allowed,
            })
            .collect()
    }
    pub fn classify(
        &self,
        config: LodConfig,
        tick: SimulationTick,
        inputs: &[LodInput],
    ) -> Vec<LodDecision> {
        self.assess(config, tick, inputs)
            .into_iter()
            .filter(|a| a.allowed)
            .map(|a| a.decision)
            .collect()
    }
}
/// Region-local spatial cells. The owner updates only moved agents.
#[derive(Default)]
pub struct AgentSpatialIndex {
    cells: BTreeMap<(RegionId, i32, i32), BTreeSet<AgentId>>,
    locations: BTreeMap<AgentId, (RegionId, i32, i32)>,
}
impl AgentSpatialIndex {
    const CELL: f32 = 64.;
    fn cell(region: RegionId, p: [f32; 3]) -> (RegionId, i32, i32) {
        (
            region,
            (p[0] / Self::CELL).floor() as i32,
            (p[2] / Self::CELL).floor() as i32,
        )
    }
    pub fn remove(&mut self, id: AgentId) {
        if let Some(key) = self.locations.remove(&id) {
            if let Some(ids) = self.cells.get_mut(&key) {
                ids.remove(&id);
                if ids.is_empty() {
                    self.cells.remove(&key);
                }
            }
        }
    }
    pub fn update(&mut self, id: AgentId, region: RegionId, p: [f32; 3]) {
        if p.iter().any(|v| !v.is_finite()) {
            return;
        }
        let key = Self::cell(region, p);
        if self.locations.get(&id) == Some(&key) {
            return;
        }
        self.remove(id);
        self.locations.insert(id, key);
        self.cells.entry(key).or_default().insert(id);
    }
    pub fn query(&self, region: RegionId, p: [f32; 3], radius: f32) -> Vec<AgentId> {
        if !radius.is_finite() || radius < 0. || p.iter().any(|v| !v.is_finite()) {
            return Vec::new();
        }
        let (_, min_x, min_z) = Self::cell(region, [p[0] - radius, 0., p[2] - radius]);
        let (_, max_x, max_z) = Self::cell(region, [p[0] + radius, 0., p[2] + radius]);
        self.cells
            .range((region, min_x, i32::MIN)..=(region, max_x, i32::MAX))
            .filter(|((_, _, z), _)| *z >= min_z && *z <= max_z)
            .flat_map(|(_, ids)| ids.iter().copied())
            .collect()
    }
}

#[cfg(test)]
mod four_level_tests {
    use super::*;
    #[test]
    fn four_levels_and_legacy_event_migration() {
        let config: LodConfig = serde_yaml_ng::from_str(
            "full: 22\nreduced: 32\nstrategic: 110\nevent: 180\nhysteresis: 4\n",
        )
        .unwrap();
        assert!(config.valid());
        assert!(!serde_yaml_ng::to_string(&config)
            .unwrap()
            .contains("event:"));
        assert_eq!(
            serde_yaml_ng::from_str::<AiLod>("Event").unwrap(),
            AiLod::Strategic
        );
        let id = AgentId::new(1).unwrap();
        let lod = LodController::default();
        for (distance, expected) in [
            (0., AiLod::Full),
            (25., AiLod::Reduced),
            (60., AiLod::Abstract),
            (1000., AiLod::Strategic),
        ] {
            let input = LodInput {
                agent: id,
                distance,
                resident: true,
                critical: false,
                visible: false,
                audible: false,
                override_lod: None,
            };
            assert_eq!(
                lod.assess(config, SimulationTick::new(1), &[input])[0]
                    .decision
                    .desired,
                expected
            );
        }
    }
}
