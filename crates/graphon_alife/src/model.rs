use crate::{AgentId, AssetUid, FactionId, RegionId, SmartObjectId, SquadId, TaskId};
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum LifeState {
    Unmaterialized,
    Activating,
    Active,
    Deactivating,
    Dead,
    Removed,
}

impl LifeState {
    pub fn is_alive(self) -> bool {
        !matches!(self, Self::Dead | Self::Removed)
    }
}

/// A slot within an authored object; the object/slot definition is resolved
/// by the future Smart Object adapter, not by a transient World entity ID.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct ClaimKey {
    pub object: SmartObjectId,
    pub slot: u32,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AgentRecord {
    pub id: AgentId,
    pub archetype: AssetUid,
    pub region: RegionId,
    pub faction: Option<FactionId>,
    pub squad: Option<SquadId>,
    pub position: [f32; 3],
    pub health: f32,
    pub max_health: f32,
    pub life: LifeState,
    pub revision: u64,
    pub generation: u64,
    pub target: Option<AgentId>,
    pub task: Option<TaskId>,
    pub claim: Option<ClaimKey>,
}

impl AgentRecord {
    pub fn new(id: AgentId, archetype: AssetUid, region: RegionId, max_health: f32) -> Self {
        Self {
            id,
            archetype,
            region,
            faction: None,
            squad: None,
            position: [0.0; 3],
            health: max_health,
            max_health,
            life: LifeState::Unmaterialized,
            revision: 0,
            generation: 0,
            target: None,
            task: None,
            claim: None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TransitionToken {
    pub agent: AgentId,
    pub generation: u64,
    pub phase: LifeState,
}
