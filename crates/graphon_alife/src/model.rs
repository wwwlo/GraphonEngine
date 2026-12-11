use crate::{AgentId, AssetUid, FactionId, ItemInstanceId, RegionId, SmartObjectId, SquadId, TaskId};
use serde::{Deserialize, Serialize};

pub use graphon_simulation::{EntityLifecycle, PersistentLife, RepresentationPhase, LifeState};

/// A slot within an authored object; the object/slot definition is resolved
/// by the future Smart Object adapter, not by a transient World entity ID.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct ClaimKey {
    pub object: SmartObjectId,
    pub slot: u32,
}

/// Minimal authoritative inventory payload. Transfers/economy build on this
/// without copying item ownership into transient entity representations.
#[derive(Clone,Debug,PartialEq,Eq,Serialize,Deserialize)]
pub struct InventoryItem {pub id:ItemInstanceId,pub asset:AssetUid,pub quantity:u32}
/// Independent persistent loot stash, keyed by its unique deceased source.
#[derive(Clone,Debug,PartialEq,Serialize,Deserialize)]
pub struct LootRecord {
    pub source:AgentId,
    pub region:RegionId,
    pub position:[f32;3],
    pub items:Vec<InventoryItem>,
    pub revision:u64,
}
#[derive(Clone,Copy,Debug,PartialEq,Eq,Serialize,Deserialize)]
pub struct AgentIntent {pub action:AssetUid,pub cursor:u32}

/// Persistent facts mirrored across Online/Offline ownership. The registry is
/// authoritative; a bridge commits this bundle only against the exact
/// AgentRecord revision from which the online copy was produced.
#[derive(Clone,Debug,PartialEq,Eq,Serialize,Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AgentHandoffState {
    pub target:Option<AgentId>,
    pub task:Option<TaskId>,
    pub claim:Option<ClaimKey>,
    pub inventory:Vec<InventoryItem>,
    pub intent:Option<AgentIntent>,
}
impl AgentHandoffState {
    pub fn from_record(record:&AgentRecord)->Self {
        Self{target:record.target,task:record.task,claim:record.claim,inventory:record.inventory.clone(),intent:record.intent}
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AgentRecord {
    pub id: AgentId,
    #[serde(default, skip_serializing_if = "crate::SimulationProfile::is_default")]
    pub simulation_profile: crate::SimulationProfile,
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub channel_preferences: std::collections::BTreeMap<crate::SimulationChannel, crate::ChannelPreference>,
    pub archetype: AssetUid,
    pub region: RegionId,
    pub faction: Option<FactionId>,
    pub squad: Option<SquadId>,
    pub position: [f32; 3],
    pub health: f32,
    pub max_health: f32,
    #[serde(rename = "life")]
    pub(crate) lifecycle: EntityLifecycle,
    pub revision: u64,
    pub generation: u64,
    pub target: Option<AgentId>,
    pub task: Option<TaskId>,
    pub claim: Option<ClaimKey>,
    #[serde(default)] pub inventory:Vec<InventoryItem>,
    #[serde(default)] pub intent:Option<AgentIntent>,
}

impl AgentRecord {
    pub fn lifecycle(&self) -> EntityLifecycle { self.lifecycle }
    pub fn life(&self) -> LifeState { self.lifecycle.legacy() }
    pub fn is_alive(&self) -> bool { self.lifecycle.existence().is_alive() }
    pub fn new(id: AgentId, archetype: AssetUid, region: RegionId, max_health: f32) -> Self {
        Self {
            id,
            simulation_profile: crate::SimulationProfile::default(),
            channel_preferences: Default::default(),
            archetype,
            region,
            faction: None,
            squad: None,
            position: [0.0; 3],
            health: max_health,
            max_health,
            lifecycle: EntityLifecycle::default(),
            revision: 0,
            generation: 0,
            target: None,
            task: None,
            claim: None,
            inventory:Vec::new(),
            intent:None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TransitionToken {
    pub agent: AgentId,
    pub generation: u64,
    pub phase: LifeState,
}

impl graphon_simulation::PersistentEntity for AgentRecord {
    fn persistent_id(&self) -> AgentId { self.id }
    fn lifecycle(&self) -> EntityLifecycle { self.lifecycle }
    fn simulation_profile(&self) -> crate::SimulationProfile { self.simulation_profile }
}