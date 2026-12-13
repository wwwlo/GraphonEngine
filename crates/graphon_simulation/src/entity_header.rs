use crate::{
    ChannelPreference, EntityLifecycle, LifecycleError, PersistentEntity, PersistentEntityId,
    RegionId, RepresentationPhase, SimulationChannel, SimulationProfile,
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// Canonical owner-thread state shared by entity domains; contains no gameplay payload.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SimulationEntityHeader {
    pub id: PersistentEntityId,
    pub region: RegionId,
    pub position: [f32; 3],
    #[serde(default, skip_serializing_if = "SimulationProfile::is_default")]
    pub simulation_profile: SimulationProfile,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub channel_preferences: BTreeMap<SimulationChannel, ChannelPreference>,
    #[serde(rename = "life")]
    pub lifecycle: EntityLifecycle,
    pub revision: u64,
    pub generation: u64,
}

impl SimulationEntityHeader {
    pub fn new(id: PersistentEntityId, region: RegionId) -> Self {
        Self {
            id,
            region,
            position: [0.; 3],
            simulation_profile: SimulationProfile::default(),
            channel_preferences: BTreeMap::new(),
            lifecycle: EntityLifecycle::default(),
            revision: 0,
            generation: 0,
        }
    }

    pub fn begin_transition(&mut self, phase: RepresentationPhase) -> Result<(), LifecycleError> {
        self.lifecycle.begin(&mut self.generation, phase)
    }

    pub fn finish_transition(
        &mut self,
        generation: u64,
        phase: RepresentationPhase,
        success: bool,
    ) -> Result<(), LifecycleError> {
        self.lifecycle
            .finish(self.generation, generation, phase, success)
    }
}

impl PersistentEntity for SimulationEntityHeader {
    fn persistent_id(&self) -> PersistentEntityId {
        self.id
    }
    fn lifecycle(&self) -> EntityLifecycle {
        self.lifecycle
    }
    fn simulation_profile(&self) -> SimulationProfile {
        self.simulation_profile
    }
}

// Immutable header references let gameplay views and evaluation snapshots share
// the canonical record. Mutations publish a new header only after validation.
impl PersistentEntity for std::sync::Arc<SimulationEntityHeader> {
    fn persistent_id(&self) -> PersistentEntityId {
        self.id
    }
    fn lifecycle(&self) -> EntityLifecycle {
        self.lifecycle
    }
    fn simulation_profile(&self) -> SimulationProfile {
        self.simulation_profile
    }
}
