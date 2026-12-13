use crate::{AgentId, AssetUid, FactionId, RegionId, SquadId, TaskId};
use serde::{Deserialize, Serialize};
use std::sync::Arc;

pub use graphon_simulation::{EntityLifecycle, LifeState, PersistentLife, RepresentationPhase};

pub use graphon_simulation::{AgentIntent, ClaimKey, InventoryItem};
/// Independent persistent loot stash, keyed by its unique deceased source.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct LootRecord {
    pub source: AgentId,
    pub region: RegionId,
    pub position: [f32; 3],
    pub items: Vec<InventoryItem>,
    pub revision: u64,
}

/// Persistent facts mirrored across Online/Offline ownership. The registry is
/// authoritative; a bridge commits this bundle only against the exact
/// AgentRecord revision from which the online copy was produced.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AgentHandoffState {
    pub target: Option<AgentId>,
    pub task: Option<TaskId>,
    pub claim: Option<ClaimKey>,
    pub inventory: Vec<InventoryItem>,
    pub intent: Option<AgentIntent>,
}
impl AgentHandoffState {
    pub fn from_record(record: &AgentRecord) -> Self {
        Self {
            target: record.target,
            task: record.task,
            claim: record.claim,
            inventory: record.inventory.clone(),
            intent: record.intent,
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct AgentRecordWire {
    pub id: AgentId,
    #[serde(default, skip_serializing_if = "crate::SimulationProfile::is_default")]
    pub simulation_profile: crate::SimulationProfile,
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub channel_preferences:
        std::collections::BTreeMap<crate::SimulationChannel, crate::ChannelPreference>,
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
    #[serde(default)]
    pub inventory: Vec<InventoryItem>,
    #[serde(default)]
    pub intent: Option<AgentIntent>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(from = "AgentRecordWire")]
pub struct AgentRecord {
    #[serde(flatten, serialize_with = "serialize_header")]
    header: Arc<graphon_simulation::SimulationEntityHeader>,
    pub archetype: AssetUid,
    pub faction: Option<FactionId>,
    pub squad: Option<SquadId>,
    pub health: f32,
    pub max_health: f32,
    pub target: Option<AgentId>,
    pub task: Option<TaskId>,
    pub claim: Option<ClaimKey>,
    pub inventory: Vec<InventoryItem>,
    pub intent: Option<AgentIntent>,
}

fn serialize_header<S: serde::Serializer>(
    header: &graphon_simulation::SimulationEntityHeader,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    header.serialize(serializer)
}

impl From<AgentRecordWire> for AgentRecord {
    fn from(record: AgentRecordWire) -> Self {
        Self {
            header: Arc::new(graphon_simulation::SimulationEntityHeader {
                id: record.id,
                region: record.region,
                position: record.position,
                simulation_profile: record.simulation_profile,
                channel_preferences: record.channel_preferences,
                lifecycle: record.lifecycle,
                revision: record.revision,
                generation: record.generation,
            }),
            archetype: record.archetype,
            faction: record.faction,
            squad: record.squad,
            health: record.health,
            max_health: record.max_health,
            target: record.target,
            task: record.task,
            claim: record.claim,
            inventory: record.inventory,
            intent: record.intent,
        }
    }
}

impl std::ops::Deref for AgentRecord {
    type Target = graphon_simulation::SimulationEntityHeader;
    fn deref(&self) -> &Self::Target {
        &self.header
    }
}
impl std::ops::DerefMut for AgentRecord {
    fn deref_mut(&mut self) -> &mut Self::Target {
        Arc::make_mut(&mut self.header)
    }
}

impl AgentRecord {
    pub(crate) fn shared_header(&self) -> Arc<graphon_simulation::SimulationEntityHeader> {
        Arc::clone(&self.header)
    }

    pub fn header(&self) -> &graphon_simulation::SimulationEntityHeader {
        &self.header
    }
    pub fn header_mut(&mut self) -> &mut graphon_simulation::SimulationEntityHeader {
        Arc::make_mut(&mut self.header)
    }
    pub fn lifecycle(&self) -> EntityLifecycle {
        self.lifecycle
    }
    pub fn life(&self) -> LifeState {
        self.lifecycle.legacy()
    }
    pub fn is_alive(&self) -> bool {
        self.lifecycle.existence().is_alive()
    }
    pub fn new(id: AgentId, archetype: AssetUid, region: RegionId, max_health: f32) -> Self {
        Self {
            header: Arc::new(graphon_simulation::SimulationEntityHeader::new(id, region)),
            archetype,
            faction: None,
            squad: None,
            health: max_health,
            max_health,
            target: None,
            task: None,
            claim: None,
            inventory: Vec::new(),
            intent: None,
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
    fn persistent_id(&self) -> AgentId {
        self.id
    }
    fn lifecycle(&self) -> EntityLifecycle {
        self.lifecycle
    }
    fn simulation_profile(&self) -> crate::SimulationProfile {
        self.simulation_profile
    }
}

#[cfg(test)]
mod header_tests {
    use super::*;

    #[test]
    fn canonical_header_drives_agent_fields_and_preserves_legacy_yaml() {
        let mut record = AgentRecord::new(
            AgentId::new(1).unwrap(),
            AssetUid::new(2).unwrap(),
            RegionId::new(3).unwrap(),
            100.,
        );
        record.header_mut().region = RegionId::new(4).unwrap();
        record.header_mut().position = [1., 2., 3.];
        record
            .header_mut()
            .begin_transition(RepresentationPhase::Attaching)
            .unwrap();
        assert_eq!(record.region, RegionId::new(4).unwrap());
        assert_eq!(record.position, [1., 2., 3.]);
        assert_eq!(record.life(), LifeState::Activating);
        assert_eq!(record.generation, 1);
        let yaml = serde_yaml_ng::to_string(&record).unwrap();
        assert!(!yaml.contains("header:"));
        assert!(!yaml.contains("simulation_profile:"));
        let restored: AgentRecord = serde_yaml_ng::from_str(&yaml).unwrap();
        assert_eq!(restored, record);
        assert_eq!(restored.header(), record.header());
        assert!(serde_yaml_ng::from_str::<AgentRecord>(&format!(
            "{yaml}\nunexpected_header_field: 1\n"
        ))
        .is_err());
    }
}
