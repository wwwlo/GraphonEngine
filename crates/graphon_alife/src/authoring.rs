//! Scene-owned authoring: serializable references, never persistent runtime
//! records. Editor can validate/preview drafts without starting Play.
use crate::{
    AgentId, AssetUid, FactionId, NavigationGraph, PopulationRule, Portal, PortalId,
    QuestConstraint, RegionDefinition, RegionId, SmartTerrain, SquadId, TerrainId,
};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AlifeAssetType {
    AgentArchetype,
    ActionSet,
    NeedsProfile,
    FactionDefinition,
    EconomyRules,
    WorldSimulationDefinition,
    SmartObject,
    QuestPolicy,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AssetReference {
    pub id: AssetUid,
    pub kind: AlifeAssetType,
    #[serde(default)]
    pub optional: bool,
}
fn default_agent_health() -> f32 {
    100.0
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", content = "data", rename_all = "snake_case")]
pub enum SceneAlifeComponent {
    Agent {
        agent: AgentId,
        archetype: AssetUid,
        region: RegionId,
        #[serde(default)]
        position: [f32; 3],
        #[serde(default = "default_agent_health")]
        max_health: f32,
        #[serde(default)]
        faction: Option<FactionId>,
        #[serde(default)]
        squad: Option<SquadId>,
    },
    Region {
        region: RegionId,
        scene: AssetUid,
    },
    Portal {
        portal: PortalId,
        from: RegionId,
        to: RegionId,
        marker_in: [f32; 3],
        marker_out: [f32; 3],
    },
    SmartTerrain {
        terrain: TerrainId,
        region: RegionId,
        definition: SmartTerrain,
    },
    SmartObject {
        object: crate::SmartObjectId,
        region: RegionId,
        asset: AssetUid,
        capacity: u32,
    },
    PopulationSpawner {
        rule: PopulationRule,
    },
    QuestConstraint {
        quest: AssetUid,
        constraint: QuestConstraint,
        #[serde(default)]
        owner: Option<AgentId>,
        #[serde(default)]
        priority: i32,
        #[serde(default)]
        ttl_ticks: u64,
        #[serde(default)]
        soft: bool,
    },
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SceneAlifeNode {
    pub entity: u64,
    pub component: SceneAlifeComponent,
    #[serde(default)]
    pub tags: BTreeSet<String>,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SceneSimulationEntity {
    pub node_uid: u64,
    pub kind: graphon_simulation::SimulationEntityKind,
    #[serde(
        default,
        skip_serializing_if = "graphon_simulation::SimulationProfile::is_default"
    )]
    pub profile: graphon_simulation::SimulationProfile,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SceneAlifeAuthoring {
    pub version: u32,
    pub scene: AssetUid,
    #[serde(default)]
    pub components: Vec<SceneAlifeNode>,
    #[serde(default)]
    pub assets: Vec<AssetReference>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub simulation_entities: Vec<SceneSimulationEntity>,
}
impl SceneAlifeAuthoring {
    pub const VERSION: u32 = 1;
    pub fn new(scene: AssetUid) -> Self {
        Self {
            version: Self::VERSION,
            scene,
            components: Vec::new(),
            assets: Vec::new(),
            simulation_entities: Vec::new(),
        }
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum AuthoringIssueKind {
    Version,
    DuplicateEntity,
    DuplicatePersistentId,
    MissingAsset,
    WrongAssetKind,
    MissingRegion,
    InvalidPosition,
    InvalidCapacity,
    MissingPortal,
    InvalidTag,
    Disconnected,
    ConflictingConstraint,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AuthoringIssue {
    pub kind: AuthoringIssueKind,
    pub entity: Option<u64>,
    pub detail: String,
}
#[derive(Clone, Debug, Default)]
pub struct AssetCatalog {
    pub known: BTreeMap<AssetUid, AlifeAssetType>,
    pub tag_dictionary: BTreeSet<String>,
    pub allowed_scenes: BTreeSet<AssetUid>,
}
#[derive(Clone, Debug)]
pub struct AuthoringDiagnostics {
    pub issues: Vec<AuthoringIssue>,
    pub scene_count: usize,
    pub region_count: usize,
    pub agent_count: usize,
    pub portal_count: usize,
}
impl AuthoringDiagnostics {
    pub fn valid(&self) -> bool {
        self.issues.is_empty()
    }
}
impl SceneAlifeAuthoring {
    pub fn validate(
        &self,
        catalog: &AssetCatalog,
        graph: Option<&NavigationGraph>,
    ) -> AuthoringDiagnostics {
        let mut issues = Vec::new();
        let mut push = |kind, entity: Option<u64>, detail: &str| {
            issues.push(AuthoringIssue {
                kind,
                entity,
                detail: detail.to_owned(),
            });
        };
        if self.version != Self::VERSION {
            push(
                AuthoringIssueKind::Version,
                None,
                "unsupported scene authoring version",
            );
        }
        if !catalog.allowed_scenes.is_empty() && !catalog.allowed_scenes.contains(&self.scene) {
            push(
                AuthoringIssueKind::MissingAsset,
                None,
                "scene UID is not mounted",
            );
        }
        let mut seen_entities = BTreeSet::new();
        let mut ids = BTreeSet::<(&'static str, u64)>::new();
        let mut regions = BTreeSet::new();
        for n in &self.components {
            if n.entity == 0 || !seen_entities.insert(n.entity) {
                push(
                    AuthoringIssueKind::DuplicateEntity,
                    Some(n.entity),
                    "duplicate/zero scene entity ID",
                );
            }
            if n.tags.iter().any(|tag| {
                tag.is_empty() || tag.len() > 128 || !catalog.tag_dictionary.contains(tag)
            }) {
                push(
                    AuthoringIssueKind::InvalidTag,
                    Some(n.entity),
                    "unknown or invalid tag",
                );
            }
            let (kind, id) = match &n.component {
                SceneAlifeComponent::Agent { agent, .. } => ("agent", agent.get()),
                SceneAlifeComponent::Region { region, .. } => {
                    regions.insert(*region);
                    ("region", region.get())
                }
                SceneAlifeComponent::Portal { portal, .. } => ("portal", portal.get()),
                SceneAlifeComponent::SmartTerrain { terrain, .. } => ("terrain", terrain.get()),
                SceneAlifeComponent::SmartObject { object, .. } => ("object", object.get()),
                SceneAlifeComponent::PopulationSpawner { rule } => ("spawner", rule.id.get()),
                // Multiple constraints may legitimately belong to the same quest.
                SceneAlifeComponent::QuestConstraint { .. } => ("quest-rule", n.entity),
            };
            if !ids.insert((kind, id)) {
                push(
                    AuthoringIssueKind::DuplicatePersistentId,
                    Some(n.entity),
                    "duplicate persistent UID",
                );
            }
        }
        let mut simulation_nodes = BTreeSet::new();
        for entity in &self.simulation_entities {
            if entity.node_uid == 0
                || !simulation_nodes.insert(entity.node_uid)
                || self.components.iter().any(|n| {
                    n.entity == entity.node_uid
                        && matches!(n.component, SceneAlifeComponent::Agent { .. })
                })
            {
                push(
                    AuthoringIssueKind::DuplicateEntity,
                    Some(entity.node_uid),
                    "duplicate/zero simulation entity node",
                );
            }
            if entity.kind == graphon_simulation::SimulationEntityKind::Npc {
                push(
                    AuthoringIssueKind::WrongAssetKind,
                    Some(entity.node_uid),
                    "NPC must use the authored Agent component",
                );
            }
        }
        for reference in &self.assets {
            if !reference.optional && !catalog.known.contains_key(&reference.id) {
                push(
                    AuthoringIssueKind::MissingAsset,
                    None,
                    "unresolved asset UID",
                );
            } else if catalog
                .known
                .get(&reference.id)
                .is_some_and(|kind| *kind != reference.kind)
            {
                push(
                    AuthoringIssueKind::WrongAssetKind,
                    None,
                    "asset UID references wrong type",
                );
            }
        }
        let have_region = |region: &RegionId| {
            regions.contains(region) || graph.is_some_and(|graph| graph.region(*region).is_some())
        };
        for n in &self.components {
            let eid = Some(n.entity);
            match &n.component {
                SceneAlifeComponent::Agent {
                    region,
                    archetype,
                    position,
                    max_health,
                    ..
                } => {
                    if position.iter().any(|v| !v.is_finite())
                        || !max_health.is_finite()
                        || *max_health <= 0.0
                    {
                        push(
                            AuthoringIssueKind::InvalidPosition,
                            eid,
                            "invalid NPC position/health",
                        );
                    }
                    if !have_region(region) {
                        push(
                            AuthoringIssueKind::MissingRegion,
                            eid,
                            "agent region missing",
                        )
                    }
                    if catalog.known.get(archetype) != Some(&AlifeAssetType::AgentArchetype) {
                        push(
                            AuthoringIssueKind::MissingAsset,
                            eid,
                            "agent archetype UID missing",
                        );
                    }
                }
                SceneAlifeComponent::Region { scene, .. } => {
                    if !catalog.allowed_scenes.contains(scene) && !catalog.allowed_scenes.is_empty()
                    {
                        push(
                            AuthoringIssueKind::MissingAsset,
                            eid,
                            "region scene asset missing",
                        );
                    }
                }
                SceneAlifeComponent::Portal {
                    from,
                    to,
                    marker_in,
                    marker_out,
                    ..
                } => {
                    if !have_region(from) || !have_region(to) {
                        push(
                            AuthoringIssueKind::MissingRegion,
                            eid,
                            "portal endpoint missing",
                        );
                    }
                    if from == to
                        || marker_in
                            .iter()
                            .chain(marker_out.iter())
                            .any(|x| !x.is_finite())
                    {
                        push(
                            AuthoringIssueKind::InvalidPosition,
                            eid,
                            "invalid portal markers",
                        );
                    }
                }
                SceneAlifeComponent::SmartTerrain {
                    terrain,
                    region,
                    definition,
                } => {
                    if *terrain != definition.id
                        || *region != definition.region
                        || !have_region(region)
                    {
                        push(
                            AuthoringIssueKind::MissingRegion,
                            eid,
                            "terrain reference mismatch",
                        )
                    }
                    if definition.jobs.is_empty() || definition.jobs.iter().any(|j| j.capacity == 0)
                    {
                        push(
                            AuthoringIssueKind::InvalidCapacity,
                            eid,
                            "empty terrain or zero capacity",
                        );
                    }
                }
                SceneAlifeComponent::SmartObject {
                    region,
                    capacity,
                    asset,
                    ..
                } => {
                    if !have_region(region) {
                        push(
                            AuthoringIssueKind::MissingRegion,
                            eid,
                            "object region missing",
                        )
                    }
                    if *capacity == 0 {
                        push(
                            AuthoringIssueKind::InvalidCapacity,
                            eid,
                            "zero object capacity",
                        )
                    }
                    if catalog.known.get(asset) != Some(&AlifeAssetType::SmartObject) {
                        push(
                            AuthoringIssueKind::MissingAsset,
                            eid,
                            "object asset UID missing",
                        );
                    }
                }
                SceneAlifeComponent::PopulationSpawner { rule } => {
                    if !have_region(&rule.region) {
                        push(
                            AuthoringIssueKind::MissingRegion,
                            eid,
                            "spawner region missing",
                        )
                    }
                    if !rule.valid() {
                        push(
                            AuthoringIssueKind::InvalidCapacity,
                            eid,
                            "invalid population profile",
                        )
                    }
                }
                SceneAlifeComponent::QuestConstraint {
                    owner, ttl_ticks, ..
                } => {
                    if owner.is_none() || *ttl_ticks == 0 {
                        push(
                            AuthoringIssueKind::ConflictingConstraint,
                            eid,
                            "quest requires owner AgentId and non-zero TTL",
                        );
                    }
                }
            }
        }
        AuthoringDiagnostics {
            issues,
            scene_count: 1,
            region_count: regions.len(),
            agent_count: self
                .components
                .iter()
                .filter(|n| matches!(n.component, SceneAlifeComponent::Agent { .. }))
                .count(),
            portal_count: self
                .components
                .iter()
                .filter(|n| matches!(n.component, SceneAlifeComponent::Portal { .. }))
                .count(),
        }
    }
}
/// Generates a predictable preview graph; does not mutate live navigation.
pub fn authoring_graph(
    scenes: &[SceneAlifeAuthoring],
    template: &[Portal],
) -> Result<NavigationGraph, Vec<AuthoringIssue>> {
    let mut regions = Vec::new();
    let mut portals = template.to_vec();
    for scene in scenes {
        for node in &scene.components {
            match &node.component {
                SceneAlifeComponent::Region { region, scene } => regions.push(RegionDefinition {
                    id: *region,
                    scene: *scene,
                }),
                SceneAlifeComponent::Portal {
                    portal,
                    from,
                    to,
                    marker_in,
                    marker_out,
                } => {
                    if !portals.iter().any(|p| p.id == *portal) {
                        portals.push(Portal {
                            id: *portal,
                            from: *from,
                            to: *to,
                            entry: *marker_in,
                            exit: *marker_out,
                            travel_ticks: 10,
                            allowed_classes: u64::MAX,
                            danger_cost: 0,
                            open: true,
                        });
                    }
                }
                _ => {}
            }
        }
    }
    NavigationGraph::from_definitions(regions, portals).map_err(|error| {
        vec![AuthoringIssue {
            kind: AuthoringIssueKind::Disconnected,
            entity: None,
            detail: format!("{error:?}"),
        }]
    })
}
