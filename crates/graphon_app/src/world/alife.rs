//! World host for simulation services and A-Life gameplay.
use super::*;
use graphon_alife::*;
pub use graphon_navigation::bake_region_portals;
use graphon_navigation::{
    choose_online_detour, horizontal, start_paths, OnlineNeighbour, OnlinePath,
};
use graphon_simulation::{PersistentEntity, SimulationEntityKind};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::time::Duration;
#[path = "alife_inspector.rs"]
mod inspector;
pub use inspector::*;
#[path = "alife_physics.rs"]
mod physics_lod;
pub use physics_lod::SuspendedPhysics;
#[path = "alife_animation.rs"]
mod animation_lod;
pub use animation_lod::SuspendedAnimation;
#[path = "alife_rendering.rs"]
mod rendering_lod;
use rendering_lod::rendering_key;
#[path = "alife_audio.rs"]
mod audio_lod;
pub use audio_lod::SuspendedLoopClock;
#[path = "alife_behavior.rs"]
mod behavior_lod;
pub use behavior_lod::SuspendedBehavior;
#[path = "alife_navigation.rs"]
mod navigation_lod;
#[path = "alife_perception.rs"]
mod perception_lod;
#[path = "alife_render_quality.rs"]
mod render_quality;
use render_quality::MeshQualityCache;
#[path = "alife_billboard.rs"]
mod billboard_lod;
#[path = "alife_subsystem_budgets.rs"]
mod subsystem_budgets;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct AgentPresentation {
    pub critical: bool,
    pub root_height: f32,
    pub health_variable: Option<String>,
    /// Graph driver owns movement; otherwise the character controller owns
    /// movement when there is no authored graph attached to the root.
    pub route_goal_variable: Option<String>,
    pub route_active_variable: Option<String>,
    /// Required together with route_goal_variable for graph-driven travel.
    /// A-Life writes the canonical Online/Offline speed in metres/second.
    pub route_speed_variable: Option<String>,
    /// Optional stable AgentId mirror for authored Behavior graphs.
    pub agent_id_variable: Option<String>,
    /// Optional revisioned YAML mirror of target/task/claim/inventory/intent.
    pub handoff_variable: Option<String>,
    pub speed_mps: f32,
    pub capsule_radius: f32,
    pub capsule_half_height: f32,
}
impl Default for AgentPresentation {
    fn default() -> Self {
        Self {
            critical: false,
            root_height: 0.,
            health_variable: Some("hp".into()),
            route_goal_variable: None,
            route_active_variable: None,
            route_speed_variable: None,
            agent_id_variable: None,
            handoff_variable: None,
            speed_mps: 2.,
            capsule_radius: 0.3,
            capsule_half_height: 0.6,
        }
    }
}
impl AgentPresentation {
    fn valid(&self) -> bool {
        let name = |v: &Option<String>| v.as_ref().is_none_or(|s| !s.trim().is_empty());
        [
            self.root_height,
            self.speed_mps,
            self.capsule_radius,
            self.capsule_half_height,
        ]
        .iter()
        .all(|n| n.is_finite() && *n >= 0.)
            && self.speed_mps > 0.
            && self.capsule_radius > 0.
            && name(&self.health_variable)
            && name(&self.route_goal_variable)
            && name(&self.route_active_variable)
            && name(&self.route_speed_variable)
            && self.route_goal_variable.is_some() == self.route_speed_variable.is_some()
            && name(&self.agent_id_variable)
            && name(&self.handoff_variable)
    }
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct AgentHandoffPacket {
    revision: u64,
    base: AgentHandoffState,
    state: AgentHandoffState,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RegionStreamingPolicy {
    pub region: RegionId,
    pub min: [f32; 3],
    pub max: [f32; 3],
    pub load_distance: f32,
    pub unload_distance: f32,
}
impl RegionStreamingPolicy {
    fn valid(&self) -> bool {
        self.min
            .iter()
            .chain(self.max.iter())
            .all(|n| n.is_finite())
            && (0..3).all(|i| self.min[i] <= self.max[i])
            && self.load_distance.is_finite()
            && self.unload_distance.is_finite()
            && self.load_distance >= 0.
            && self.unload_distance > self.load_distance
    }
    fn distance(&self, point: Vec3) -> f32 {
        let p = point.to_array();
        (0..3)
            .map(|i| {
                let d = (self.min[i] - p[i]).max(p[i] - self.max[i]).max(0.);
                d * d
            })
            .sum::<f32>()
            .sqrt()
    }
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AlifeAgentDefinition {
    pub id: AgentId,
    #[serde(default, skip_serializing_if = "SimulationProfile::is_default")]
    pub simulation_profile: SimulationProfile,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub channel_preferences: BTreeMap<SimulationChannel, ChannelPreference>,
    pub prefab: AssetUid,
    pub region: RegionId,
    pub position: [f32; 3],
    pub max_health: f32,
    #[serde(default)]
    pub destination: Option<RegionId>,
    #[serde(default)]
    pub class: u8,
    #[serde(default)]
    pub presentation: AgentPresentation,
    #[serde(default)]
    pub inventory: Vec<InventoryItem>,
    #[serde(default)]
    pub intent: Option<AgentIntent>,
}
/// Stable scene entity IDs of authored portal markers. The region's scene
/// asset UID disambiguates the same entity ID in different source scenes.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PortalMarkers {
    pub portal: PortalId,
    pub exit_entity: u64,
    pub entry_entity: u64,
}
/// Explicit residency contract for shader code whose texture addressing is
/// not represented by typed graph nodes. The author declares every layer
/// the code can access, including dynamic index ranges. Exact slot/name
/// matches are mandatory; missing or changed code disables reclamation.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct OpaqueShaderLease {
    pub color: BTreeMap<u32, String>,
    pub data: BTreeMap<u32, String>,
    pub environment: BTreeMap<u32, String>,
}
impl OpaqueShaderLease {
    fn valid_in(&self, world: &World) -> bool {
        self.color
            .iter()
            .all(|(slot, name)| world.textures.id_of(name) == Some(*slot))
            && self
                .data
                .iter()
                .all(|(slot, name)| world.textures_data.id_of(name) == Some(*slot))
            && self
                .environment
                .iter()
                .all(|(slot, name)| world.sg_envs.borrow().id_of(name) == Some(*slot))
    }
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AlifeWorldDefinition {
    pub primary: RegionId,
    pub regions: Vec<RegionDefinition>,
    pub portals: Vec<Portal>,
    pub agents: Vec<AlifeAgentDefinition>,
    #[serde(default)]
    pub streaming: Vec<RegionStreamingPolicy>,
    #[serde(default)]
    pub streaming_budget: graphon_simulation::StreamingBudget,
    #[serde(default)]
    pub local_bakes: Vec<RegionNavBake>,
    #[serde(default)]
    pub portal_capacity: BTreeMap<PortalId, u32>,
    #[serde(default)]
    pub portal_markers: Vec<PortalMarkers>,
    /// Allow the initial scene's entities to unload after the player leaves.
    #[serde(default)]
    pub stream_primary: bool,
    #[serde(default)]
    pub opaque_shader_leases: BTreeMap<u64, OpaqueShaderLease>,
    #[serde(default)]
    pub loot_prefab: Option<AssetUid>,
    #[serde(default)]
    pub lod: LodConfig,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub channel_lod: ChannelLodConfig,
}
/// Optional autonomous behavior file (alife_cognition.yaml). Kept separate
/// from alife_world.yaml so existing project definitions remain compatible.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct AlifeCognitionDefinition {
    pub terrains: Vec<SmartTerrain>,
    pub needs: BTreeMap<AssetUid, NeedProfile>,
    pub goals: BTreeMap<AssetUid, Vec<GoalProgram>>,
    pub logical_graphs: BTreeMap<AssetUid, String>,
    pub facts: BTreeMap<AgentId, WorldFacts>,
    pub knowledge: Vec<AlifeKnowledgeSeed>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AlifeKnowledgeSeed {
    pub observer: AgentId,
    pub observation: KnownTarget,
}
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct AlifeQuestDefinition {
    pub leases: Vec<QuestLeaseSeed>,
    pub authorized_players: BTreeSet<AgentId>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct AssetKeep {
    meshes: BTreeSet<String>,
    color: BTreeSet<String>,
    data: BTreeSet<String>,
}
impl AssetKeep {
    fn capture(world: &World) -> Self {
        Self {
            meshes: (0..world.meshes.len())
                .filter_map(|i| {
                    world
                        .meshes
                        .try_asset(graphon_render::mesh::MeshId(i as u32))
                        .map(|a| a.name.clone())
                })
                .collect(),
            color: (0..world.textures.len())
                .map(|i| world.textures.name_of(i as u32).to_owned())
                .collect(),
            data: (0..world.textures_data.len())
                .map(|i| world.textures_data.name_of(i as u32).to_owned())
                .collect(),
        }
    }
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct LootVisual {
    pub region: RegionId,
    pub root: u64,
    pub entities: Vec<u64>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct DormantBody {
    entity: u64,
    pose: [f32; 16],
    linear: [f32; 3],
    angular: [f32; 3],
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct DormantRegion {
    ges: String,
    entities: Vec<u64>,
    bodies: Vec<DormantBody>,
    #[serde(default)]
    runtime: String,
    #[serde(default)]
    particle_pools: Vec<crate::particles::ParticlePoolSave>,
    #[serde(default)]
    ragdoll_states: Vec<super::ragdoll::RegionalRagdollState>,
}
impl DormantRegion {
    fn valid(&self) -> bool {
        let ids: BTreeSet<_> = self.entities.iter().copied().collect();
        let mut bodies = BTreeSet::new();
        let mut particles = BTreeSet::new();
        let mut ragdolls = BTreeSet::new();
        self.particle_pools
            .iter()
            .all(|p| ids.contains(&p.node) && particles.insert(p.node) && p.valid())
            && self
                .ragdoll_states
                .iter()
                .all(|r| ids.contains(&r.entity) && ragdolls.insert(r.entity) && r.valid())
            && !ids.contains(&0)
            && ids.len() == self.entities.len()
            && self.bodies.iter().all(|b| {
                ids.contains(&b.entity)
                    && bodies.insert(b.entity)
                    && b.pose
                        .iter()
                        .chain(&b.linear)
                        .chain(&b.angular)
                        .all(|n| n.is_finite())
            })
    }
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AlifeSave {
    #[serde(default)]
    pub schema: u32,
    pub logical: LivingWorldCheckpoint,
    pub primary: RegionId,
    #[serde(default)]
    pub player_region: Option<RegionId>,
    pub loaded: Vec<(RegionId, Vec<u64>)>,
    pub bindings: Vec<(AgentId, u64, Vec<u64>)>,
    #[serde(default)]
    pub corpses: Vec<(AgentId, RegionId, Vec<u64>)>,
    #[serde(default)]
    pub animation_cache: BTreeMap<AgentId, String>,
    #[serde(default)]
    pub presentation: BTreeMap<AgentId, AgentPresentation>,
    #[serde(default)]
    pub streaming: Vec<RegionStreamingPolicy>,
    #[serde(default)]
    pub streaming_budget: graphon_simulation::StreamingBudget,
    #[serde(default)]
    pub lod: LodConfig,
    #[serde(default)]
    pub lod_overrides: BTreeMap<AgentId, AiLod>,
    #[serde(default)]
    pub region_ui: BTreeMap<RegionId, String>,
    #[serde(default)]
    pub region_probes: BTreeMap<RegionId, Vec<String>>,
    #[serde(default)]
    pub loot_prefab: Option<AssetUid>,
    #[serde(default)]
    pub loot_visuals: BTreeMap<AgentId, LootVisual>,
    #[serde(default)]
    pub asset_keep: Option<AssetKeep>,
    #[serde(default)]
    pub portal_yaw: BTreeMap<PortalId, f32>,
    #[serde(default)]
    pub stream_primary: bool,
    #[serde(default)]
    pub dormant: BTreeMap<RegionId, DormantRegion>,
    #[serde(default)]
    pub opaque_shader_leases: BTreeMap<u64, OpaqueShaderLease>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub suspended_physics: BTreeMap<AgentId, SuspendedPhysics>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub suspended_animation: BTreeMap<AgentId, SuspendedAnimation>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub suspended_rendering: BTreeMap<AgentId, u64>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub suspended_audio: BTreeMap<AgentId, u64>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub suspended_loop_clocks: BTreeMap<AgentId, SuspendedLoopClock>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub suspended_behavior: BTreeMap<AgentId, SuspendedBehavior>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub suspended_navigation: BTreeMap<AgentId, u64>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub suspended_perception: BTreeMap<AgentId, u64>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub render_quality: BTreeMap<AgentId, AiLod>,
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub auto_rendering: BTreeSet<AgentId>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub billboard_materials: BTreeMap<AgentId, u64>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub queued_representations: Vec<QueuedRepresentation>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub failed_representations: Vec<graphon_simulation::RepresentationFailure>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub subsystem_budgets: BTreeMap<SimulationChannel, graphon_simulation::SubsystemBudget>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct QueuedRepresentation {
    pub entity: AgentId,
    pub channel: SimulationChannel,
    pub generation: u64,
    pub enabled: bool,
    pub priority: i32,
}

pub struct SimulationSession {
    pub living: LivingWorld,
    // Runtime owners are transient; the actual graph state is keyed by AgentId in cognition.
    portable_graph_owners: BTreeMap<AgentId, (u64, u64)>,
    names: AlifeDisplayNames,
    primary: RegionId,
    player_region: RegionId,
    navmeshes: BTreeMap<RegionId, Arc<crate::nav::NavMeshData>>,
    static_entities: BTreeMap<RegionId, Vec<u64>>,
    io: Option<crate::background::BackgroundExecutor>,
    pending: BTreeMap<u64, RegionToken>,
    streaming_budget: graphon_simulation::StreamingBudget,
    ready_regions: std::collections::VecDeque<crate::background::Completion>,
    streaming_inputs: Vec<graphon_simulation::StreamingInput>,
    streaming_requests: Vec<graphon_simulation::StreamingRequest>,
    spatial_sample: Option<crate::simulation_gpu::SpatialBandSample>,
    spatial_sample_at: Option<std::time::Instant>,
    spatial_pending:
        Option<std::sync::mpsc::Receiver<Result<crate::simulation_gpu::SpatialBandSample, String>>>,
    spatial_gpu_failed: bool,
    steering_candidates: crate::navigation_candidates::SteeringCandidates,
    reports: Vec<TickReport>,
    batch_scratch: crate::alife_executor::AlifeExecutorScratch,
    fractional_ns: f64,
    lod_config: LodConfig,
    presentation: BTreeMap<AgentId, AgentPresentation>,
    streaming: Vec<RegionStreamingPolicy>,
    online_paths: BTreeMap<AgentId, OnlinePath>,
    animation_cache: BTreeMap<AgentId, String>,
    initial: bool,
    templates: BTreeMap<AssetUid, (String, Arc<crate::scene::SceneData>)>,
    lod_overrides: BTreeMap<AgentId, AiLod>,
    retry_lod: BTreeMap<AgentId, SimulationTick>,
    region_ui: BTreeMap<RegionId, String>,
    region_probes: BTreeMap<RegionId, Vec<String>>,
    loot_prefab: Option<AssetUid>,
    loot_visuals: BTreeMap<AgentId, LootVisual>,
    asset_keep: Option<AssetKeep>,
    gc_pending: bool,
    portal_yaw: BTreeMap<PortalId, f32>,
    stream_primary: bool,
    dormant: BTreeMap<RegionId, DormantRegion>,
    opaque_shader_leases: BTreeMap<u64, OpaqueShaderLease>,
    suspended_physics: BTreeMap<AgentId, SuspendedPhysics>,
    suspended_animation: BTreeMap<AgentId, SuspendedAnimation>,
    suspended_rendering: BTreeMap<AgentId, u64>,
    suspended_audio: BTreeMap<AgentId, u64>,
    suspended_loop_clocks: BTreeMap<AgentId, SuspendedLoopClock>,
    suspended_behavior: BTreeMap<AgentId, SuspendedBehavior>,
    suspended_navigation: BTreeMap<AgentId, u64>,
    suspended_perception: BTreeMap<AgentId, u64>,
    render_quality: BTreeMap<AgentId, AiLod>,
    auto_rendering: BTreeSet<AgentId>,
    billboard_materials: BTreeMap<AgentId, u64>,
    render_quality_cache: MeshQualityCache,
    audio_dispatch_budget: usize,
    subsystem_frame: u64,
}
impl SimulationSession {
    /// A snapshot can outlive a loaded region. Its source definition must
    /// remain available and unchanged until the runtime is attached again.
    pub(super) fn uses_suspended_behavior_asset(&self, uid: u64) -> bool {
        self.suspended_behavior.values().any(|b| b.graph_uid == uid)
    }

    pub fn gameplay_enabled(&self) -> bool {
        self.living.runtime().config().is_enabled()
    }

    fn new(living: LivingWorld, primary: RegionId) -> Self {
        Self {
            living,
            portable_graph_owners: BTreeMap::new(),
            names: AlifeDisplayNames::default(),
            primary,
            player_region: primary,
            navmeshes: BTreeMap::new(),
            static_entities: BTreeMap::new(),
            io: None,
            pending: BTreeMap::new(),
            streaming_budget: Default::default(),
            ready_regions: Default::default(),
            streaming_inputs: Vec::new(),
            streaming_requests: Vec::new(),
            spatial_sample: None,
            spatial_sample_at: None,
            spatial_pending: None,
            spatial_gpu_failed: false,
            steering_candidates: Default::default(),
            reports: Vec::new(),
            batch_scratch: Default::default(),
            fractional_ns: 0.,
            lod_config: LodConfig::default(),
            presentation: BTreeMap::new(),
            streaming: Vec::new(),
            online_paths: BTreeMap::new(),
            animation_cache: BTreeMap::new(),
            initial: false,
            templates: BTreeMap::new(),
            lod_overrides: BTreeMap::new(),
            retry_lod: BTreeMap::new(),
            region_ui: BTreeMap::new(),
            region_probes: BTreeMap::new(),
            loot_prefab: None,
            loot_visuals: BTreeMap::new(),
            asset_keep: None,
            gc_pending: false,
            portal_yaw: BTreeMap::new(),
            stream_primary: false,
            dormant: BTreeMap::new(),
            opaque_shader_leases: BTreeMap::new(),
            suspended_physics: BTreeMap::new(),
            suspended_animation: BTreeMap::new(),
            suspended_rendering: BTreeMap::new(),
            suspended_audio: BTreeMap::new(),
            suspended_loop_clocks: BTreeMap::new(),
            suspended_behavior: BTreeMap::new(),
            suspended_navigation: BTreeMap::new(),
            suspended_perception: BTreeMap::new(),
            render_quality: BTreeMap::new(),
            auto_rendering: BTreeSet::new(),
            billboard_materials: BTreeMap::new(),
            render_quality_cache: Default::default(),
            audio_dispatch_budget: 0,
            subsystem_frame: 0,
        }
    }
    fn capture_portable_graphs(&mut self, world: &World) {
        for entry in &world.play_bg {
            let Some(id) = self.living.system.bridge.agent_for(entry.entity) else {
                continue;
            };
            if self.portable_graph_owners.get(&id) != Some(&(entry.entity, entry.graph_uid))
                || self.living.behavior_execution(id) != ActionExecution::Online
            {
                continue;
            }
            let Some(archetype) = self
                .living
                .runtime()
                .registry()
                .get(id)
                .filter(|r| r.is_alive())
                .map(|r| r.archetype)
            else {
                continue;
            };
            if let Err(e) = self.living.cognition.capture_physical_context(
                id,
                archetype,
                &entry.plan.graph,
                &entry.rt,
            ) {
                log::warn!("Simulation LOD: cannot capture portable graph for {id:?}: {e:?}");
            }
        }
    }

    /// Restore the logical owner before a new physical instance can run.
    /// On save loading, the restored World runtime is already authoritative
    /// for online graphs (also supports saves predating logical contexts).
    fn bind_portable_graphs(&mut self, world: &mut World, from_save: bool) {
        let mut owners = BTreeMap::new();
        for entry in &mut world.play_bg {
            let Some(id) = self.living.system.bridge.agent_for(entry.entity) else {
                entry.rt.disable_resumable();
                continue;
            };
            let Some(archetype) = self
                .living
                .runtime()
                .registry()
                .get(id)
                .filter(|r| r.is_alive())
                .map(|r| r.archetype)
            else {
                entry.rt.disable_resumable();
                continue;
            };
            if self
                .living
                .system
                .bridge
                .binding(id)
                .is_none_or(|b| b.root != entry.entity)
                || !self
                    .living
                    .cognition
                    .matches_logical_graph(archetype, &entry.plan.graph)
            {
                entry.rt.disable_resumable();
                continue;
            }
            if self.living.behavior_execution(id) != ActionExecution::Online
                || owners.contains_key(&id)
            {
                continue;
            }
            let owner = (entry.entity, entry.graph_uid);
            if self.portable_graph_owners.get(&id) == Some(&owner) && !from_save {
                owners.insert(id, owner);
                continue;
            }
            let result = if from_save {
                Ok(false)
            } else {
                self.living.cognition.restore_physical_context(
                    id,
                    archetype,
                    &entry.plan.graph,
                    &mut entry.rt,
                )
            };
            let result = match result {
                Ok(false) => self.living.cognition.capture_physical_context(
                    id,
                    archetype,
                    &entry.plan.graph,
                    &entry.rt,
                ),
                other => other,
            };
            match result {
                Ok(true) => {
                    entry.rt.enable_resumable();
                    entry.tick_accum = 0.;
                    entry.pending_events.clear();
                    entry.skipped_frame = false;
                    owners.insert(id, owner);
                }
                Ok(false) => {}
                Err(e) => {
                    log::warn!("Simulation LOD: cannot bind portable graph for {id:?}: {e:?}")
                }
            }
        }
        self.portable_graph_owners = owners;
    }

    fn mark_loaded(
        &mut self,
        region: RegionId,
        ids: Vec<u64>,
        nav: Option<Arc<crate::nav::NavMeshData>>,
    ) -> Result<(), String> {
        let t = self
            .living
            .system
            .residency
            .begin(region, ResidencyState::Loading)
            .map_err(|e| format!("{e:?}"))?;
        self.living
            .system
            .residency
            .finish_load(t, &ids)
            .map_err(|e| format!("{e:?}"))?;
        self.static_entities.insert(region, ids);
        if let Some(nav) = nav {
            self.navmeshes.insert(region, nav);
        }
        Ok(())
    }
    fn save(&self) -> AlifeSave {
        AlifeSave {
            schema: 3,
            logical: self.living.checkpoint(),
            primary: self.primary,
            player_region: Some(self.player_region),
            loaded: self
                .static_entities
                .keys()
                .filter_map(|r| {
                    self.living
                        .system
                        .residency
                        .entities(*r)
                        .map(|ids| (*r, ids))
                })
                .collect(),
            bindings: self
                .living
                .system
                .bridge
                .agents()
                .filter_map(|id| {
                    self.living
                        .system
                        .bridge
                        .binding(id)
                        .map(|b| (id, b.root, b.entities.clone()))
                })
                .collect(),
            corpses: self
                .living
                .system
                .bridge
                .corpses()
                .map(|(id, r, ids)| (id, r, ids.to_vec()))
                .collect(),
            animation_cache: self.animation_cache.clone(),
            presentation: self.presentation.clone(),
            streaming: self.streaming.clone(),
            streaming_budget: self.streaming_budget,
            lod: self.lod_config,
            lod_overrides: self.lod_overrides.clone(),
            region_ui: self.region_ui.clone(),
            region_probes: self.region_probes.clone(),
            loot_prefab: self.loot_prefab,
            loot_visuals: self.loot_visuals.clone(),
            asset_keep: self.asset_keep.clone(),
            portal_yaw: self.portal_yaw.clone(),
            stream_primary: self.stream_primary,
            dormant: self.dormant.clone(),
            opaque_shader_leases: self.opaque_shader_leases.clone(),
            suspended_physics: self.suspended_physics.clone(),
            suspended_animation: self.suspended_animation.clone(),
            suspended_rendering: self.suspended_rendering.clone(),
            suspended_audio: self.suspended_audio.clone(),
            suspended_loop_clocks: self.suspended_loop_clocks.clone(),
            suspended_behavior: self.suspended_behavior.clone(),
            suspended_navigation: self.suspended_navigation.clone(),
            suspended_perception: self.suspended_perception.clone(),
            render_quality: self.render_quality.clone(),
            auto_rendering: self.auto_rendering.clone(),
            billboard_materials: self.billboard_materials.clone(),
            subsystem_budgets: self.living.system.subsystems.budgets().collect(),
            failed_representations: self.living.system.subsystems.failures().cloned().collect(),
            queued_representations: self
                .living
                .system
                .subsystems
                .queued()
                .map(|(token, priority)| QueuedRepresentation {
                    entity: token.key.entity,
                    channel: token.key.channel,
                    generation: token.owner_generation,
                    enabled: token.operation == graphon_simulation::SubsystemOperation::Attach,
                    priority,
                })
                .collect(),
        }
    }
    fn request_load(&mut self, world: &World, region: RegionId) -> Result<(), String> {
        if self.pending.len() >= self.streaming_budget.max_in_flight {
            return Err("simulation streaming budget exhausted".into());
        }
        let uid = self
            .living
            .system
            .residency
            .scene(region)
            .ok_or("unknown A-Life region")?;
        let dormant = self.dormant.get(&region).cloned();
        let path = if dormant.is_some() {
            String::new()
        } else {
            let rel = world
                .assets
                .path_of(uid.get())
                .ok_or("region scene UID not resolved")?;
            crate::gltf::resolve_asset_path(rel)
                .to_string_lossy()
                .to_string()
        };
        let assets = world.assets.clone();
        let mut used: std::collections::HashSet<_> = world.alife_entity_ids().into_iter().collect();
        used.extend(
            self.dormant
                .values()
                .flat_map(|d| d.entities.iter().copied()),
        );
        let token = self
            .living
            .system
            .residency
            .begin(region, ResidencyState::Loading)
            .map_err(|e| format!("{e:?}"))?;
        let capacity = self.streaming_budget.max_in_flight;
        let io = self
            .io
            .get_or_insert_with(|| crate::background::BackgroundExecutor::new(1, capacity));
        let key = crate::background::TaskKey::new(
            "alife-region",
            region.get().to_string(),
            token.generation,
        );
        match io.try_submit(key, move |cancel| {
            if cancel.is_cancelled() {
                return Err("cancelled".to_owned());
            }
            let scene = if let Some(snapshot) = &dormant {
                crate::scene::SceneData::from_ges_str(&snapshot.ges, &assets)?
            } else {
                crate::scene::SceneData::load_with_used(&path, &assets, &mut used)?
            };
            let nav = read_navmesh(scene.navmesh_rel.as_deref())?;
            Ok(PreparedRegion { scene, nav })
        }) {
            Ok(task) => {
                self.pending.insert(task, token);
                Ok(())
            }
            Err(e) => {
                let _ = self.living.system.residency.rollback(token);
                Err(format!("{e:?}"))
            }
        }
    }
    fn poll_loads(&mut self, world: &mut World) {
        let Some(io) = &self.io else { return };
        self.ready_regions.extend(io.drain_ready());
        for _ in 0..self.streaming_budget.max_attaches_per_frame {
            let Some(completion) = self.ready_regions.pop_front() else {
                break;
            };
            let Some(token) = self.pending.remove(&completion.id) else {
                continue;
            };
            let result = completion.downcast::<Result<PreparedRegion, String>>();
            let prepared = match result {
                Ok(Ok(scene)) => scene,
                Ok(Err(e)) => {
                    let _ = self.living.system.residency.rollback(token);
                    log::warn!("A-Life region load: {e}");
                    continue;
                }
                Err(e) => {
                    let _ = self.living.system.residency.rollback(token);
                    log::warn!("A-Life region worker: {e:?}");
                    continue;
                }
            };
            // Scene parsing/IO above is off-thread. World construction and
            // all mutation below stay on the owner thread.
            let mut ready = match ReadyRegion::prepare(world, prepared) {
                Ok(ready) => ready,
                Err(e) => {
                    let _ = self.living.system.residency.rollback(token);
                    log::warn!("A-Life region prepare: {e:?}");
                    continue;
                }
            };
            let dormant = self.dormant.get(&token.region);
            if self.dormant.iter().any(|(region, snapshot)| {
                *region != token.region && ready.ids.iter().any(|id| snapshot.entities.contains(id))
            }) {
                let _ = self.living.system.residency.rollback(token);
                log::warn!("A-Life region overlaps reserved dormant identity");
                continue;
            }
            let ui = if token.region == self.primary {
                None
            } else {
                ready.additive.ui_doc.clone()
            };
            let names = if let Some(snapshot) = dormant {
                let expected: BTreeSet<_> = snapshot.entities.iter().copied().collect();
                if ready.ids.iter().copied().collect::<BTreeSet<_>>() != expected {
                    let _ = self.living.system.residency.rollback(token);
                    log::warn!("A-Life dormant entity identity mismatch");
                    continue;
                }
                ready.body_states = snapshot.bodies.clone();
                if snapshot
                    .particle_pools
                    .iter()
                    .any(|p| !p.matches(&ready.additive.particles))
                {
                    let _ = self.living.system.residency.rollback(token);
                    log::warn!("A-Life dormant particle capacity mismatch");
                    continue;
                }
                ready.particle_pools = snapshot.particle_pools.clone();
                ready.ragdoll_states = snapshot.ragdoll_states.clone();
                ready.runtime =
                    match World::parse_alife_region_runtime(&snapshot.runtime, &expected) {
                        Ok(runtime) => Some(runtime),
                        Err(e) => {
                            let _ = self.living.system.residency.rollback(token);
                            log::warn!("A-Life dormant runtime: {e}");
                            continue;
                        }
                    };
                ready
                    .additive
                    .probe_volumes
                    .iter()
                    .map(|p| p.name.clone())
                    .collect()
            } else {
                ready.qualify_probes(token.region)
            };
            if names
                .iter()
                .any(|name| world.probe_volumes.iter().any(|p| p.name == *name))
            {
                let _ = self.living.system.residency.rollback(token);
                log::warn!("A-Life APV name collision");
                continue;
            }
            let object_transitions =
                match self.prepare_object_transitions(&ready.additive, token.region, true) {
                    Ok(plan) => plan,
                    Err(e) => {
                        let _ = self.living.system.residency.rollback(token);
                        log::warn!("Simulation object attach preflight: {e}");
                        continue;
                    }
                };
            let authored_objects = if dormant.is_none() {
                match self.prepare_authored_objects(&ready.additive, token.region) {
                    Ok(plan) => plan,
                    Err(e) => {
                        let _ = self.living.system.residency.rollback(token);
                        log::warn!("Simulation object authoring: {e}");
                        continue;
                    }
                }
            } else {
                Vec::new()
            };
            let mut backend = WorldRegionBackend { world, nav: None };
            let result = self
                .living
                .system
                .residency
                .commit_load(token, ready, &mut backend);
            match result {
                Ok(()) => {
                    if let Some(nav) = backend.nav.take() {
                        self.navmeshes.insert(token.region, nav);
                    }
                    self.static_entities.insert(
                        token.region,
                        backend
                            .world
                            .alife_region_entities(token.region, &self.living.system.residency),
                    );
                    self.region_probes.insert(token.region, names);
                    self.confirm_object_transitions(object_transitions, true);
                    self.strip_suspended_animators(backend.world, Some(token.region));
                    self.strip_suspended_behavior(backend.world, Some(token.region));
                    self.strip_suspended_perception(backend.world, Some(token.region));
                    self.living
                        .system
                        .register_resident_objects(authored_objects)
                        .expect("prevalidated authored objects on owner thread");
                    self.dormant.remove(&token.region);
                    if let Some(rel) = ui {
                        self.region_ui.insert(token.region, rel.clone());
                        backend.world.alife_region_ui.insert(token.region, rel);
                    }
                    backend.world.rebuild_ui();
                }
                Err(e) => {
                    let _ = self.living.system.residency.rollback(token);
                    log::warn!("A-Life region attach: {e:?}");
                }
            }
        }
    }
    fn cancel_load(&mut self, region: RegionId) {
        let Some((id, token)) = self
            .pending
            .iter()
            .find(|(_, t)| t.region == region)
            .map(|(i, t)| (*i, *t))
        else {
            return;
        };
        if let Some(io) = &self.io {
            io.cancel(&crate::background::TaskKey::new(
                "alife-region",
                region.get().to_string(),
                token.generation,
            ));
        }
        self.pending.remove(&id);
        self.ready_regions.retain(|c| c.id != id);
        let _ = self.living.system.residency.rollback(token);
    }
    fn auto_stream(&mut self, world: &mut World) {
        use graphon_simulation::{plan_streaming, StreamingInput, StreamingRequest};
        self.streaming_inputs.clear();
        for policy in &self.streaming {
            if policy.region == self.primary && !self.stream_primary {
                continue;
            }
            let distance = policy.distance(world.play_cam.pos);
            if distance == 0. {
                let _ = self
                    .living
                    .system
                    .residency
                    .pin(policy.region, Pin::Observer);
            } else {
                self.living
                    .system
                    .residency
                    .unpin(policy.region, Pin::Observer);
            }
            if let Some(state) = self.living.system.residency.state(policy.region) {
                self.streaming_inputs.push(StreamingInput {
                    region: policy.region,
                    state,
                    distance,
                    load_distance: policy.load_distance,
                    unload_distance: policy.unload_distance,
                    pinned: self.living.system.residency.pinned(policy.region),
                });
            }
        }
        let budget = self.streaming_budget;
        plan_streaming(
            &mut self.streaming_inputs,
            budget,
            self.pending.len(),
            &mut self.streaming_requests,
        );
        for index in 0..self.streaming_requests.len() {
            match self.streaming_requests[index] {
                StreamingRequest::Cancel(region) => self.cancel_load(region),
                StreamingRequest::Unload(region) => {
                    let _ = self.unload(world, region);
                }
                StreamingRequest::Load(region) if self.pending.len() < budget.max_in_flight => {
                    if let Err(e) = self.request_load(world, region) {
                        log::warn!("Simulation streaming load: {e}");
                    }
                }
                _ => {}
            }
        }
    }
    /// Resolve authored nodes against the actual staged scene, not an ECS
    /// handle guessed from the simulation ID. Dormant regions already have
    /// authoritative records and must not allocate a second set of IDs.
    fn prepare_authored_objects(
        &self,
        world: &World,
        region: RegionId,
    ) -> Result<Vec<SimulationObjectRegistration>, String> {
        let Some(author) = world.alife_authoring.as_ref() else {
            return Ok(Vec::new());
        };
        if author.simulation_entities.is_empty() {
            return Ok(Vec::new());
        }
        if author.version != SceneAlifeAuthoring::VERSION
            || self.living.system.residency.scene(region) != Some(author.scene)
        {
            return Err("invalid simulation entity authoring scene".into());
        }
        let mut registrations = Vec::with_capacity(author.simulation_entities.len());
        for entity in &author.simulation_entities {
            if author.components.iter().any(|n| {
                n.entity == entity.node_uid
                    && matches!(n.component, SceneAlifeComponent::Agent { .. })
            }) || self
                .living
                .system
                .bridge
                .agent_for(entity.node_uid)
                .is_some()
            {
                return Err("authored simulation object conflicts with NPC ownership".into());
            }
            if !world.instances.iter().any(|o| o.id == entity.node_uid)
                && !world.groups.iter().any(|o| o.id == entity.node_uid)
            {
                return Err("authored simulation entity node is missing or unsupported".into());
            }
            let transform = world
                .world_transform_of(entity.node_uid)
                .filter(|m| m.is_finite())
                .ok_or("authored simulation entity has no finite transform")?
                .to_cols_array();
            registrations.push((
                entity.kind,
                entity.profile,
                SimulationObjectState {
                    node_uid: entity.node_uid,
                    region,
                    transform,
                },
            ));
        }
        registrations.sort_by_key(|(_, _, state)| state.node_uid);
        self.living
            .system
            .entities()
            .validate_object_registrations(&registrations)
            .map_err(|e| format!("{e:?}"))?;
        Ok(registrations)
    }
    fn prepare_object_transitions(
        &self,
        world: &World,
        region: RegionId,
        resident: bool,
    ) -> Result<Vec<(AgentId, [f32; 16])>, String> {
        let registry = self.living.system.entities();
        let mut plan = Vec::new();
        for object in registry
            .objects()
            .filter(|o| o.lifecycle().existence().is_alive() && o.payload().region == region)
        {
            let id = object.persistent_id();
            if self.living.system.subsystems.has_pending(id) {
                return Err("pending subsystem transition".into());
            }
            self.validate_animation_node(world, id, !resident)?;
            self.validate_rendering_node(world, id)?;
            self.validate_audio_node(world, id)?;
            self.validate_behavior_node(world, id, !resident)?;
            self.validate_navigation_node(world, id)?;
            self.validate_perception_node(world, id)?;
            self.validate_billboard_node(world, id)?;
            self.validate_render_quality_node(world, id)?;
            if self.suspended_physics.contains_key(&id)
                && world
                    .instances
                    .iter()
                    .find(|o| o.id == object.payload().node_uid)
                    .is_none_or(|o| o.physics.is_some())
            {
                return Err("suspended physics has inconsistent scene data".into());
            }
            let transform = world
                .world_transform_of(object.payload().node_uid)
                .filter(|m| m.is_finite())
                .ok_or("missing simulation object during region transition")?
                .to_cols_array();
            registry
                .validate_object_residency(id, resident, transform)
                .map_err(|e| format!("simulation object {id:?}: {e:?}"))?;
            plan.push((id, transform));
        }
        Ok(plan)
    }
    fn confirm_object_transitions(&mut self, plan: Vec<(AgentId, [f32; 16])>, resident: bool) {
        for (id, transform) in plan {
            self.living
                .system
                .confirm_object_residency(id, resident, transform)
                .expect("prevalidated synchronous region transition");
        }
    }
    fn unload(&mut self, world: &mut World, region: RegionId) -> Result<(), String> {
        if region == self.primary && !self.stream_primary {
            return Err("primary region is pinned".into());
        }
        // Dormant regions only own live simulation entities. Do not evict an
        // authored holder with no entities: it cannot be in that ownership set.
        if region == self.primary {
            if let Some(warning) = world.unresolved_prefab_warnings().next() {
                return Err(format!("Выгрузка региона отменена: {warning}"));
            }
        }
        if self.living.system.residency.pinned(region) {
            return Err("region is pinned".into());
        }
        let object_transitions = self.prepare_object_transitions(world, region, false)?;
        let snapshot = self.capture_dormant(world, region)?;
        let token = self
            .living
            .system
            .residency
            .begin(region, ResidencyState::Unloading)
            .map_err(|e| format!("{e:?}"))?;
        let mut backend = WorldRegionBackend { world, nav: None };
        self.living
            .system
            .residency
            .commit_unload(token, &mut backend)
            .map_err(|e| format!("{e:?}"))?;
        self.confirm_object_transitions(object_transitions, false);
        if let Some(names) = self.region_probes.remove(&region) {
            backend
                .world
                .probe_volumes
                .retain(|p| !names.contains(&p.name));
        }
        self.region_ui.remove(&region);
        backend.world.alife_region_ui.remove(&region);
        backend.world.rebuild_ui();
        self.loot_visuals.retain(|_, v| v.region != region);
        self.static_entities.remove(&region);
        self.living.system.bridge.forget_region_corpses(region);
        self.dormant.insert(region, snapshot);
        self.gc_pending = true;
        self.collect_unused_assets(backend.world);
        Ok(())
    }
}
struct PreparedRegion {
    scene: crate::scene::SceneData,
    nav: Option<Arc<crate::nav::NavMeshData>>,
}
fn read_navmesh(rel: Option<&str>) -> Result<Option<Arc<crate::nav::NavMeshData>>, String> {
    let Some(rel) = rel else { return Ok(None) };
    let text = std::fs::read_to_string(crate::gltf::resolve_asset_path(rel))
        .map_err(|e| format!("{rel}: {e}"))?;
    let asset =
        crate::nav::NavMeshAsset::from_genav_str(&text).map_err(|e| format!("{rel}: {e}"))?;
    Ok(Some(Arc::new(crate::nav::NavMeshData::from_asset(&asset)?)))
}
fn read_region_nav(
    assets: &crate::asset_ids::AssetRegistry,
    region: &RegionDefinition,
) -> Result<Option<Arc<crate::nav::NavMeshData>>, String> {
    let rel = assets
        .path_of(region.scene.get())
        .ok_or("region scene UID not resolved")?;
    let scene = crate::scene::SceneData::load(
        &crate::gltf::resolve_asset_path(rel).to_string_lossy(),
        assets,
    )?;
    read_navmesh(scene.navmesh_rel.as_deref())
}
fn travel_speed_permille(speed_mps: f32) -> u32 {
    (f64::from(speed_mps) * 500.)
        .round()
        .clamp(1., f64::from(u32::MAX)) as u32
}
/// Global scene-level render/UI settings are not additive. Reject them
/// explicitly instead of claiming their entity handles were streamed.
fn supported_scene(scene: &crate::scene::SceneData) -> bool {
    // Scene-level settings remain owned by the primary scene; content is additive.
    let _ = scene;
    true
}
fn supported_agent_template(scene: &crate::scene::SceneData) -> bool {
    supported_scene(scene)
        && scene.cameras.is_empty()
        && scene.post_volumes.is_empty()
        && scene.instances.is_empty()
        && scene.fog_volumes.is_empty()
        && scene.reflection_probes.is_empty()
        && scene.probe_volumes.is_empty()
        && scene.ui_doc.is_none()
        && scene.objects.iter().all(|o| o.canvas.is_none())
}
/// Construct the actual additive world before publishing any residency IDs:
/// nested prefab children are derived here, not guessed from the raw scene.
struct ReadyRegion {
    additive: World,
    nav: Option<Arc<crate::nav::NavMeshData>>,
    ids: Vec<u64>,
    body_states: Vec<DormantBody>,
    runtime: Option<super::save_data::RuntimeSave>,
    particle_pools: Vec<crate::particles::ParticlePoolSave>,
    ragdoll_states: Vec<super::ragdoll::RegionalRagdollState>,
}
impl ReadyRegion {
    fn prepare(world: &World, mut prepared: PreparedRegion) -> Result<Self, ResidencyError> {
        if !supported_scene(&prepared.scene) {
            return Err(ResidencyError::Backend);
        }
        if prepared.scene.navmesh_rel.is_some() && prepared.nav.is_none() {
            return Err(ResidencyError::Backend);
        }
        prepared.scene.navmesh_rel = None;
        let mut additive = World::from_scene_in(&prepared.scene, &world.assets);
        // Publishing a partially materialized region makes ownership and future
        // dormant saves lossy. Staging already logged the specific source.
        if !additive.unresolved_prefabs.is_empty() {
            return Err(ResidencyError::Backend);
        }
        if additive
            .ui_doc
            .as_ref()
            .is_some_and(|rel| !additive.ui_src.contains_key(rel))
        {
            return Err(ResidencyError::Backend);
        }
        if prepared
            .scene
            .probe_volumes
            .iter()
            .zip(&additive.probe_volumes)
            .any(|(source, runtime)| source.rel.is_some() && runtime.bricks.is_empty())
        {
            return Err(ResidencyError::Backend);
        }
        let ids = additive.alife_entity_ids();
        let unique: BTreeSet<_> = ids.iter().copied().collect();
        if unique.len() != ids.len()
            || ids
                .iter()
                .any(|id| *id == 0 || world.alife_entity_exists(*id))
        {
            return Err(ResidencyError::InvalidEntities);
        }
        if additive
            .physics_joints
            .iter()
            .any(|j| !unique.contains(&j.a) || !unique.contains(&j.b))
        {
            return Err(ResidencyError::InvalidEntities);
        }
        // A streamed camera never steals the currently active camera.
        for camera in &mut additive.cameras {
            camera.active = false;
        }
        Ok(Self {
            additive,
            nav: prepared.nav,
            ids,
            body_states: Vec::new(),
            runtime: None,
            particle_pools: Vec::new(),
            ragdoll_states: Vec::new(),
        })
    }
    fn qualify_probes(&mut self, region: RegionId) -> Vec<String> {
        self.additive
            .probe_volumes
            .iter_mut()
            .enumerate()
            .map(|(i, p)| {
                p.name = format!("@alife/{}/{i}/{}", region.get(), p.name);
                p.name.clone()
            })
            .collect()
    }
}
struct WorldRegionBackend<'a> {
    world: &'a mut World,
    nav: Option<Arc<crate::nav::NavMeshData>>,
}
impl RegionBackend for WorldRegionBackend<'_> {
    type Prepared = ReadyRegion;
    fn entity_ids(prepared: &Self::Prepared) -> Vec<u64> {
        prepared.ids.clone()
    }
    fn attach(&mut self, prepared: Self::Prepared) -> Result<(), ResidencyError> {
        let ReadyRegion {
            additive,
            nav,
            ids,
            body_states,
            runtime,
            particle_pools,
            ragdoll_states,
        } = prepared;
        if ids.iter().any(|id| self.world.alife_entity_exists(*id)) {
            return Err(ResidencyError::InvalidEntities);
        }
        self.nav = nav;
        let first = self.world.instances.len();
        let first_joint = self.world.physics_joints.len();
        let old_camera = self.world.play_source_camera_id();
        let previous_probe_count = self.world.probe_volumes.len();
        self.world.adopt_scene_content(additive, true);
        if let Some(id) = old_camera {
            for camera in &mut self.world.cameras {
                camera.active = camera.id == id;
            }
        }
        let mut valid = true;
        if let Some(physics) = self.world.play_physics.as_mut() {
            for o in &self.world.instances[first..] {
                if o.enabled
                    && !o.nav_source
                    && o.physics.is_some()
                    && !World::add_play_object_body(&self.world.meshes, physics, o, Some(&self.world.project))
                {
                    valid = false;
                }
            }
            for j in &self.world.physics_joints[first_joint..] {
                if !physics.add_joint(j.a, j.b, j.kind, j.anchor_a, j.anchor_b) {
                    valid = false;
                }
            }
            for body in &body_states {
                if !physics.teleport_body(body.entity, Mat4::from_cols_array(&body.pose))
                    || !physics.set_body_velocities(
                        body.entity,
                        Vec3::from_array(body.linear),
                        Vec3::from_array(body.angular),
                    )
                {
                    valid = false;
                }
            }
        }
        for index in first..self.world.instances.len() {
            if !self.world.build_play_ragdoll(index) {
                valid = false;
            }
        }
        if let Some(physics) = self.world.play_physics.as_mut() {
            for state in &ragdoll_states {
                let Some(index) = self
                    .world
                    .instances
                    .iter()
                    .position(|o| o.id == state.entity)
                else {
                    valid = false;
                    break;
                };
                let Some(rd) = self.world.ragdolls.get_mut(&index) else {
                    valid = false;
                    break;
                };
                if !rd.restore_regional(physics, state) {
                    valid = false;
                    break;
                }
                if rd.active || rd.recovering {
                    self.world.ragdoll_poses.insert(index, rd.pose.clone());
                }
            }
        } else if !ragdoll_states.is_empty() {
            valid = false;
        }
        if !valid {
            self.world.alife_remove_entities(&ids);
            self.world.probe_volumes.truncate(previous_probe_count);
            return Err(ResidencyError::Backend);
        }
        for id in &ids {
            let assignment = self
                .world
                .instances
                .iter()
                .find(|o| o.id == *id)
                .map(|o| (o.behavior_graph.clone(), o.script_params.clone()))
                .or_else(|| {
                    self.world
                        .groups
                        .iter()
                        .find(|o| o.id == *id)
                        .map(|o| (o.behavior_graph.clone(), o.script_params.clone()))
                })
                .or_else(|| {
                    self.world
                        .lights
                        .iter()
                        .find(|o| o.id == *id)
                        .map(|o| (o.behavior_graph.clone(), o.script_params.clone()))
                })
                .or_else(|| {
                    self.world
                        .cameras
                        .iter()
                        .find(|o| o.id == *id)
                        .map(|o| (o.behavior_graph.clone(), o.script_params.clone()))
                });
            if let Some((uids, params)) = assignment {
                self.world.start_assigned_graphs(*id, uids, &params);
            }
        }
        if let Some(runtime) = runtime {
            self.world.restore_alife_region_runtime(runtime);
        }
        if !self
            .world
            .particle_sim
            .restore_pools(&self.world.particles, &particle_pools)
        {
            self.world.alife_remove_entities(&ids);
            self.world.probe_volumes.truncate(previous_probe_count);
            return Err(ResidencyError::Backend);
        }
        self.world.tag_version = self.world.tag_version.wrapping_add(1);
        self.world.bg_spatial_stamp = f32::NEG_INFINITY;
        Ok(())
    }
    fn detach(&mut self, ids: &[u64]) -> Result<(), ResidencyError> {
        if self
            .world
            .play_source_camera_id()
            .is_some_and(|id| ids.contains(&id))
        {
            return Err(ResidencyError::Pinned);
        }
        if ids.iter().any(|id| {
            self.world.alife_entity_exists(*id) && !self.world.alife_supported_entity(*id)
        }) {
            return Err(ResidencyError::InvalidEntities);
        }
        self.world.alife_remove_entities(ids);
        Ok(())
    }
}
struct WorldAgentBackend<'a> {
    world: &'a mut World,
    primary: RegionId,
    navmeshes: &'a BTreeMap<RegionId, Arc<crate::nav::NavMeshData>>,
    regions: BTreeMap<u64, RegionId>,
    presentation: &'a BTreeMap<AgentId, AgentPresentation>,
    root_agents: BTreeMap<u64, AgentId>,
    animation_cache: &'a mut BTreeMap<AgentId, String>,
    templates: &'a mut BTreeMap<AssetUid, (String, Arc<crate::scene::SceneData>)>,
    initial: bool,
    visibility_distance: f32,
}
impl WorldAgentBackend<'_> {
    fn write_handoff_state(
        &mut self,
        agent: AgentId,
        root: u64,
        revision: u64,
        state: AgentHandoffState,
    ) -> Result<(), BridgeError> {
        let policy = self.presentation.get(&agent).cloned().unwrap_or_default();
        if let Some(var) = policy.agent_id_variable.as_deref() {
            if !self.world.bg_set_var(
                root,
                var,
                crate::behavior_graph::BgValue::Str(agent.get().to_string()),
            ) {
                return Err(BridgeError::Backend);
            }
        }
        if let Some(var) = policy.handoff_variable.as_deref() {
            let packet = AgentHandoffPacket {
                revision,
                base: state.clone(),
                state,
            };
            let text = serde_yaml_ng::to_string(&packet).map_err(|_| BridgeError::Backend)?;
            if !self
                .world
                .bg_set_var(root, var, crate::behavior_graph::BgValue::Str(text))
            {
                return Err(BridgeError::Backend);
            }
        }
        Ok(())
    }
    fn write_handoff(
        &mut self,
        agent: &AgentRecord,
        root: u64,
        revision: u64,
    ) -> Result<(), BridgeError> {
        self.write_handoff_state(
            agent.id,
            root,
            revision,
            AgentHandoffState::from_record(agent),
        )
    }
}
impl AgentBackend for WorldAgentBackend<'_> {
    fn safe_position(&self, agent: &AgentRecord) -> Option<[f32; 3]> {
        let nav = self.navmeshes.get(&agent.region)?;
        let p = Vec3::from_array(agent.position);
        let policy = self
            .presentation
            .get(&agent.id)
            .cloned()
            .unwrap_or_default();
        let physics = self.world.play_physics.as_ref()?;
        // Reserve a clearance volume before committing the spawn. The owner
        // thread evaluates and materializes sequentially, so the newly spawned
        // body's occupancy is immediately visible to the next candidate.
        for offset in [Vec3::ZERO, Vec3::X, -Vec3::X, Vec3::Z, -Vec3::Z] {
            let Some(snapped) = crate::nav::snap_to_navmesh(nav, p + offset) else {
                continue;
            };
            if snapped.distance(p) > 2. {
                continue;
            }
            let center = snapped
                + Vec3::Y
                    * (policy
                        .root_height
                        .max(policy.capsule_radius + policy.capsule_half_height));
            let hits = physics.overlap_capsule(
                center,
                policy.capsule_radius,
                policy.capsule_half_height,
                glam::Quat::IDENTITY,
                u16::MAX,
                false,
                None,
            );
            if hits.iter().any(|(_, depth)| *depth > 1e-4) {
                continue;
            }
            if self.root_agents.keys().any(|root| {
                self.world
                    .bg_self_pos(*root)
                    .is_some_and(|other| other.distance(center) < 2. * policy.capsule_radius)
            }) {
                continue;
            }
            return Some(snapped.to_array());
        }
        None
    }
    fn visible(&self, _region: RegionId, position: [f32; 3]) -> bool {
        if self.initial {
            return false;
        }
        let delta = Vec3::from_array(position) - self.world.play_cam.pos;
        let distance2 = delta.length_squared();
        let limit = self.visibility_distance.max(15.);
        distance2 < 15. * 15.
            || (distance2 <= limit * limit
                && delta.normalize_or_zero().dot(super::camera::camera_dir(
                    self.world.play_cam.yaw,
                    self.world.play_cam.pitch,
                )) > 0.3)
    }
    fn spawn(
        &mut self,
        agent: &AgentRecord,
        position: [f32; 3],
    ) -> Result<EntityBinding, BridgeError> {
        if !self.templates.contains_key(&agent.archetype) {
            let rel = self
                .world
                .assets
                .path_of(agent.archetype.get())
                .ok_or(BridgeError::Backend)?
                .to_owned();
            let disk = crate::gltf::resolve_asset_path(&rel)
                .to_string_lossy()
                .to_string();
            let template = crate::scene::SceneData::load(&disk, &self.world.assets)
                .map_err(|_| BridgeError::Backend)?;
            if !supported_agent_template(&template) {
                return Err(BridgeError::Backend);
            }
            self.templates
                .insert(agent.archetype, (rel, Arc::new(template)));
        }
        let (rel, template) = self
            .templates
            .get(&agent.archetype)
            .cloned()
            .ok_or(BridgeError::Backend)?;
        let policy = self
            .presentation
            .get(&agent.id)
            .cloned()
            .unwrap_or_default();
        let root = self
            .world
            .spawn_gameplay_template(
                &rel,
                &template,
                Vec3::from_array(position) + Vec3::Y * policy.root_height,
            )
            .map_err(|_| BridgeError::Backend)?;
        let entities = self
            .world
            .prefab_instances
            .iter()
            .find(|i| i.root_entity == root)
            .map(|i| i.entity_ids.clone())
            .ok_or(BridgeError::InvalidBinding)?;
        for id in &entities {
            self.regions.insert(*id, agent.region);
        }
        // Legacy graphs may declare hp. Persistent state remains the source
        // on activation; a later combat adapter will route all writes.
        self.root_agents.insert(root, agent.id);
        if let Some(var) = policy.health_variable.as_deref() {
            self.world.bg_set_var_f32(root, var, agent.health);
        }
        let expected_active_revision = agent.revision.checked_add(3).ok_or(BridgeError::Stale)?;
        if let Err(e) = self.write_handoff(agent, root, expected_active_revision) {
            self.world.alife_remove_entities(&entities);
            return Err(e);
        }
        if let Some(text) = self.animation_cache.remove(&agent.id) {
            match serde_yaml_ng::from_str::<Vec<super::save_data::AnimatorSave>>(&text) {
                Ok(mut states) => {
                    let remap: BTreeMap<_, _> = entities
                        .iter()
                        .filter_map(|id| {
                            self.world
                                .prefab_links
                                .get(id)
                                .map(|link| (link.template_id, *id))
                        })
                        .collect();
                    states.retain_mut(|a| {
                        if let Some(id) = remap.get(&a.entity) {
                            a.entity = *id;
                            true
                        } else {
                            false
                        }
                    });
                    self.world.restore_animators(&states, "A-Life activation");
                }
                Err(e) => log::warn!("A-Life animation checkpoint: {e}"),
            }
        }
        Ok(EntityBinding { root, entities })
    }
    fn observe(
        &mut self,
        agent: &AgentRecord,
        binding: &EntityBinding,
    ) -> Result<LocalObservation, BridgeError> {
        let policy = self
            .presentation
            .get(&agent.id)
            .cloned()
            .unwrap_or_default();
        let position = self
            .world
            .bg_self_pos(binding.root)
            .ok_or(BridgeError::Stale)?
            - Vec3::Y * policy.root_height;
        if let Some(var) = policy.agent_id_variable.as_deref() {
            match self.world.bg_var(binding.root, var) {
                Some(crate::behavior_graph::BgValue::Str(value))
                    if value == agent.id.get().to_string() => {}
                _ => return Err(BridgeError::Stale),
            }
        }
        let current = AgentHandoffState::from_record(agent);
        let state = if let Some(var) = policy.handoff_variable.as_deref() {
            match self.world.bg_var(binding.root, var) {
                Some(crate::behavior_graph::BgValue::Str(text)) => {
                    let packet = serde_yaml_ng::from_str::<AgentHandoffPacket>(&text)
                        .map_err(|_| BridgeError::Backend)?;
                    // Revision equality is the fast path. If only health/pose
                    // changed, base still equals current handoff state, so an
                    // online edit remains valid. A persistent task/inventory/
                    // claim/etc. change makes base differ and wins the conflict.
                    if packet.revision == agent.revision || packet.base == current {
                        let proposed = packet.state;
                        // Position/health may advance AgentRecord.revision every
                        // frame but do not invalidate this handoff base. Only a
                        // handoff-state edit needs a new packet base/revision.
                        if proposed != current {
                            let next = agent.revision.checked_add(1).ok_or(BridgeError::Stale)?;
                            self.write_handoff_state(
                                agent.id,
                                binding.root,
                                next,
                                proposed.clone(),
                            )?;
                        }
                        proposed
                    } else {
                        self.write_handoff(agent, binding.root, agent.revision)?;
                        current.clone()
                    }
                }
                _ => return Err(BridgeError::Backend),
            }
        } else {
            current
        };
        Ok(LocalObservation {
            region: self
                .regions
                .get(&binding.root)
                .copied()
                .unwrap_or(self.primary),
            position: position.to_array(),
            state,
        })
    }
    fn despawn(&mut self, binding: &EntityBinding) -> Result<(), BridgeError> {
        if self
            .world
            .play_bg
            .iter()
            .any(|p| binding.entities.contains(&p.entity) && p.rt.async_pending_count() != 0)
        {
            return Err(BridgeError::Backend);
        }
        if binding.entities.iter().any(|id| {
            self.world.alife_entity_exists(*id) && !self.world.alife_supported_entity(*id)
        }) {
            return Err(BridgeError::InvalidBinding);
        }
        if let Some(agent) = self.root_agents.get(&binding.root).copied() {
            let ids: BTreeSet<_> = binding.entities.iter().copied().collect();
            let mut states = self.world.capture_animators();
            states.retain_mut(|a| {
                if !ids.contains(&a.entity) {
                    return false;
                }
                if let Some(link) = self.world.prefab_links.get(&a.entity) {
                    a.entity = link.template_id;
                    true
                } else {
                    false
                }
            });
            let text = serde_yaml_ng::to_string(&states).map_err(|_| BridgeError::Backend)?;
            self.animation_cache.insert(agent, text);
        }
        self.world.alife_remove_entities(&binding.entities);
        Ok(())
    }
    fn retire(&mut self, binding: &EntityBinding) -> Result<(), BridgeError> {
        self.world.alife_remove_entities(&binding.entities);
        Ok(())
    }
    fn retire_into_region(&mut self, binding: &EntityBinding) -> Result<Vec<u64>, BridgeError> {
        let existing: Vec<_> = binding
            .entities
            .iter()
            .copied()
            .filter(|id| self.world.alife_entity_exists(*id))
            .collect();
        if !existing.contains(&binding.root) {
            self.world.alife_remove_entities(&existing);
            return Ok(Vec::new());
        }
        let owned: BTreeSet<_> = existing.iter().copied().collect();
        self.world.play_bg.retain(|p| !owned.contains(&p.entity));
        self.world.bg_sounds.retain(|p| !owned.contains(&p.owner));
        if let Some(id) = self.root_agents.get(&binding.root) {
            self.animation_cache.remove(id);
        }
        for id in &existing {
            self.world.bg_forget_entity(*id);
        }
        // Activate an authored ragdoll if available; otherwise preserve the
        // existing dead visual and body without creating a live agent.
        for id in &existing {
            self.world.set_ragdoll_active(*id, true);
        }
        Ok(existing)
    }
}
impl World {
    fn alife_entity_ids(&self) -> Vec<u64> {
        self.instances
            .iter()
            .map(|o| o.id)
            .chain(self.groups.iter().map(|o| o.id))
            .chain(self.lights.iter().map(|o| o.id))
            .chain(self.cameras.iter().map(|o| o.id))
            .chain(self.emitters.iter().map(|o| o.id))
            .chain(self.particles.iter().map(|o| o.id))
            .chain(self.decals.iter().map(|o| o.id))
            .chain(self.post_volumes.iter().map(|o| o.id))
            .chain(self.fog_volume_nodes.iter().map(|o| o.id))
            .chain(self.reflection_probe_nodes.iter().map(|o| o.id))
            .collect()
    }
    fn alife_entity_exists(&self, id: u64) -> bool {
        self.alife_entity_ids().contains(&id)
    }
    fn alife_supported_entity(&self, id: u64) -> bool {
        self.alife_entity_exists(id)
    }
    fn alife_region_entities(&self, region: RegionId, residency: &ResidencyRegistry) -> Vec<u64> {
        self.alife_entity_ids()
            .into_iter()
            .filter(|id| residency.owner(*id) == Some(region))
            .collect()
    }
    pub(super) fn alife_remove_entities(&mut self, ids: &[u64]) {
        let set: BTreeSet<_> = ids.iter().copied().collect();
        self.play_bg.retain(|p| !set.contains(&p.entity));
        self.bg_sounds.retain(|s| !set.contains(&s.owner));
        self.play_fx.retain(|(id, _)| !set.contains(id));
        for id in ids {
            if self.remove_gameplay_object(*id) {
                continue;
            }
            let slot = [
                EntityId::Camera(*id),
                EntityId::Decal(*id),
                EntityId::Emitter(*id),
                EntityId::Particles(*id),
                EntityId::PostVolume(*id),
                EntityId::FogVolume(*id),
                EntityId::ReflectionProbe(*id),
            ]
            .into_iter()
            .find_map(|e| self.slot_of(e));
            if let Some(slot) = slot {
                self.detach_children_of(*id);
                self.remove_entity(slot);
                self.particle_sim.forget_system(*id);
                self.bg_forget_entity(*id);
                if self.view_camera == Some(*id) {
                    self.view_camera = None;
                }
            }
        }
        self.child_order.roots.retain(|id| !set.contains(id));
        self.child_order.by_parent.retain(|id, children| {
            children.retain(|e| !set.contains(e));
            !set.contains(id)
        });
        self.recompute_hierarchy();
        self.touch();
        self.tag_version = self.tag_version.wrapping_add(1);
        self.prefab_instances
            .retain(|p| !p.entity_ids.iter().any(|id| set.contains(id)));
        self.rebuild_prefab_links();
        self.physics_joints
            .retain(|j| !set.contains(&j.a) && !set.contains(&j.b));
        self.play_fixed_previous.retain(|id, _| !set.contains(id));
        self.bg_spatial_stamp = f32::NEG_INFINITY;
    }
    pub(super) fn start_simulation(&mut self) {
        if self.project.alife.is_enabled() {
            self.alife_start();
        }
        if self.simulation_session.is_none() {
            if let Err(error) = self.start_scene_simulation() {
                log::warn!("scene simulation: {error}");
            }
        }
    }

    /// A single scene needs neither world definitions nor NPC services.
    /// Unsaved scenes have a session-local scene ID, never written to asset metadata.
    pub(super) fn start_scene_simulation(&mut self) -> Result<(), String> {
        if !self.playing || self.simulation_session.is_some() {
            return Err("scene simulation requires a fresh Play session".into());
        }
        let author = self.alife_authoring.as_ref();
        let region = author
            .and_then(|a| {
                a.components.iter().find_map(|node| match &node.component {
                    SceneAlifeComponent::Region { region, .. } => Some(*region),
                    _ => None,
                })
            })
            .unwrap_or_else(|| RegionId::new(1).unwrap());
        let path = self.active_scene_path().replace('\\', "/");
        let rel = path.strip_prefix("assets/").unwrap_or(&path);
        let scene = self
            .assets
            .uid_of(rel)
            .and_then(|uid| AssetUid::new(uid).ok())
            .or_else(|| author.map(|a| a.scene))
            .unwrap_or_else(|| AssetUid::new(u64::MAX).unwrap());
        let navigation = NavigationSystem::from_definitions(
            vec![RegionDefinition { id: region, scene }],
            Vec::new(),
        )
        .map_err(|e| format!("{e:?}"))?;
        let nodes = self.alife_entity_ids();
        let system = graphon_simulation::SimulationSystem::for_scene(
            SimulationRuntime::new(SimulationConfig::default(), SimulationRegistry::default()),
            navigation,
            region,
            scene,
            &nodes,
        )
        .map_err(|e| format!("{e:?}"))?;
        let mut session = SimulationSession::new(LivingWorld::from_system(system), region);
        session.static_entities.insert(region, nodes);
        if let Some(nav) = self.navmesh.clone() {
            session.navmeshes.insert(region, nav);
        }
        let objects = session.prepare_authored_objects(self, region)?;
        session
            .living
            .system
            .register_resident_objects(objects)
            .map_err(|e| format!("{e:?}"))?;
        self.simulation_session = Some(session);
        Ok(())
    }

    pub fn alife_gameplay_active(&self) -> bool {
        self.simulation_session
            .as_ref()
            .is_some_and(SimulationSession::gameplay_enabled)
    }

    pub fn alife_start(&mut self) {
        if !self.project.alife.is_enabled() || self.simulation_session.is_some() {
            return;
        }
        let config_root = self
            .project_path
            .parent()
            .unwrap_or(std::path::Path::new("."));
        let path = crate::simulation_config_files::SimulationConfigFile::World.path(config_root);
        let mut def: AlifeWorldDefinition = match std::fs::read_to_string(&path) {
            Ok(text) => match serde_yaml_ng::from_str(&text) {
                Ok(v) => v,
                Err(e) => {
                    log::warn!("A-Life definitions: {e}");
                    return;
                }
            },
            Err(e)
                if e.kind() == std::io::ErrorKind::NotFound && self.alife_authoring.is_some() =>
            {
                let Some(primary) = self.alife_authoring.as_ref().and_then(|author| {
                    author
                        .components
                        .iter()
                        .find_map(|node| match &node.component {
                            SceneAlifeComponent::Region { region, .. } => Some(*region),
                            _ => None,
                        })
                }) else {
                    log::warn!("A-Life requires an authored primary region");
                    return;
                };
                AlifeWorldDefinition {
                    primary,
                    regions: Vec::new(),
                    portals: Vec::new(),
                    agents: Vec::new(),
                    streaming: Vec::new(),
                    streaming_budget: Default::default(),
                    local_bakes: Vec::new(),
                    portal_capacity: BTreeMap::new(),
                    portal_markers: Vec::new(),
                    stream_primary: false,
                    opaque_shader_leases: BTreeMap::new(),
                    loot_prefab: None,
                    lod: LodConfig::default(),
                    channel_lod: Default::default(),
                }
            }
            Err(e) => {
                log::warn!("A-Life {}: {e}", path.display());
                return;
            }
        };
        // The global graph is project-wide, but only its registered scenes
        // participate in simulation. Each location may be opened directly.
        if !def.regions.is_empty() {
            let path = self.active_scene_path().replace('\\', "/");
            let rel = path.strip_prefix("assets/").unwrap_or(&path);
            let scene_uid = self
                .assets
                .uid_of(rel)
                .or_else(|| self.alife_authoring.as_ref().map(|a| a.scene.get()));
            let Some(region) = def
                .regions
                .iter()
                .find(|r| Some(r.scene.get()) == scene_uid)
            else {
                return;
            };
            def.primary = region.id;
        }
        if let Err(e) = self.alife_start_definition(def) {
            log::warn!("A-Life start: {e}");
        } else {
            let policy_path = crate::simulation_config_files::SimulationConfigFile::Cognition
                .path(path.parent().unwrap_or(std::path::Path::new(".")));
            match std::fs::read_to_string(&policy_path) {
                Ok(content) => {
                    match serde_yaml_ng::from_str::<AlifeCognitionDefinition>(&content) {
                        Ok(policy) => {
                            if let Err(e) = self.alife_configure_cognition(policy) {
                                log::warn!("A-Life cognition: {e}")
                            }
                        }
                        Err(e) => log::warn!("A-Life cognition {}: {e}", policy_path.display()),
                    }
                }
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => log::warn!("A-Life cognition {}: {e}", policy_path.display()),
            }
            if let Err(e) = self.alife_apply_authored_terrains() {
                log::warn!("A-Life .ges SmartTerrain: {e}");
            }
            let strategy_path = crate::simulation_config_files::SimulationConfigFile::Strategy
                .path(path.parent().unwrap_or(std::path::Path::new(".")));
            match std::fs::read_to_string(&strategy_path) {
                Ok(content) => match serde_yaml_ng::from_str::<StrategicDefinition>(&content) {
                    Ok(def) => {
                        if let Err(e) = self.alife_configure_strategy(def) {
                            log::warn!("A-Life strategy: {e}");
                        }
                    }
                    Err(e) => log::warn!("A-Life strategy {}: {e}", strategy_path.display()),
                },
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => log::warn!("A-Life strategy {}: {e}", strategy_path.display()),
            }
            if let Err(e) = self.alife_apply_scene_authoring() {
                log::warn!("A-Life .ges authoring: {e}");
            }
            let quests_path = crate::simulation_config_files::SimulationConfigFile::Quests
                .path(path.parent().unwrap_or(std::path::Path::new(".")));
            match std::fs::read_to_string(&quests_path) {
                Ok(content) => match serde_yaml_ng::from_str::<AlifeQuestDefinition>(&content) {
                    Ok(policy) => {
                        if let Err(e) = self.alife_configure_quests(policy) {
                            log::warn!("A-Life quests: {e}");
                        }
                    }
                    Err(e) => log::warn!("A-Life quests {}: {e}", quests_path.display()),
                },
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => log::warn!("A-Life quests {}: {e}", quests_path.display()),
            }
            if let Some(s) = self.simulation_session.as_mut() {
                s.initial = true;
            }
            self.alife_frame(0.0);
        }
    }
    pub fn alife_start_definition(&mut self, mut def: AlifeWorldDefinition) -> Result<(), String> {
        if !self.playing || !self.project.alife.is_enabled() || self.simulation_session.is_some() {
            return Err("A-Life requires an opt-in Play session".into());
        }
        if self.alife_authoring.is_some() {
            self.alife_validate_scene_authoring()?;
        }
        self.alife_merge_authored(&mut def)?;
        let portal_yaw = self.alife_resolve_portal_markers(&mut def)?;
        let mut registry = NpcDomain::default();
        for a in &def.agents {
            if !a.presentation.valid() {
                return Err("invalid agent presentation".into());
            }
            let mut r = AgentRecord::new(a.id, a.prefab, a.region, a.max_health);
            r.position = a.position;
            r.inventory = a.inventory.clone();
            r.intent = a.intent;
            r.simulation_profile = a.simulation_profile;
            r.channel_preferences = a.channel_preferences.clone();
            registry.register(r).map_err(|e| e.to_string())?;
        }
        let mut living = LivingWorld::new(SimulationRuntime::new(self.project.alife, registry));
        living
            .configure_channel_lod(def.channel_lod.clone())
            .map_err(|e| format!("{e:?}"))?;
        living.system.navigation =
            NavigationSystem::from_definitions(def.regions.clone(), def.portals)
                .map_err(|e| format!("{e:?}"))?;
        let mut navmeshes = BTreeMap::new();
        for r in &def.regions {
            living
                .system
                .residency
                .register(r.id, r.scene)
                .map_err(|e| format!("{e:?}"))?;
            let nav = if r.id == def.primary {
                self.navmesh.clone()
            } else {
                read_region_nav(&self.assets, r)?
            };
            if let Some(nav) = nav {
                navmeshes.insert(r.id, nav);
            }
        }
        let quantum = self.project.alife.tick_micros();
        let authored_bakes: BTreeSet<_> = def.local_bakes.iter().map(|b| b.region).collect();
        for bake in def.local_bakes {
            living
                .system
                .navigation
                .set_bake(bake)
                .map_err(|e| format!("{e:?}"))?;
        }
        for r in &def.regions {
            if !authored_bakes.contains(&r.id) {
                let bake = if let Some(nav) = navmeshes.get(&r.id) {
                    bake_region_portals(&living.system.navigation, r.id, nav, quantum)
                } else {
                    RegionNavBake {
                        region: r.id,
                        links: Vec::new(),
                    }
                };
                living
                    .system
                    .navigation
                    .set_bake(bake)
                    .map_err(|e| format!("{e:?}"))?;
            }
        }
        for (portal, capacity) in def.portal_capacity {
            living
                .set_portal_capacity(portal, capacity)
                .map_err(|e| format!("{e:?}"))?;
        }
        let mut presentation = BTreeMap::new();
        for a in def.agents {
            if living.system.navigation.region(a.region).is_none() {
                return Err("agent references unknown region".into());
            }
            if let Some(to) = a.destination {
                let nav = navmeshes
                    .get(&a.region)
                    .ok_or("agent route requires region NavMesh")?;
                let paths = start_paths(
                    &living.system.navigation,
                    a.region,
                    a.position,
                    nav,
                    quantum,
                );
                living
                    .set_destination_from_paths_profile(
                        a.id,
                        to,
                        a.class,
                        1,
                        0,
                        travel_speed_permille(a.presentation.speed_mps),
                        &paths,
                    )
                    .map_err(|e| format!("{e:?}"))?;
            }
            presentation.insert(a.id, a.presentation);
        }
        if !def.lod.valid() {
            return Err("invalid LOD configuration".into());
        }
        if !def.streaming_budget.valid()
            || def
                .streaming
                .iter()
                .any(|p| !p.valid() || living.system.navigation.region(p.region).is_none())
            || def
                .streaming
                .iter()
                .map(|p| p.region)
                .collect::<BTreeSet<_>>()
                .len()
                != def.streaming.len()
        {
            return Err("invalid streaming policy or budget".into());
        }
        living.initialize_decisions();
        let mut session = SimulationSession::new(living, def.primary);
        session.names = AlifeDisplayNames::load(&self.project_path);
        session.portal_yaw = portal_yaw;
        session.stream_primary = def.stream_primary;
        session.opaque_shader_leases = def.opaque_shader_leases;
        session.loot_prefab = def.loot_prefab;
        session.asset_keep = Some(AssetKeep::capture(self));
        session.navmeshes = navmeshes;
        session.presentation = presentation;
        session.streaming = def.streaming;
        session.streaming_budget = def.streaming_budget;
        session.lod_config = def.lod;
        let settings = self.project.alife.settings();
        session.lod_config.max_online = settings.max_active_agents as usize;
        session.lod_config.max_changes = settings.max_materializations_per_frame as usize;
        session.mark_loaded(def.primary, self.alife_entity_ids(), self.navmesh.clone())?;
        let authored = session.prepare_authored_objects(self, def.primary)?;
        session
            .living
            .system
            .register_resident_objects(authored)
            .map_err(|e| format!("{e:?}"))?;
        if !session.stream_primary {
            session
                .living
                .system
                .residency
                .pin(def.primary, Pin::Session)
                .map_err(|e| format!("{e:?}"))?;
        } else {
            let names = self
                .probe_volumes
                .iter_mut()
                .enumerate()
                .map(|(i, p)| {
                    p.name = format!("@alife/{}/{i}/{}", def.primary.get(), p.name);
                    p.name.clone()
                })
                .collect();
            session.region_probes.insert(def.primary, names);
        }
        session
            .living
            .system
            .residency
            .pin(def.primary, Pin::Player)
            .map_err(|e| format!("{e:?}"))?;
        self.simulation_session = Some(session);
        Ok(())
    }
    fn alife_resolve_portal_markers(
        &self,
        def: &mut AlifeWorldDefinition,
    ) -> Result<BTreeMap<PortalId, f32>, String> {
        let mut yaw = BTreeMap::new();
        let mut seen = BTreeSet::new();
        let mut worlds = BTreeMap::<RegionId, World>::new();
        for markers in &def.portal_markers {
            if !seen.insert(markers.portal) || markers.exit_entity == 0 || markers.entry_entity == 0
            {
                return Err("invalid or duplicate portal markers".into());
            }
            let portal = def
                .portals
                .iter_mut()
                .find(|p| p.id == markers.portal)
                .ok_or("marker references unknown portal")?;
            let mut headings = Vec::with_capacity(2);
            for (region, id, output) in [
                (portal.from, markers.exit_entity, &mut portal.exit),
                (portal.to, markers.entry_entity, &mut portal.entry),
            ] {
                let transform = if region == def.primary {
                    self.world_transform_of(id)
                } else {
                    if !worlds.contains_key(&region) {
                        let def = def
                            .regions
                            .iter()
                            .find(|r| r.id == region)
                            .ok_or("unknown marker region")?;
                        let rel = self
                            .assets
                            .path_of(def.scene.get())
                            .ok_or("marker region asset UID not resolved")?;
                        let scene = crate::scene::SceneData::load(
                            &crate::gltf::resolve_asset_path(rel).to_string_lossy(),
                            &self.assets,
                        )?;
                        worlds.insert(region, World::from_scene_in(&scene, &self.assets));
                    }
                    worlds.get(&region).and_then(|w| w.world_transform_of(id))
                }
                .filter(|m| m.is_finite())
                .ok_or("portal marker entity has no finite transform")?;
                *output = transform.w_axis.truncate().to_array();
                headings.push(
                    portal_heading(transform)
                        .ok_or("portal marker forward must have a horizontal component")?,
                );
            }
            yaw.insert(markers.portal, headings[1] - headings[0]);
        }
        Ok(yaw)
    }
    /// Current source fingerprints for authoring explicit opaque shader leases.
    /// A failed graph serialization returns an error, never a partial set.
    pub fn alife_opaque_shader_fingerprints(&self) -> Result<Vec<(String, u64)>, String> {
        opaque_shader_fingerprints(self)
    }
    pub fn alife_player_region(&self) -> Option<RegionId> {
        self.simulation_session
            .as_ref()
            .filter(|s| s.gameplay_enabled())
            .map(|s| s.player_region)
    }
    /// Transfer a closed player/vehicle assembly through a loaded portal.
    /// Descendants, joint-connected bodies and complete prefab instances
    /// move together, preserving their IDs, velocities and joint anchors.
    pub fn alife_transition_player(
        &mut self,
        portal_id: PortalId,
        root: u64,
        class: u8,
        root_height: f32,
        radius: f32,
        half_height: f32,
    ) -> Result<(), String> {
        let mut s = self.simulation_session.take().ok_or("no A-Life session")?;
        let result = (|| {
            if !self.playing
                || ![root_height, radius, half_height]
                    .iter()
                    .all(|n| n.is_finite() && *n >= 0.)
                || radius <= 0.
            {
                return Err("invalid player capsule".into());
            }
            let portal = s
                .living
                .system
                .navigation
                .portal(portal_id)
                .cloned()
                .ok_or("unknown portal")?;
            if portal.from != s.player_region || !NavigationGraph::allowed(&portal, class) {
                return Err("player portal is closed or in another region".into());
            }
            if !s.living.system.residency.loaded(portal.to) {
                return Err("destination region is not loaded; request it first".into());
            }
            if s.living.system.bridge.agent_for(root).is_some() {
                return Err("use the agent bridge for an A-Life NPC".into());
            }
            let Some(object) = self.instances.iter().find(|o| o.id == root) else {
                return Err("player root must be a mesh entity".into());
            };
            if object.parent.is_some() || object.ragdoll {
                return Err("player root must be independent and not ragdoll".into());
            }
            let current = self.bg_self_pos(root).ok_or("player pose is missing")?;
            if (current - Vec3::Y * root_height).distance(Vec3::from_array(portal.exit)) > 2. {
                return Err("player is outside the portal exit".into());
            }
            let mut ids = BTreeSet::from([root]);
            // Fixed-point closure: a trailer can be joined but not parented,
            // and its prefab may contain further children or other joints.
            loop {
                let previous = ids.len();
                for id in self.alife_entity_ids() {
                    if self
                        .entity_local_parent_of(id)
                        .and_then(|(_, p)| p)
                        .is_some_and(|p| ids.contains(&p))
                    {
                        ids.insert(id);
                    }
                }
                for joint in &self.physics_joints {
                    if ids.contains(&joint.a) || ids.contains(&joint.b) {
                        ids.insert(joint.a);
                        ids.insert(joint.b);
                    }
                }
                for prefab in &self.prefab_instances {
                    if prefab.entity_ids.iter().any(|id| ids.contains(id)) {
                        ids.extend(prefab.entity_ids.iter().copied());
                    }
                }
                if ids.len() == previous {
                    break;
                }
            }
            // Do not drag a fixed anchor, world geometry, or another NPC.
            if self.instances.iter().any(|o| {
                ids.contains(&o.id)
                    && (o.ragdoll
                        || o.physics
                            .is_some_and(|p| p.kind == graphon_physics::BodyKind::Static))
            }) {
                return Err("assembly contains a static anchor or ragdoll".into());
            }
            if ids
                .iter()
                .any(|id| s.living.system.bridge.agent_for(*id).is_some())
            {
                return Err("assembly contains an independently owned NPC".into());
            }
            if ids.iter().any(|id| {
                self.entity_local_parent_of(*id)
                    .is_none_or(|(_, parent)| parent.is_some_and(|p| !ids.contains(&p)))
            }) {
                return Err("assembly contains an external parent".into());
            }
            let entities: Vec<_> = ids.iter().copied().collect();
            s.living
                .system
                .residency
                .validate_transfer(portal.from, portal.to, &entities)
                .map_err(|e| format!("{e:?}"))?;
            let nav = s
                .navmeshes
                .get(&portal.to)
                .ok_or("destination NavMesh is missing")?;
            let entry = Vec3::from_array(portal.entry);
            let snapped = crate::nav::snap_to_navmesh(nav, entry)
                .filter(|p| p.distance(entry) <= 2.)
                .ok_or("portal entry is not navigable")?;
            let rotation =
                glam::Quat::from_rotation_y(s.portal_yaw.get(&portal_id).copied().unwrap_or(0.));
            let motion = portal_motion(current, snapped + Vec3::Y * root_height, rotation);
            let center = snapped + Vec3::Y * root_height.max(radius + half_height);
            let phys = self
                .play_physics
                .as_ref()
                .ok_or("physics world is missing")?;
            if phys
                .overlap_capsule(
                    center,
                    radius,
                    half_height,
                    glam::Quat::IDENTITY,
                    u16::MAX,
                    false,
                    Some(root),
                )
                .iter()
                .any(|(id, depth)| !ids.contains(id) && *depth > 1e-4)
            {
                return Err("portal entry is occupied".into());
            }
            for id in &ids {
                if phys.body_kind(*id).is_some() {
                    let hits = phys
                        .overlap_body_transformed(*id, motion, rotation)
                        .ok_or("missing assembly collider")?;
                    if hits
                        .iter()
                        .any(|(other, depth)| !ids.contains(other) && *depth > 1e-4)
                    {
                        return Err("assembly destination collider overlaps the world".into());
                    }
                }
            }
            // Preflight logical ownership and generation before touching physics.
            let mut relocations = Vec::new();
            for node in &ids {
                let registry = s.living.system.entities();
                if let Some(id) = registry.object_for_node(*node) {
                    if s.living.system.subsystems.has_pending(id)
                        || s.suspended_physics.contains_key(&id)
                    {
                        return Err(
                            "resume physics and drain transitions before portal transfer".into(),
                        );
                    }
                    let record = registry
                        .object(id)
                        .ok_or("missing persistent assembly record")?;
                    let transform = self
                        .world_transform_of(*node)
                        .ok_or("missing persistent assembly transform")?;
                    relocations.push((
                        id,
                        record.generation(),
                        (motion * transform).to_cols_array(),
                    ));
                }
            }
            s.living
                .runtime()
                .registry()
                .validate_object_relocations(portal.from, portal.to, &relocations)
                .map_err(|e| e.to_string())?;
            self.alife_transform_assembly(&ids, motion, rotation)?;
            s.living
                .system
                .residency
                .transfer_entities(portal.from, portal.to, &entities)
                .expect("prevalidated synchronous residency transfer");
            s.living
                .system
                .relocate_objects(portal.from, portal.to, &relocations)
                .expect("prevalidated synchronous persistent relocation");

            s.living
                .system
                .residency
                .pin(portal.to, Pin::Player)
                .map_err(|e| format!("{e:?}"))?;
            s.living.system.residency.unpin(portal.from, Pin::Player);
            s.player_region = portal.to;
            Ok(())
        })();
        self.simulation_session = Some(s);
        result
    }
    /// Register an additive scene in a Play session without a gameplay world definition.
    pub fn simulation_register_region(
        &mut self,
        id: RegionId,
        scene: AssetUid,
    ) -> Result<(), String> {
        let session = self
            .simulation_session
            .as_mut()
            .ok_or("no simulation session")?;
        if session.gameplay_enabled() {
            return Err("gameplay regions are defined by the world definition".into());
        }
        let system = &mut session.living.system;
        if system.residency.scene(id).is_some()
            || system.navigation.regions().any(|r| r.scene == scene)
        {
            return Err("duplicate region or scene".into());
        }
        if self.assets.path_of(scene.get()).is_none() {
            return Err("region scene UID not resolved".into());
        }
        system
            .navigation
            .add_region(RegionDefinition { id, scene })
            .map_err(|e| format!("{e:?}"))?;
        system
            .residency
            .register(id, scene)
            .map_err(|e| format!("{e:?}"))
    }

    pub fn alife_request_region(&mut self, region: RegionId) -> Result<(), String> {
        self.simulation_request_region(region)
    }

    pub fn simulation_request_region(&mut self, region: RegionId) -> Result<(), String> {
        let mut s = self
            .simulation_session
            .take()
            .ok_or("no simulation session")?;
        let result = s.request_load(self, region);
        self.simulation_session = Some(s);
        result
    }
    pub fn alife_cancel_region_load(&mut self, region: RegionId) -> Result<(), String> {
        let s = self
            .simulation_session
            .as_mut()
            .ok_or("no A-Life session")?;
        if s.living.system.residency.state(region) != Some(ResidencyState::Loading) {
            return Err("region is not loading".into());
        }
        if s.living.system.residency.pinned(region) {
            return Err("region is pinned".into());
        }
        s.cancel_load(region);
        Ok(())
    }
    pub fn alife_unload_region(&mut self, region: RegionId) -> Result<(), String> {
        self.simulation_unload_region(region)
    }

    pub fn simulation_unload_region(&mut self, region: RegionId) -> Result<(), String> {
        let mut s = self.simulation_session.take().ok_or("no A-Life session")?;
        s.capture_portable_graphs(self);
        let result = s.unload(self, region);
        s.bind_portable_graphs(self, false);
        self.simulation_session = Some(s);
        result
    }
    pub fn alife_pin_region(&mut self, region: RegionId, pin: Pin) -> Result<(), String> {
        self.simulation_session
            .as_mut()
            .ok_or("no A-Life session")?
            .living
            .system
            .residency
            .pin(region, pin)
            .map_err(|e| format!("{e:?}"))
    }
    pub fn alife_unpin_region(&mut self, region: RegionId, pin: Pin) {
        if let Some(s) = self.simulation_session.as_mut() {
            s.living.system.residency.unpin(region, pin);
        }
    }
    /// Ordinary gameplay spawns (not bridge-owned NPCs) acquire region
    /// ownership immediately; the region containing the spawn position wins,
    /// with the player's loaded region as the deterministic fallback.
    pub(super) fn alife_register_spawn(
        &mut self,
        ids: &[u64],
        position: Vec3,
    ) -> Result<(), String> {
        let Some(s) = self.simulation_session.as_mut() else {
            return Ok(());
        };
        if !position.is_finite() {
            return Err("invalid regional spawn position".into());
        }
        let region = s
            .streaming
            .iter()
            .filter(|p| s.living.system.residency.loaded(p.region) && p.distance(position) == 0.)
            .map(|p| p.region)
            .min()
            .unwrap_or(s.player_region);
        s.living
            .system
            .residency
            .adopt_entities(region, ids)
            .map_err(|e| format!("regional spawn: {e:?}"))
    }
    /// Explicit opt-in for real, region-owned scene objects. Category and
    /// profile are author/caller data, never inferred from names or tags.
    pub fn simulation_register_entity(
        &mut self,
        node_uid: u64,
        kind: SimulationEntityKind,
        profile: SimulationProfile,
    ) -> Result<AgentId, String> {
        let transform = self
            .world_transform_of(node_uid)
            .filter(|m| m.is_finite())
            .ok_or("simulation node has no finite transform")?
            .to_cols_array();
        if !self.instances.iter().any(|o| o.id == node_uid)
            && !self.groups.iter().any(|o| o.id == node_uid)
        {
            return Err("unsupported simulation node kind".into());
        }
        let s = self
            .simulation_session
            .as_mut()
            .ok_or("no Simulation LOD session")?;
        if s.living.system.bridge.agent_for(node_uid).is_some() {
            return Err("node already owned by NPC".into());
        }
        let region = s
            .living
            .system
            .residency
            .owner(node_uid)
            .ok_or("simulation node has no region owner")?;
        if !s.living.system.residency.loaded(region) {
            return Err("simulation node region not loaded".into());
        }
        let objects = s
            .living
            .system
            .register_resident_objects(vec![(
                kind,
                profile,
                SimulationObjectState {
                    node_uid,
                    region,
                    transform,
                },
            )])
            .map_err(|e| format!("{e:?}"))?;
        Ok(objects[0])
    }
    pub fn simulation_object_for_node(&self, node_uid: u64) -> Option<AgentId> {
        self.simulation_session
            .as_ref()?
            .living
            .system
            .entities()
            .object_for_node(node_uid)
    }
    pub fn simulation_object(&self, id: AgentId) -> Option<&SimulationObjectRecord> {
        self.simulation_session
            .as_ref()?
            .living
            .system
            .entities()
            .object(id)
    }
    pub(super) fn alife_on_destroy(&mut self, id: u64, previous: Option<Mat4>) {
        if let Some(s) = self.simulation_session.as_mut() {
            let system = &mut s.living.system;
            if let Some(object) = system.entities().object_for_node(id).filter(|object| {
                previous.is_some()
                    && system.entities().object(*object).is_some_and(|o| {
                        o.lifecycle().representation()
                            == graphon_simulation::RepresentationPhase::Attached
                    })
            }) {
                let transform = previous
                    .filter(|m| m.is_finite())
                    .map(|m| m.to_cols_array())
                    .unwrap_or_else(|| {
                        system
                            .entities()
                            .object(object)
                            .unwrap()
                            .payload()
                            .transform
                    });
                if let Err(e) = system.destroy_resident(object, transform) {
                    log::error!("Simulation object destruction: {e:?}");
                } else {
                    s.suspended_physics.remove(&object);
                    s.suspended_animation.remove(&object);
                    s.suspended_rendering.remove(&object);
                    s.suspended_audio.remove(&object);
                    s.suspended_loop_clocks.remove(&object);
                    s.suspended_behavior.remove(&object);
                    s.suspended_navigation.remove(&object);
                    s.suspended_perception.remove(&object);
                    s.render_quality.remove(&object);
                    s.disable_auto_rendering(object);
                    s.billboard_materials.remove(&object);
                }
            }
            s.living.system.residency.release_entity(id);
            s.living.system.bridge.forget_child(id);
            s.living.system.bridge.forget_corpse_entity(id);
            s.gc_pending = true;
        }
    }
    pub(super) fn alife_portable_graph_suspended(
        &self,
        entity: u64,
        graph_uid: u64,
        graph: &crate::behavior_graph::BehaviorGraph,
        rt: &crate::behavior_graph::BgRuntime,
    ) -> bool {
        let Some(s) = self.simulation_session.as_ref() else {
            return false;
        };
        let Some(id) = s.living.system.bridge.agent_for(entity) else {
            return false;
        };
        let Some(record) = s.living.runtime().registry().get(id) else {
            return false;
        };
        s.living
            .system
            .bridge
            .binding(id)
            .is_some_and(|b| b.root == entity)
            && s.living
                .cognition
                .matches_logical_graph(record.archetype, graph)
            && (s.living.behavior_execution(id) != ActionExecution::Online
                || s.portable_graph_owners.get(&id) != Some(&(entity, graph_uid))
                || s.living
                    .cognition
                    .portable_ready_at(record, Some(rt), s.living.runtime().clock().tick())
                    .is_none_or(|at| at > s.living.runtime().clock().tick()))
    }
    pub(super) fn alife_behavior_interval(&self, entity: u64) -> f32 {
        let Some(s) = self.simulation_session.as_ref() else {
            return 0.;
        };
        let Some(id) = s.living.system.bridge.agent_for(entity) else {
            return 0.;
        };
        let lod = s.living.behavior_lod(id);
        if lod == AiLod::Full {
            return 0.;
        }
        let Some(r) = s.living.runtime().registry().get(id) else {
            return 0.;
        };
        let profile = r.simulation_profile;
        let micros = match lod {
            AiLod::Full => profile.full_micros,
            AiLod::Reduced => profile.reduced_micros,
            AiLod::Abstract => profile.abstract_micros,
            AiLod::Strategic => profile.strategic_micros,
        };
        (micros.get() as f64 / 1e6).min(f64::from(f32::MAX)) as f32
    }
    pub fn alife_nav_for(&self, entity: u64) -> Option<Arc<crate::nav::NavMeshData>> {
        if let Some(s) = &self.simulation_session {
            if !s.gameplay_enabled()
                && s.living.system.residency.owner(entity).unwrap_or(s.primary) == s.primary
            {
                return self.navmesh.clone();
            }
            if let Some(region) = s
                .living
                .system
                .bridge
                .agent_for(entity)
                .and_then(|id| s.living.system.bridge.region(id))
                .or_else(|| s.living.system.residency.owner(entity))
            {
                return s.navmeshes.get(&region).cloned();
            }
        }
        if let Some(s) = &self.simulation_session {
            return s.navmeshes.get(&s.player_region).cloned();
        }
        self.navmesh.clone()
    }
    pub(super) fn alife_frame(&mut self, dt: f32) {
        let Some(mut s) = self.simulation_session.take() else {
            return;
        };
        s.subsystem_frame = s
            .subsystem_frame
            .checked_add(1)
            .expect("subsystem frame counter exhausted");
        s.living.system.subsystems.begin_frame(s.subsystem_frame);
        if !s.gameplay_enabled() {
            s.poll_loads(self);
            s.process_subsystems(self);
            s.process_auto_rendering(self);
            self.simulation_session = Some(s);
            return;
        }
        s.capture_portable_graphs(self);
        let mut volumes = vec![ObservationVolume {
            region: s.player_region,
            position: self.play_cam.pos.to_array(),
            radius: 96.0,
        }];
        for agent in s.living.system.bridge.agents().take(2048) {
            if let Some(r) = s.living.runtime().registry().get(agent) {
                volumes.push(ObservationVolume {
                    region: r.region,
                    position: r.position,
                    radius: 45.0,
                });
            }
        }
        let _ = s.living.set_observers(&volumes);
        s.poll_loads(self);
        s.process_subsystems(self);
        s.auto_stream(self);
        if dt.is_finite() && dt >= 0. {
            let nanos = f64::from(dt) * 1e9 + s.fractional_ns;
            if nanos < u64::MAX as f64 {
                s.fractional_ns = nanos - nanos.floor();
                let elapsed = Duration::from_nanos(nanos.floor() as u64);
                let mut executor = crate::alife_executor::AlifeBatchExecutor::with_reusable_scratch(
                    &self.behavior_executor,
                    64,
                    std::mem::take(&mut s.batch_scratch),
                );
                if let Err(e) = s.living.advance_with_calendar(
                    elapsed,
                    &mut executor,
                    |_| Action::None,
                    &mut s.reports,
                    |committed| {
                        let utc = self.time_state.utc_at_committed_tick(committed);
                        self.time_of_day
                            .seasons
                            .season(
                                utc,
                                self.time_of_day.clock.utc_offset_minutes,
                                self.time_of_day.observer.latitude_deg,
                            )
                            .map(|(season, _)| season)
                    },
                ) {
                    log::warn!("A-Life advance: {e:?}");
                }
                s.batch_scratch = executor.into_reusable_scratch();
                for delivery in s.living.strategic.drain_deliveries() {
                    let Some(agent) = AgentId::new(delivery.listener).ok() else {
                        continue;
                    };
                    let Some(binding) = s.living.system.bridge.binding(agent) else {
                        continue;
                    };
                    let event = &delivery.event;
                    <World as crate::behavior_graph::BgHost>::post_event(
                        self,
                        crate::behavior_graph::BgEvent::new(
                            "alife-world-event",
                            0,
                            binding.root,
                            [
                                (
                                    "kind",
                                    crate::behavior_graph::BgValue::Str(format!(
                                        "{:?}",
                                        event.kind.class()
                                    )),
                                ),
                                (
                                    "id",
                                    crate::behavior_graph::BgValue::Str(event.id.get().to_string()),
                                ),
                                (
                                    "key",
                                    crate::behavior_graph::BgValue::Str(event.key.to_string()),
                                ),
                            ],
                        ),
                    );
                }
            }
        }
        let mut candidates: BTreeSet<_> = s.living.lod.tracked().collect();
        candidates.extend(s.living.system.bridge.agents());
        candidates.extend(s.living.channel_lod().tracked());
        if !s.living.channel_lod().config().is_empty() {
            candidates.extend(s.living.runtime().registry().channel_preferred());
        }
        candidates.extend(s.lod_overrides.keys().copied());
        candidates.extend(
            s.presentation
                .iter()
                .filter(|(_, p)| p.critical)
                .map(|(id, _)| *id),
        );
        for r in s.living.system.navigation.regions() {
            candidates.extend(
                s.living.spatial.query(
                    r.id,
                    self.play_cam.pos.to_array(),
                    (s.lod_config.strategic + s.lod_config.hysteresis)
                        .max(s.living.channel_lod().max_distance()),
                ),
            );
        }
        let eye = self.play_cam.pos;
        let forward = super::camera::camera_dir(self.play_cam.yaw, self.play_cam.pitch);
        let tick = s.living.runtime().clock().tick();
        let inputs: Vec<_> = candidates
            .into_iter()
            .filter_map(|id| {
                let r = s
                    .living
                    .runtime()
                    .registry()
                    .get(id)
                    .filter(|r| r.is_alive())?;
                let delta = Vec3::from_array(r.position) - eye;
                let distance = delta.length();
                let visible =
                    distance < s.lod_config.reduced && delta.normalize_or_zero().dot(forward) > 0.3;
                Some(LodInput {
                    agent: r.id,
                    distance,
                    resident: s.living.system.residency.loaded(r.region),
                    critical: s.presentation.get(&id).is_some_and(|p| p.critical),
                    visible,
                    audible: distance < 15.,
                    override_lod: s.lod_overrides.get(&id).copied(),
                })
            })
            .collect();
        let regions = s
            .living
            .system
            .bridge
            .agents()
            .filter_map(|id| {
                Some((
                    s.living.system.bridge.binding(id)?.root,
                    s.living.system.bridge.region(id)?,
                ))
            })
            .collect();
        let root_agents = s
            .living
            .system
            .bridge
            .agents()
            .filter_map(|id| Some((s.living.system.bridge.binding(id)?.root, id)))
            .collect();
        let was_online: BTreeSet<_> = s.living.system.bridge.agents().collect();
        let mut backend = WorldAgentBackend {
            world: self,
            primary: s.primary,
            navmeshes: &s.navmeshes,
            regions,
            presentation: &s.presentation,
            root_agents,
            animation_cache: &mut s.animation_cache,
            templates: &mut s.templates,
            initial: s.initial,
            visibility_distance: s.lod_config.reduced,
        };
        let representation_inputs: Vec<_> = inputs
            .iter()
            .copied()
            .filter(|i| !s.retry_lod.get(&i.agent).is_some_and(|due| *due > tick))
            .collect();
        let changes = s.living.apply_lod_with_channels(
            s.lod_config,
            &representation_inputs,
            &inputs,
            &mut backend,
        );
        s.initial = false;
        drop(backend);
        for (id, result) in changes {
            if result.is_err() {
                s.retry_lod
                    .insert(id, SimulationTick::new(tick.get().saturating_add(5)));
            } else {
                s.retry_lod.remove(&id);
            }
            if result.is_ok()
                && was_online.contains(&id)
                && s.living.system.bridge.binding(id).is_none()
            {
                if let Some(t) =
                    s.living.travel(id).cloned().filter(|t| {
                        matches!(t.status, TravelStatus::Moving | TravelStatus::Waiting)
                    })
                {
                    let record = s.living.runtime().registry().get(id).unwrap();
                    let paths = s.navmeshes.get(&record.region).map(|nav| {
                        start_paths(
                            &s.living.system.navigation,
                            record.region,
                            record.position,
                            nav,
                            s.living.runtime().clock().tick_micros(),
                        )
                    });
                    if paths.as_ref().is_none_or(|paths| {
                        s.living
                            .set_destination_from_paths_profile(
                                id,
                                t.route.destination,
                                t.class,
                                t.danger_weight,
                                t.load_permille,
                                t.speed_permille,
                                paths,
                            )
                            .is_err()
                    }) {
                        s.living.mark_travel_unreachable(id);
                    }
                }
                s.online_paths.remove(&id);
            }
        }
        // Only a successful host operation can advance the applied Physics LOD.
        // Animation and Perception are independently owned by their adapters:
        // do not acknowledge their unexecuted policy requests here.
        if let Some(physics) = self.play_physics.as_mut() {
            s.living.confirm_presentation_channel(
                SimulationChannel::Physics,
                |decision, binding| {
                    let Some(binding) = binding else {
                        return !decision.desired.online();
                    };
                    let cap = match decision.desired {
                        AiLod::Full => 0,
                        AiLod::Reduced => 8,
                        AiLod::Abstract => 6,
                        AiLod::Strategic => 4,
                    };
                    let mut changed = Vec::new();
                    let mut succeeded = true;
                    for &entity in &binding.entities {
                        if physics.body_kind(entity) != Some(graphon_physics::BodyKind::Dynamic) {
                            continue;
                        }
                        let Some(old) = physics.velocity_iteration_cap(entity) else {
                            succeeded = false;
                            break;
                        };
                        if old != cap {
                            if !physics.set_velocity_iteration_cap(entity, cap) {
                                succeeded = false;
                                break;
                            }
                            changed.push((entity, old));
                        }
                    }
                    if !succeeded {
                        for (entity, old) in changed {
                            if !physics.set_velocity_iteration_cap(entity, old) {
                                log::error!(
                                    "Simulation Physics LOD rollback failed for entity {entity}"
                                );
                            }
                        }
                    }
                    succeeded
                },
            );
            // Newly materialized bodies also inherit the last confirmed
            // quality; a failed promotion must not leak its desired quality.
            if s.living
                .channel_lod()
                .config()
                .contains_key(&SimulationChannel::Physics)
            {
                for id in s.living.system.bridge.agents() {
                    let Some(lod) = s
                        .living
                        .channel_lod()
                        .observed(SimulationChannel::Physics, id)
                    else {
                        continue;
                    };
                    let cap = match lod {
                        AiLod::Full => 0,
                        AiLod::Reduced => 8,
                        AiLod::Abstract => 6,
                        AiLod::Strategic => 4,
                    };
                    if let Some(binding) = s.living.system.bridge.binding(id) {
                        for &entity in &binding.entities {
                            if physics.body_kind(entity) == Some(graphon_physics::BodyKind::Dynamic)
                                && physics.velocity_iteration_cap(entity) != Some(cap)
                                && !physics.set_velocity_iteration_cap(entity, cap)
                            {
                                log::warn!("Simulation Physics LOD could not restore applied quality for entity {entity}");
                            }
                        }
                    }
                }
            }
        }
        s.process_auto_rendering(self);
        s.drive_online(self, dt);
        // Independent channel policies report observed host residency only
        // after their actual runtime adapters have processed the frame.
        if s.living
            .channel_lod()
            .config()
            .contains_key(&SimulationChannel::Animation)
            || s.living
                .channel_lod()
                .config()
                .contains_key(&SimulationChannel::Perception)
        {
            for input in &inputs {
                let id = input.agent;
                let online = s.living.system.bridge.binding(id).is_some();
                let animation = if !online {
                    AiLod::Strategic
                } else if s.suspended_animation.contains_key(&id) {
                    AiLod::Abstract
                } else {
                    AiLod::Full
                };
                let perception = if !online {
                    AiLod::Strategic
                } else if s.suspended_perception.contains_key(&id) {
                    AiLod::Abstract
                } else {
                    AiLod::Full
                };
                s.living.rendering_lod_mut().observe(
                    SimulationChannel::Animation,
                    id,
                    animation,
                    tick.get(),
                );
                s.living.rendering_lod_mut().observe(
                    SimulationChannel::Perception,
                    id,
                    perception,
                    tick.get(),
                );
            }
        }
        s.bind_portable_graphs(self, false);
        // Dispatch only the current physical lease, after this frame's LOD decisions.
        for event in s.living.cognition.behavior.drain_events() {
            let (name, agent, action, token, work, cursor) = match event {
                BehaviorEvent::Requested(t) => {
                    let now = s.living.runtime().clock().tick();
                    if t.execution != ActionExecution::Online
                        || s.living.behavior_execution(t.token.agent) != ActionExecution::Online
                        || !s.living.cognition.behavior.accepts(
                            t.token,
                            ActionExecution::Online,
                            now,
                        )
                    {
                        continue;
                    }
                    let Some(record) = s.living.runtime().registry().get(t.token.agent) else {
                        continue;
                    };
                    let Some(intent) = record.intent.filter(|i| i.action == t.action) else {
                        continue;
                    };
                    if s.living.cognition.behavior.start(t.token, now).is_err() {
                        continue;
                    }
                    (
                        "alife-action-request",
                        t.token.agent,
                        t.action.get().to_string(),
                        t.token.generation.to_string(),
                        t.invocation_id().to_string(),
                        intent.cursor.to_string(),
                    )
                }
                BehaviorEvent::Materialized(id) => (
                    "alife-materialized",
                    id,
                    String::new(),
                    String::new(),
                    String::new(),
                    String::new(),
                ),
                BehaviorEvent::Dematerialized(id) => (
                    "alife-dematerialized",
                    id,
                    String::new(),
                    String::new(),
                    String::new(),
                    String::new(),
                ),
                BehaviorEvent::Completed(t) => (
                    "alife-action-completed",
                    t.agent,
                    String::new(),
                    t.generation.to_string(),
                    String::new(),
                    String::new(),
                ),
                BehaviorEvent::Failed(t, _) => (
                    "alife-action-failed",
                    t.agent,
                    String::new(),
                    t.generation.to_string(),
                    String::new(),
                    String::new(),
                ),
                BehaviorEvent::Cancelled(t) => (
                    "alife-action-cancelled",
                    t.agent,
                    String::new(),
                    t.generation.to_string(),
                    String::new(),
                    String::new(),
                ),
            };
            let Some(root) = s.living.system.bridge.binding(agent).map(|b| b.root) else {
                continue;
            };
            <World as crate::behavior_graph::BgHost>::post_event(
                self,
                crate::behavior_graph::BgEvent::new(
                    name,
                    0,
                    root,
                    [
                        ("action", crate::behavior_graph::BgValue::Str(action)),
                        ("token", crate::behavior_graph::BgValue::Str(token)),
                        (
                            "agent",
                            crate::behavior_graph::BgValue::Str(agent.get().to_string()),
                        ),
                        ("work", crate::behavior_graph::BgValue::Str(work)),
                        ("cursor", crate::behavior_graph::BgValue::Str(cursor)),
                    ],
                ),
            );
        }
        if was_online
            .iter()
            .any(|id| s.living.system.bridge.binding(*id).is_none())
        {
            s.gc_pending = true;
        }
        s.sync_loot_visuals(self);
        s.collect_unused_assets(self);
        self.simulation_session = Some(s);
    }
    pub(super) fn alife_after_gameplay(&mut self) {
        if !self.alife_gameplay_active() {
            return;
        }
        let Some(mut s) = self.simulation_session.take() else {
            return;
        };
        s.capture_portable_graphs(self);
        let ids: Vec<_> = s.living.system.bridge.agents().collect();
        let active_before = ids.len();
        for id in ids {
            if let Some(b) = s.living.system.bridge.binding(id) {
                if !self.alife_entity_exists(b.root) {
                    let _ = s.living.mark_dead(id);
                } else if let Some(hp) = s
                    .presentation
                    .get(&id)
                    .and_then(|p| p.health_variable.as_deref())
                    .and_then(|var| self.bg_var_f32(b.root, var))
                {
                    if hp.is_finite() {
                        let record = s.living.runtime().registry().get(id).unwrap();
                        let hp = hp.clamp(0., record.max_health);
                        if record.is_alive() && hp != record.health {
                            let cmd = Command {
                                actor: id,
                                expected_revision: record.revision,
                                action: Action::SetHealth(hp),
                            };
                            let _ = s.living.runtime_mut().apply_owner_command(cmd);
                        }
                    }
                }
            }
        }
        let regions = s
            .living
            .system
            .bridge
            .agents()
            .filter_map(|id| {
                Some((
                    s.living.system.bridge.binding(id)?.root,
                    s.living.system.bridge.region(id)?,
                ))
            })
            .collect();
        let root_agents = s
            .living
            .system
            .bridge
            .agents()
            .filter_map(|id| Some((s.living.system.bridge.binding(id)?.root, id)))
            .collect();
        let mut backend = WorldAgentBackend {
            world: self,
            primary: s.primary,
            navmeshes: &s.navmeshes,
            regions,
            presentation: &s.presentation,
            root_agents,
            animation_cache: &mut s.animation_cache,
            templates: &mut s.templates,
            initial: false,
            visibility_distance: s.lod_config.reduced,
        };
        for (_, result) in s.living.sync_online(&mut backend) {
            if let Err(e) = result {
                log::warn!("A-Life observation: {e:?}");
            }
        }
        drop(backend);
        if s.living.system.bridge.len() < active_before {
            s.gc_pending = true;
        }
        s.bind_portable_graphs(self, false);
        s.sync_loot_visuals(self);
        s.collect_unused_assets(self);
        self.simulation_session = Some(s);
    }
    pub fn alife_set_lod_override(
        &mut self,
        agent: AgentId,
        lod: Option<AiLod>,
    ) -> Result<(), String> {
        let s = self
            .simulation_session
            .as_mut()
            .ok_or("no A-Life session")?;
        if !s
            .living
            .runtime()
            .registry()
            .get(agent)
            .is_some_and(|r| r.is_alive())
        {
            return Err("unknown live agent".into());
        }
        if let Some(lod) = lod {
            s.lod_overrides.insert(agent, lod);
        } else {
            s.lod_overrides.remove(&agent);
        }
        s.retry_lod.remove(&agent);
        Ok(())
    }
    pub fn simulation_channel_for_entity(
        &self,
        entity: u64,
        channel: SimulationChannel,
    ) -> Option<AiLod> {
        let s = self.simulation_session.as_ref()?;
        s.living
            .presentation_channel(s.living.system.bridge.agent_for(entity)?, channel)
    }
    pub fn simulation_perception_interval(&self, entity: u64) -> f32 {
        match self.simulation_channel_for_entity(entity, SimulationChannel::Perception) {
            Some(AiLod::Reduced) => 0.2,
            Some(AiLod::Abstract) => 1.0,
            Some(AiLod::Strategic) => 2.0,
            _ => 0.0,
        }
    }
    pub fn simulation_streaming_stats(
        &self,
    ) -> Option<(graphon_simulation::StreamingBudget, usize, usize)> {
        let s = self.simulation_session.as_ref()?;
        Some((s.streaming_budget, s.pending.len(), s.ready_regions.len()))
    }
    pub fn simulation_spatial_sample(&self) -> Option<crate::simulation_gpu::SpatialBandSample> {
        self.simulation_session.as_ref()?.spatial_sample
    }
    /// Spatial diagnostics never influence authoritative simulation.
    pub fn sample_simulation_spatial(&mut self, render: &crate::render_thread::RenderThread) {
        use crate::simulation_gpu::{SpatialBatch, MAX_GPU_BATCH, MIN_GPU_BATCH};
        use std::sync::mpsc::{self, TryRecvError};
        if !self.playing {
            return;
        }
        let Some(s) = self.simulation_session.as_mut() else {
            return;
        };
        s.steering_candidates
            .sender
            .get_or_insert_with(|| render.navigation_tx.clone());
        if let Some(pending) = s.spatial_pending.as_ref() {
            match pending.try_recv() {
                Ok(Ok(sample)) => {
                    s.spatial_sample = Some(sample);
                    s.spatial_pending = None;
                }
                Ok(Err(e)) => {
                    log::warn!("Simulation GPU batch failed: {e}");
                    s.spatial_pending = None;
                    s.spatial_gpu_failed = true;
                }
                Err(TryRecvError::Disconnected) => {
                    s.spatial_pending = None;
                    s.spatial_gpu_failed = true;
                }
                Err(TryRecvError::Empty) => return,
            }
        }
        if !s.living.debugger.enabled() {
            return;
        }
        let now = std::time::Instant::now();
        if s.spatial_sample_at
            .is_some_and(|t| now.duration_since(t) < Duration::from_secs(1))
        {
            return;
        }
        s.spatial_sample_at = Some(now);
        let (reply, receiver) = mpsc::channel();
        let job = SpatialBatch {
            tick: s.living.runtime().clock().tick(),
            eye: self.play_cam.pos.to_array(),
            distances: [
                s.lod_config.full,
                s.lod_config.reduced,
                s.lod_config.strategic,
            ],
            positions: s
                .living
                .runtime()
                .registry()
                .records()
                .filter(|r| r.is_alive())
                .map(|r| r.position)
                .collect(),
            reply,
        };
        if s.spatial_gpu_failed
            || job.positions.len() < MIN_GPU_BATCH
            || job.positions.len() > MAX_GPU_BATCH
        {
            s.spatial_sample = Some(job.cpu());
            return;
        }
        match render.try_simulation_batch(job) {
            Ok(()) => s.spatial_pending = Some(receiver),
            Err(job) => s.spatial_sample = Some(job.cpu()),
        }
    }
    pub fn alife_lod_diagnostics(&self) -> Option<&[(LodDecision, Result<(), BridgeError>)]> {
        self.simulation_session
            .as_ref()
            .map(|s| s.living.lod_diagnostics())
    }
    pub fn alife_lod_assessments(&self) -> Option<&[LodAssessment]> {
        self.simulation_session
            .as_ref()
            .map(|s| s.living.lod_assessments())
    }
    pub fn alife_navigation_diagnostics(&self, class: u8) -> Result<NavigationDiagnostics, String> {
        self.simulation_session
            .as_ref()
            .ok_or("no A-Life session")?
            .living
            .system
            .navigation
            .diagnostics(class)
            .map_err(|e| format!("{e:?}"))
    }
    pub fn alife_residency_diagnostics(&self) -> Option<ResidencyDiagnostics> {
        self.simulation_session
            .as_ref()
            .map(|s| s.living.system.residency.diagnostics())
    }
    pub fn alife_validate_residency(&self) -> Result<(), String> {
        self.simulation_session
            .as_ref()
            .ok_or("no A-Life session")?
            .living
            .system
            .residency
            .validate()
            .map_err(|e| format!("{e:?}"))
    }
    pub fn alife_loot(&self, source: AgentId) -> Option<&LootRecord> {
        self.simulation_session
            .as_ref()?
            .living
            .runtime()
            .registry()
            .loot(source)
    }
    pub fn alife_loot_for_entity(&self, entity: u64) -> Option<&LootRecord> {
        let s = self.simulation_session.as_ref()?;
        if let Some((source, _)) = s
            .loot_visuals
            .iter()
            .find(|(_, v)| v.entities.contains(&entity))
        {
            return s.living.runtime().registry().loot(*source);
        }
        self.alife_loot_for_corpse(entity)
    }
    pub fn alife_loot_for_corpse(&self, entity: u64) -> Option<&LootRecord> {
        let s = self.simulation_session.as_ref()?;
        let source = s
            .living
            .system
            .bridge
            .corpses()
            .find(|(_, _, ids)| ids.contains(&entity))?
            .0;
        s.living.runtime().registry().loot(source)
    }
    pub fn alife_take_loot(
        &mut self,
        source: AgentId,
        loot_revision: u64,
        item: ItemInstanceId,
        recipient_entity: u64,
    ) -> Result<(), String> {
        let s = self
            .simulation_session
            .as_mut()
            .ok_or("no A-Life session")?;
        let recipient = s
            .living
            .system
            .bridge
            .agent_for(recipient_entity)
            .ok_or("recipient is not an A-Life agent")?;
        let revision = s
            .living
            .runtime()
            .registry()
            .get(recipient)
            .ok_or("unknown recipient")?
            .revision;
        s.living
            .take_loot_item(source, loot_revision, item, recipient, revision)
            .map_err(|e| e.to_string())
    }
    pub fn alife_agent_for_entity(&self, entity: u64) -> Option<AgentId> {
        self.simulation_session
            .as_ref()?
            .living
            .system
            .bridge
            .agent_for(entity)
    }
    pub fn alife_inventory(&self, entity: u64) -> Option<&[InventoryItem]> {
        let s = self.simulation_session.as_ref()?;
        let id = s.living.system.bridge.agent_for(entity)?;
        Some(&s.living.runtime().registry().get(id)?.inventory)
    }
    pub fn alife_intent(&self, entity: u64) -> Option<AgentIntent> {
        let s = self.simulation_session.as_ref()?;
        let id = s.living.system.bridge.agent_for(entity)?;
        s.living.runtime().registry().get(id)?.intent
    }
    pub fn alife_handoff_state(&self, entity: u64) -> Option<AgentHandoffState> {
        let s = self.simulation_session.as_ref()?;
        let id = s.living.system.bridge.agent_for(entity)?;
        s.living.handoff_state(id)
    }
    pub fn alife_set_handoff_state(
        &mut self,
        entity: u64,
        expected_revision: u64,
        state: AgentHandoffState,
    ) -> Result<(), String> {
        let s = self
            .simulation_session
            .as_mut()
            .ok_or("no A-Life session")?;
        let id = s
            .living
            .system
            .bridge
            .agent_for(entity)
            .ok_or("entity is not an online A-Life agent")?;
        if state.claim.is_some_and(|claim| {
            s.living
                .quests
                .claim_reserved(claim, id, s.living.runtime().clock().tick())
        }) {
            return Err("claim reserved by a quest".into());
        }
        s.living
            .set_handoff_state(id, expected_revision, state)
            .map_err(|e| e.to_string())
    }

    /// Authoring API; all policies are optional and loaded only for A-Life Play.
    pub fn alife_configure_cognition(
        &mut self,
        def: AlifeCognitionDefinition,
    ) -> Result<(), String> {
        let mut graphs = Vec::new();
        for (archetype, rel) in def.logical_graphs {
            let path = crate::gltf::resolve_asset_path(&rel);
            let text =
                std::fs::read_to_string(&path).map_err(|e| format!("{}: {e}", path.display()))?;
            let graph = crate::behavior_graph::load_geb_str(&text)
                .map_err(|e| format!("{}: {e:?}", path.display()))?;
            let mut dependencies = BTreeMap::new();
            let mut pending: Vec<String> = graph
                .nodes
                .iter()
                .filter(|n| n.kind == "run-graph")
                .map(|n| n.param_str_or("path", "").to_owned())
                .collect();
            while let Some(rel) = pending.pop() {
                if dependencies.contains_key(&rel) {
                    continue;
                }
                if rel.is_empty()
                    || dependencies.len() >= graphon_behavior::portable_action::PORTABLE_DEP_LIMIT
                {
                    return Err("Invalid portable RunGraph dependency bundle".into());
                }
                let path = crate::gltf::resolve_asset_path(&rel);
                let text = std::fs::read_to_string(&path)
                    .map_err(|e| format!("{}: {e}", path.display()))?;
                let child = crate::behavior_graph::load_geb_str(&text)
                    .map_err(|e| format!("{}: {e:?}", path.display()))?;
                pending.extend(
                    child
                        .nodes
                        .iter()
                        .filter(|n| n.kind == "run-graph")
                        .map(|n| n.param_str_or("path", "").to_owned()),
                );
                dependencies.insert(rel, child);
            }
            graphs.push((archetype, graph, dependencies));
        }
        let s = self
            .simulation_session
            .as_mut()
            .ok_or("no A-Life session")?;
        for (archetype, graph, dependencies) in graphs {
            s.living
                .cognition
                .configure_logical_bundle(archetype, graph, dependencies)
                .map_err(|e| format!("{e:?}"))?;
        }
        for t in def.terrains {
            if s.living.system.navigation.region(t.region).is_none() {
                return Err("unknown Smart Terrain region".into());
            }
            s.living
                .cognition
                .terrains
                .define(t)
                .map_err(|e| format!("{e:?}"))?;
        }
        for (archetype, profile) in def.needs {
            s.living
                .cognition
                .needs
                .profile(archetype, profile)
                .map_err(|e| format!("{e:?}"))?;
        }
        for (archetype, goals) in def.goals {
            s.living
                .cognition
                .configure(archetype, goals)
                .map_err(|e| format!("{e:?}"))?;
        }
        for (agent, facts) in def.facts {
            if s.living.runtime().registry().get(agent).is_none() {
                return Err("unknown A-Life fact owner".into());
            }
            s.living.cognition.set_facts(agent, facts);
        }
        for seed in def.knowledge {
            if s.living.runtime().registry().get(seed.observer).is_none() {
                return Err("unknown A-Life memory observer".into());
            }
            if !s
                .living
                .cognition
                .knowledge
                .observe(seed.observer, seed.observation)
            {
                return Err("invalid or duplicate A-Life memory".into());
            }
        }
        s.living.seed_cognition();
        Ok(())
    }

    /// Programmatic authoring API, also used by alife_strategic.yaml at Play start.

    pub fn alife_validate_scene_authoring(&self) -> Result<AuthoringDiagnostics, String> {
        let Some(doc) = self.alife_authoring.as_ref() else {
            return Err("no A-Life scene components".into());
        };
        let mut catalog = AssetCatalog::default();
        catalog
            .tag_dictionary
            .extend(self.project.tags.iter().cloned());
        for entry in &doc.assets {
            if self.assets.path_of(entry.id.get()).is_some() {
                catalog.known.insert(entry.id, entry.kind);
            }
        }
        for node in &doc.components {
            match &node.component {
                SceneAlifeComponent::Agent { archetype, .. } => {
                    if self.assets.path_of(archetype.get()).is_some() {
                        catalog
                            .known
                            .insert(*archetype, AlifeAssetType::AgentArchetype);
                    }
                }
                SceneAlifeComponent::Region { scene, .. } => {
                    if self.assets.path_of(scene.get()).is_some() {
                        catalog.allowed_scenes.insert(*scene);
                    }
                }
                SceneAlifeComponent::SmartObject { asset, .. } => {
                    if self.assets.path_of(asset.get()).is_some() {
                        catalog.known.insert(*asset, AlifeAssetType::SmartObject);
                    }
                }
                _ => {}
            }
        }
        let diagnostics = doc.validate(
            &catalog,
            self.simulation_session
                .as_ref()
                .map(|session| &session.living.system.navigation.graph),
        );
        if diagnostics.valid() {
            Ok(diagnostics)
        } else {
            Err(format!(
                "A-Life .ges authoring: {} validation error(s): {:?}",
                diagnostics.issues.len(),
                diagnostics.issues.iter().take(6).collect::<Vec<_>>()
            ))
        }
    }
    fn alife_merge_authored(&self, def: &mut AlifeWorldDefinition) -> Result<(), String> {
        let Some(author) = self.alife_authoring.as_ref() else {
            return Ok(());
        };
        if author.version != SceneAlifeAuthoring::VERSION {
            return Err("unsupported A-Life .ges authoring version".into());
        }
        let mut unique = BTreeSet::new();
        for node in &author.components {
            if node.entity == 0 || !unique.insert(node.entity) {
                return Err("duplicate A-Life scene entity".into());
            }
            match &node.component {
                SceneAlifeComponent::Region { region, scene } => {
                    if let Some(existing) = def.regions.iter().find(|r| r.id == *region) {
                        if existing.scene != *scene {
                            return Err("conflicting A-Life scene RegionId".into());
                        }
                    } else {
                        def.regions.push(RegionDefinition {
                            id: *region,
                            scene: *scene,
                        });
                    }
                }
                SceneAlifeComponent::Portal {
                    portal,
                    from,
                    to,
                    marker_in,
                    marker_out,
                } => {
                    if marker_in
                        .iter()
                        .chain(marker_out.iter())
                        .any(|n| !n.is_finite())
                    {
                        return Err("invalid authored portal marker".into());
                    }
                    if let Some(existing) = def.portals.iter().find(|p| p.id == *portal) {
                        if existing.from != *from || existing.to != *to {
                            return Err("conflicting A-Life PortalId".into());
                        }
                    } else {
                        def.portals.push(Portal {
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
                SceneAlifeComponent::Agent {
                    agent,
                    archetype,
                    region,
                    position,
                    max_health,
                    ..
                } => {
                    if let Some(existing) = def.agents.iter().find(|a| a.id == *agent) {
                        if existing.prefab != *archetype || existing.region != *region {
                            return Err("conflicting A-Life AgentId".into());
                        }
                    } else {
                        def.agents.push(AlifeAgentDefinition {
                            id: *agent,
                            prefab: *archetype,
                            region: *region,
                            simulation_profile: SimulationProfile::default(),
                            channel_preferences: Default::default(),
                            position: *position,
                            max_health: *max_health,
                            destination: None,
                            class: 0,
                            presentation: AgentPresentation::default(),
                            inventory: Vec::new(),
                            intent: None,
                        });
                    }
                }
                _ => {}
            }
        }
        Ok(())
    }
    pub fn alife_configure_quests(&mut self, def: AlifeQuestDefinition) -> Result<(), String> {
        let s = self
            .simulation_session
            .as_mut()
            .ok_or("no A-Life session")?;
        for agent in &def.authorized_players {
            if s.living.runtime().registry().get(*agent).is_none() {
                return Err("quest player identity missing".into());
            }
        }
        s.living
            .configure_quests(&def.leases)
            .map_err(|e| format!("{e:?}"))?;
        for id in def.authorized_players {
            s.living.quests.authorize_player(id, true);
        }
        Ok(())
    }
    fn alife_apply_authored_terrains(&mut self) -> Result<(), String> {
        let Some(doc) = self.alife_authoring.as_ref() else {
            return Ok(());
        };
        let s = self
            .simulation_session
            .as_mut()
            .ok_or("no A-Life session")?;
        for component in &doc.components {
            if let SceneAlifeComponent::SmartTerrain { definition, .. } = &component.component {
                if s.living.cognition.terrains.get(definition.id).is_none() {
                    s.living
                        .cognition
                        .terrains
                        .define(definition.clone())
                        .map_err(|e| format!("SmartTerrain {e:?}"))?;
                }
            }
        }
        Ok(())
    }
    pub fn alife_apply_scene_authoring(&mut self) -> Result<(), String> {
        let Some(author) = self.alife_authoring.clone() else {
            return Ok(());
        };
        let s = self
            .simulation_session
            .as_mut()
            .ok_or("no A-Life session")?;
        if author.version != SceneAlifeAuthoring::VERSION {
            return Err("unsupported A-Life .ges authoring version".into());
        }
        let now = s.living.runtime().clock().tick();
        let mut leases = Vec::new();
        for node in &author.components {
            match node.component.clone() {
                SceneAlifeComponent::Agent {
                    agent,
                    archetype,
                    region,
                    ..
                } => {
                    if !s
                        .living
                        .runtime()
                        .registry()
                        .get(agent)
                        .is_some_and(|r| r.archetype == archetype && r.region == region)
                    {
                        return Err("A-Life .ges agent not registered".into());
                    }
                }
                SceneAlifeComponent::Region { region, scene } => {
                    if !s
                        .living
                        .system
                        .navigation
                        .region(region)
                        .is_some_and(|r| r.scene == scene)
                    {
                        return Err("A-Life .ges region not registered".into());
                    }
                }
                SceneAlifeComponent::Portal {
                    portal, from, to, ..
                } => {
                    if !s
                        .living
                        .system
                        .navigation
                        .portal(portal)
                        .is_some_and(|p| p.from == from && p.to == to)
                    {
                        return Err("A-Life .ges portal not registered".into());
                    }
                }
                SceneAlifeComponent::SmartTerrain { ref definition, .. } => {
                    if !s
                        .living
                        .cognition
                        .terrains
                        .definitions()
                        .any(|t| t.id == definition.id)
                    {
                        s.living
                            .cognition
                            .terrains
                            .define(definition.clone())
                            .map_err(|e| format!("SmartTerrain {e:?}"))?;
                    }
                }
                SceneAlifeComponent::PopulationSpawner { ref rule } => {
                    if !s
                        .living
                        .strategic
                        .population
                        .spawners()
                        .any(|p| p.rule.id == rule.id)
                    {
                        s.living
                            .strategic
                            .population
                            .define(PopulationSpawner {
                                rule: rule.clone(),
                                next_spawn: SimulationTick::new(now.get().saturating_add(1)),
                                counter: 0,
                            })
                            .map_err(|e| format!("PopulationSpawner {e:?}"))?;
                    }
                }
                SceneAlifeComponent::QuestConstraint {
                    quest,
                    constraint,
                    owner,
                    priority,
                    ttl_ticks,
                    soft,
                } => {
                    let owner = owner.ok_or("quest constraint owner missing")?;
                    leases.push(QuestLeaseSeed {
                        quest,
                        owner,
                        constraint,
                        strength: if soft {
                            ConstraintStrength::Soft
                        } else {
                            ConstraintStrength::Hard
                        },
                        priority,
                        ttl_ticks,
                    });
                }
                SceneAlifeComponent::SmartObject { capacity, .. } => {
                    if capacity == 0 {
                        return Err("SmartObject capacity is zero".into());
                    }
                }
            }
        }
        s.living
            .configure_quests(&leases)
            .map_err(|e| format!("{e:?}"))?;
        Ok(())
    }

    pub fn alife_configure_strategy(&mut self, def: StrategicDefinition) -> Result<(), String> {
        let s = self
            .simulation_session
            .as_mut()
            .ok_or("no A-Life session")?;
        s.living
            .configure_strategy(def)
            .map_err(|e| format!("{e:?}"))
    }
    pub fn alife_squad_order(&mut self, id: SquadId, order: SquadOrder) -> Result<(), String> {
        let s = self
            .simulation_session
            .as_mut()
            .ok_or("no A-Life session")?;
        s.living
            .issue_squad_order(id, order)
            .map_err(|e| format!("{e:?}"))
    }
    pub fn alife_trade(&mut self, terms: TradeTerms) -> Result<TradeReceipt, String> {
        let s = self
            .simulation_session
            .as_mut()
            .ok_or("no A-Life session")?;
        s.living.exchange(terms).map_err(|e| format!("{e:?}"))
    }
    pub fn alife_wallet(&self, id: AgentId) -> Option<u64> {
        self.simulation_session
            .as_ref()
            .map(|s| s.living.strategic.trade.balance(id))
    }
    pub fn alife_market_price(&self, region: RegionId, asset: AssetUid) -> Option<u64> {
        self.simulation_session
            .as_ref()?
            .living
            .strategic
            .economy
            .price(region, asset)
    }
    pub fn alife_faction_relation(&self, a: FactionId, b: FactionId) -> Option<Diplomacy> {
        let s = self.simulation_session.as_ref()?;
        s.living.strategic.factions.policy(a)?;
        s.living.strategic.factions.policy(b)?;
        Some(s.living.strategic.factions.diplomacy(a, b))
    }
    pub fn alife_adjust_faction_relation(
        &mut self,
        a: FactionId,
        b: FactionId,
        delta: i32,
    ) -> Result<i32, String> {
        let s = self
            .simulation_session
            .as_mut()
            .ok_or("no A-Life session")?;
        let next = s
            .living
            .strategic
            .factions
            .adjust_standing(a, b, delta)
            .map_err(|e| format!("{e:?}"))?;
        let tick = s.living.runtime().clock().tick();
        let affected: Vec<_> = s
            .living
            .runtime()
            .registry()
            .records()
            .filter(|r| r.faction == Some(a) || r.faction == Some(b))
            .map(|r| r.id)
            .collect();
        for agent in affected {
            s.living.cognition.wake(agent, tick);
        }
        Ok(next)
    }
    pub fn alife_schedule_world_event(&mut self, event: WorldEvent) -> Result<(), String> {
        let s = self
            .simulation_session
            .as_mut()
            .ok_or("no A-Life session")?;
        if event.scheduled < s.living.runtime().clock().tick() {
            return Err("event scheduled in the past".into());
        }
        s.living
            .strategic
            .events
            .publish(event)
            .map_err(|e| format!("{e:?}"))
    }

    pub fn alife_complete_quest_task(&mut self, entity: u64, task: TaskId) -> bool {
        let Some(session) = self.simulation_session.as_mut() else {
            return false;
        };
        let Some(actor) = session.living.system.bridge.agent_for(entity) else {
            return false;
        };
        let player = session.living.quests.is_player_authorized(actor);
        if session
            .living
            .finish_quest_task(task, actor, player)
            .is_err()
        {
            return false;
        }
        let tick = session.living.runtime().clock().tick();
        let region = session
            .living
            .runtime()
            .registry()
            .get(actor)
            .map(|r| r.region);
        let _ = session.living.strategic.events.emit(
            task.get(),
            tick,
            100,
            EventScope {
                region,
                faction: None,
                agent: Some(actor),
            },
            WorldEventKind::Quest {
                key: AssetUid::new(task.get()).expect("nonzero TaskId"),
                active: false,
            },
            0,
            true,
        );
        true
    }
    pub fn alife_set_adaptive_budget(&mut self, budget: AdaptiveBudget) -> Result<(), String> {
        let session = self
            .simulation_session
            .as_mut()
            .ok_or("no A-Life Play session")?;
        session
            .living
            .set_adaptive_budget(budget)
            .map_err(|e| format!("{e:?}"))
    }
    pub fn alife_performance_gate(&self, gate: PerformanceGate) -> Option<GateStatus> {
        let session = self.simulation_session.as_ref()?;
        let count = session.living.runtime().registry().len();
        Some(gate.assess(&session.living.performance, count))
    }
    pub fn alife_debug_enable(&mut self, enabled: bool) -> Result<(), String> {
        let session = self
            .simulation_session
            .as_mut()
            .ok_or("no A-Life Play session")?;
        session.living.debugger.enable(enabled);
        Ok(())
    }
    pub fn alife_debug_pause(&mut self, paused: bool) -> Result<(), String> {
        let session = self
            .simulation_session
            .as_mut()
            .ok_or("no A-Life Play session")?;
        session.living.runtime_mut().set_paused(paused);
        session.living.debugger.set_paused_by_debugger(paused);
        Ok(())
    }
    /// One owner-thread A-Life step, without advancing unrelated graphics or
    /// gameplay simulation. The previous pause state is restored afterwards.
    pub fn alife_debug_step(&mut self) -> Result<(), String> {
        let session = self
            .simulation_session
            .as_mut()
            .ok_or("no A-Life Play session")?;
        let before = session.living.runtime().clock().tick();
        session.living.runtime_mut().set_paused(true);
        session.living.runtime_mut().request_single_step();
        self.alife_frame(0.0);
        let session = self
            .simulation_session
            .as_mut()
            .ok_or("A-Life Play session ended")?;
        session.living.runtime_mut().set_paused(true);
        session.living.debugger.set_paused_by_debugger(true);
        if session.living.runtime().clock().tick() <= before {
            return Err("A-Life single step did not commit".into());
        }
        // Debug stepping does not enter World::update; consume this committed tick once.
        self.advance_debug_calendar();
        Ok(())
    }
    pub fn alife_debug_select(&mut self, agent: Option<AgentId>) -> Result<(), String> {
        let session = self
            .simulation_session
            .as_mut()
            .ok_or("no A-Life Play session")?;
        if agent.is_some_and(|id| session.living.runtime().registry().get(id).is_none()) {
            return Err("unknown AgentId".into());
        }
        session.living.debugger.select(agent);
        Ok(())
    }
    pub fn alife_debug_snapshot(
        &self,
        region: Option<RegionId>,
        max_agents: usize,
    ) -> Option<WorldDebugSnapshot> {
        let session = self.simulation_session.as_ref()?;
        Some(
            session
                .living
                .debugger
                .snapshot(&session.living, region, max_agents.min(4096)),
        )
    }
    pub fn alife_debug_trace(&self, max: usize) -> Vec<TraceRecord> {
        self.simulation_session
            .as_ref()
            .map_or_else(Vec::new, |session| {
                session
                    .living
                    .debugger
                    .trace()
                    .rev()
                    .take(max.min(1024))
                    .cloned()
                    .collect()
            })
    }
    pub fn alife_debug_pin_region(
        &mut self,
        region: RegionId,
        enabled: bool,
    ) -> Result<(), String> {
        let session = self
            .simulation_session
            .as_mut()
            .ok_or("no A-Life Play session")?;
        if session.living.system.navigation.region(region).is_none() {
            return Err("unknown A-Life region".into());
        }
        if enabled {
            session
                .living
                .system
                .residency
                .pin(region, Pin::DebugObserver)
                .map_err(|e| format!("{e:?}"))
        } else {
            session
                .living
                .system
                .residency
                .unpin(region, Pin::DebugObserver);
            Ok(())
        }
    }

    pub fn alife_strategic_snapshot(&self) -> Option<StrategicCheckpoint> {
        self.simulation_session
            .as_ref()
            .map(|s| s.living.strategic.checkpoint())
    }

    pub fn alife_get_need(&self, entity: u64, need: NeedKind) -> Option<f32> {
        let s = self.simulation_session.as_ref()?;
        s.living
            .cognition
            .needs
            .urgency(s.living.system.bridge.agent_for(entity)?, need)
    }
    pub fn alife_get_goal(&self, entity: u64) -> Option<AssetUid> {
        let s = self.simulation_session.as_ref()?;
        s.living
            .cognition
            .selector
            .current(s.living.system.bridge.agent_for(entity)?)
            .map(|g| g.id)
    }
    pub fn alife_get_action(&self, entity: u64) -> Option<&ActionTicket> {
        let s = self.simulation_session.as_ref()?;
        s.living
            .cognition
            .active_action(s.living.system.bridge.agent_for(entity)?)
    }
    pub fn alife_request_goal(&mut self, entity: u64, goal: AssetUid) -> bool {
        let Some(s) = self.simulation_session.as_mut() else {
            return false;
        };
        let Some(id) = s.living.system.bridge.agent_for(entity) else {
            return false;
        };
        let Some(record) = s.living.runtime().registry().get(id) else {
            return false;
        };
        if !s
            .living
            .cognition
            .programs(record.archetype)
            .is_some_and(|p| p.iter().any(|g| g.goal.id == goal))
        {
            return false;
        }
        let tick = s.living.runtime().clock().tick();
        s.living.cognition.request_goal(id, goal, tick);
        true
    }
    pub fn alife_claim_job(
        &mut self,
        entity: u64,
        terrain: TerrainId,
        job: TaskId,
        ttl: u64,
    ) -> bool {
        let Some(s) = self.simulation_session.as_mut() else {
            return false;
        };
        let Some(id) = s.living.system.bridge.agent_for(entity) else {
            return false;
        };
        let Some(record) = s.living.runtime().registry().get(id).cloned() else {
            return false;
        };
        let now = s.living.runtime().clock().tick();
        if s.living.quests.terrain_reserved(terrain, job, id, now) {
            return false;
        }
        let threat = 0.0;
        let Ok(lease) = s
            .living
            .cognition
            .terrains
            .claim(&record, terrain, job, now, ttl, threat)
        else {
            return false;
        };
        if s.living
            .runtime_mut()
            .apply_owner_command(Command {
                actor: id,
                expected_revision: record.revision,
                action: Action::SetTask(Some(job)),
            })
            .is_err()
        {
            let _ = s.living.cognition.terrains.release(lease);
            return false;
        }
        true
    }
    pub fn alife_complete_action(&mut self, entity: u64, generation: u64) -> bool {
        let Some(s) = self.simulation_session.as_mut() else {
            return false;
        };
        let Some(id) = s.living.system.bridge.agent_for(entity) else {
            return false;
        };
        s.living
            .complete_behavior(ActionToken {
                agent: id,
                generation,
            })
            .is_ok()
    }
    pub fn alife_fail_action(
        &mut self,
        entity: u64,
        generation: u64,
        reason: ActionFailure,
    ) -> bool {
        let Some(s) = self.simulation_session.as_mut() else {
            return false;
        };
        let Some(id) = s.living.system.bridge.agent_for(entity) else {
            return false;
        };
        s.living
            .fail_behavior(
                ActionToken {
                    agent: id,
                    generation,
                },
                reason,
            )
            .is_ok()
    }
    pub fn alife_set_action_progress(&mut self, entity: u64, generation: u64, cursor: u32) -> bool {
        let Some(s) = self.simulation_session.as_mut() else {
            return false;
        };
        let Some(id) = s.living.system.bridge.agent_for(entity) else {
            return false;
        };
        s.living
            .set_behavior_progress(
                ActionToken {
                    agent: id,
                    generation,
                },
                cursor,
            )
            .is_ok()
    }
    pub fn alife_advance_action(&mut self, entity: u64, generation: u64) -> bool {
        let Some(s) = self.simulation_session.as_mut() else {
            return false;
        };
        let Some(id) = s.living.system.bridge.agent_for(entity) else {
            return false;
        };
        s.living
            .advance_timed_behavior(ActionToken {
                agent: id,
                generation,
            })
            .is_ok()
    }
    pub fn alife_portable_position(&self, entity: u64) -> Option<[f32; 3]> {
        let s = self.simulation_session.as_ref()?;
        let id = s.living.system.bridge.agent_for(entity)?;
        if s.living.system.bridge.binding(id)?.root != entity {
            return None;
        }
        s.living
            .runtime()
            .registry()
            .get(id)
            .filter(|r| r.is_alive())
            .map(|r| r.position)
    }
    pub fn alife_commit_portable_action(
        &mut self,
        entity: u64,
        generation: u64,
        pose: Option<graphon_behavior::runtime::BgPoseChange>,
    ) -> bool {
        let Some(s) = self.simulation_session.as_ref() else {
            return false;
        };
        let Some(id) = s.living.system.bridge.agent_for(entity) else {
            return false;
        };
        if s.living
            .system
            .bridge
            .binding(id)
            .is_none_or(|b| b.root != entity)
        {
            return false;
        }
        let token = ActionToken {
            agent: id,
            generation,
        };
        let height = s
            .presentation
            .get(&id)
            .map_or(AgentPresentation::default().root_height, |p| p.root_height);
        let target = if let Some(p) = pose {
            let Some(current) = self.bg_self_pos(entity) else {
                return false;
            };
            let expected = Vec3::from_array(p.base) + Vec3::Y * height;
            let target = Vec3::from_array(p.position) + Vec3::Y * height;
            // Do not overwrite an intervening physical movement or an invalid
            // representation. Direct transforms are not collision queries.
            if !target.is_finite() || current.distance(expected) > 0.001 {
                let _ = self
                    .simulation_session
                    .as_mut()
                    .unwrap()
                    .living
                    .fail_behavior(token, ActionFailure::Preconditions);
                return false;
            }
            Some(target)
        } else {
            None
        };
        let s = self.simulation_session.as_mut().unwrap();
        if s.living.advance_portable_behavior(token, pose).is_err() {
            let _ = s.living.fail_behavior(token, ActionFailure::Preconditions);
            return false;
        }
        if let Some(target) = target {
            self.bg_set_position(entity, target);
        }
        true
    }
    pub fn alife_portable_subgraph(
        &self,
        entity: u64,
        path: &str,
    ) -> Option<std::sync::Arc<crate::behavior_graph::BgPlan>> {
        let s = self.simulation_session.as_ref()?;
        let id = s.living.system.bridge.agent_for(entity)?;
        let archetype = s.living.runtime().registry().get(id)?.archetype;
        s.living.cognition.portable_subgraph(archetype, path)
    }
    pub fn alife_simulation_clock(&self, entity: u64) -> Option<(u64, u64)> {
        let s = self.simulation_session.as_ref()?;
        s.living.system.bridge.agent_for(entity)?;
        let clock = s.living.runtime().clock();
        Some((clock.tick().get(), clock.tick_micros()))
    }
    pub fn alife_execution_state(&self, entity: u64) -> (String, String, String, String) {
        let Some(s) = self.simulation_session.as_ref() else {
            return Default::default();
        };
        let Some(id) = s.living.system.bridge.agent_for(entity) else {
            return Default::default();
        };
        let mode = match s.living.behavior_execution(id) {
            ActionExecution::Online => "physical",
            ActionExecution::Offline => "logical",
        };
        let lod = format!("{:?}", s.living.behavior_lod(id));
        let work = s
            .living
            .cognition
            .active_action(id)
            .map(|t| t.invocation_id().to_string())
            .unwrap_or_default();
        let cursor = s
            .living
            .runtime()
            .registry()
            .get(id)
            .and_then(|r| r.intent)
            .map(|i| i.cursor.to_string())
            .unwrap_or_default();
        (mode.into(), lod, work, cursor)
    }
    pub fn alife_resolve_target(&self, entity: u64, target: AgentId) -> Option<u64> {
        let s = self.simulation_session.as_ref()?;
        let observer = s.living.system.bridge.agent_for(entity)?;
        let now = s.living.runtime().clock().tick();
        s.living
            .cognition
            .knowledge
            .remembered(observer, target, now, 600)?;
        s.living.system.bridge.binding(target).map(|b| b.root)
    }
    pub fn alife_last_known_position(&self, entity: u64, target: AgentId) -> Option<[f32; 3]> {
        let s = self.simulation_session.as_ref()?;
        let observer = s.living.system.bridge.agent_for(entity)?;
        s.living
            .cognition
            .knowledge
            .remembered(observer, target, s.living.runtime().clock().tick(), 600)
            .map(|m| m.last_position)
    }

    /// Called only with an entity discovered by an online perception sensor.
    /// No registry-wide visibility query is exposed to Behavior Graph.
    pub fn alife_observe_entity(
        &mut self,
        observer_entity: u64,
        target_entity: u64,
        source: EvidenceSource,
        confidence: f32,
    ) -> bool {
        let Some(s) = self.simulation_session.as_mut() else {
            return false;
        };
        let Some(observer) = s.living.system.bridge.agent_for(observer_entity) else {
            return false;
        };
        let Some(target) = s.living.system.bridge.agent_for(target_entity) else {
            return false;
        };
        let Some(a) = s.living.runtime().registry().get(observer) else {
            return false;
        };
        let Some(b) = s.living.runtime().registry().get(target) else {
            return false;
        };
        let max_distance = match source {
            EvidenceSource::Sight => 75.0,
            EvidenceSource::Hearing => 25.0,
            _ => return false,
        };
        let distance_squared = (0..3)
            .map(|i| (a.position[i] - b.position[i]).powi(2))
            .sum::<f32>();
        if a.region != b.region || distance_squared > max_distance * max_distance {
            return false;
        }
        let (region, position) = (b.region, b.position);
        let now = s.living.runtime().clock().tick();
        s.living.cognition.knowledge.observe(
            observer,
            KnownTarget {
                target,
                region,
                last_position: position,
                observed: now,
                confidence,
                source,
            },
        )
    }
    /// Agent-to-agent communication: proximity and knowledge required.
    pub fn alife_share_knowledge(
        &mut self,
        sender_entity: u64,
        recipient_entity: u64,
        target: AgentId,
        attenuation: f32,
    ) -> bool {
        let Some(s) = self.simulation_session.as_mut() else {
            return false;
        };
        let Some(sender) = s.living.system.bridge.agent_for(sender_entity) else {
            return false;
        };
        let Some(recipient) = s.living.system.bridge.agent_for(recipient_entity) else {
            return false;
        };
        let Some(a) = s.living.runtime().registry().get(sender) else {
            return false;
        };
        let Some(b) = s.living.runtime().registry().get(recipient) else {
            return false;
        };
        let distance_squared = (0..3)
            .map(|i| (a.position[i] - b.position[i]).powi(2))
            .sum::<f32>();
        if a.region != b.region || distance_squared > 625.0 {
            return false;
        }
        let now = s.living.runtime().clock().tick();
        s.living.cognition.knowledge.share(
            sender,
            recipient,
            target,
            now,
            600,
            attenuation,
            EvidenceSource::Message(sender),
        )
    }
    /// Content-defined offline events supply observable facts; chance is
    /// deterministic and must not infer undisclosed target state.
    pub fn alife_offline_witness(
        &mut self,
        observer: AgentId,
        fact: KnownTarget,
        probability: f32,
    ) -> bool {
        let Some(s) = self.simulation_session.as_mut() else {
            return false;
        };
        let Some(record) = s.living.runtime().registry().get(observer) else {
            return false;
        };
        if record.region != fact.region || !record.is_alive() {
            return false;
        }
        let seed = s.living.runtime().config().seed();
        s.living
            .cognition
            .knowledge
            .witnessed_event(observer, fact, probability, seed)
    }
    pub fn alife_observe(
        &mut self,
        entity: u64,
        target: AgentId,
        region: RegionId,
        position: [f32; 3],
        confidence: f32,
        source: EvidenceSource,
    ) -> bool {
        let Some(s) = self.simulation_session.as_mut() else {
            return false;
        };
        let Some(observer) = s.living.system.bridge.agent_for(entity) else {
            return false;
        };
        if s.living.runtime().registry().get(target).is_none() {
            return false;
        }
        let now = s.living.runtime().clock().tick();
        s.living.cognition.knowledge.observe(
            observer,
            KnownTarget {
                target,
                region,
                last_position: position,
                observed: now,
                confidence,
                source,
            },
        )
    }

    pub(super) fn alife_health(&self, entity: u64, var: &str) -> Option<f32> {
        let s = self.simulation_session.as_ref()?;
        let id = s.living.system.bridge.agent_for(entity)?;
        if s.presentation.get(&id)?.health_variable.as_deref() != Some(var) {
            return None;
        }
        s.living.runtime().registry().get(id).map(|r| r.health)
    }
    pub(super) fn alife_set_health(&mut self, entity: u64, var: &str, value: f32) -> Option<bool> {
        let s = self.simulation_session.as_mut()?;
        let id = s.living.system.bridge.agent_for(entity)?;
        if s.presentation.get(&id)?.health_variable.as_deref() != Some(var) {
            return None;
        }
        let record = s.living.runtime().registry().get(id)?;
        if value <= 0.0
            && s.living
                .quests
                .protects(id, s.living.runtime().clock().tick())
        {
            return Some(false);
        }
        let command = Command {
            actor: id,
            expected_revision: record.revision,
            action: Action::SetHealth(value),
        };
        let ok = s.living.runtime_mut().apply_owner_command(command).is_ok();
        if ok {
            self.bg_set_var_f32(entity, var, value);
        }
        Some(ok)
    }
    pub(super) fn alife_capture(&self) -> Result<Option<AlifeSave>, String> {
        let Some(s) = self.simulation_session.as_ref() else {
            return Ok(None);
        };
        if !s.gameplay_enabled()
            && s.living.system.navigation.regions().nth(1).is_none()
            && s.living.system.entities().is_empty()
            && s.living.system.subsystems.budgets().next().is_none()
        {
            return Ok(None);
        }
        if s.living.system.subsystems.in_flight_count() != 0 {
            return Err("save requires completed in-flight subsystem operations".into());
        }
        s.validate_suspended_physics(self)?;
        s.validate_suspended_animation(self, true)?;
        s.validate_suspended_rendering(self)?;
        s.validate_suspended_audio(self)?;
        s.validate_suspended_behavior(self, true)?;
        s.validate_suspended_navigation(self)?;
        s.validate_suspended_perception(self)?;
        s.validate_billboards(self)?;
        s.validate_render_quality(self)?;
        s.validate_auto_rendering(self)?;
        let mut save = s.save();
        for object in &mut save.logical.runtime.registry.objects {
            if !object.lifecycle().existence().is_alive() {
                continue;
            }
            let node = object.payload().node_uid;
            let region = object.payload().region;
            if object.lifecycle().representation()
                == graphon_simulation::RepresentationPhase::Attached
            {
                if s.living.system.residency.owner(node) != Some(region) {
                    return Err("simulation object region mismatch".into());
                }
                let transform = self
                    .world_transform_of(node)
                    .filter(|m| m.is_finite())
                    .ok_or("missing live simulation object")?
                    .to_cols_array();
                object
                    .update(object.generation(), |p| p.transform = transform)
                    .map_err(|e| format!("{e:?}"))?;
            } else if object.lifecycle().representation()
                != graphon_simulation::RepresentationPhase::Absent
                || s.living.system.residency.loaded(region)
                || !s
                    .dormant
                    .get(&region)
                    .is_some_and(|d| d.entities.contains(&node))
            {
                return Err("invalid dormant simulation object".into());
            }
        }
        Ok(Some(save))
    }
    pub(super) fn prepare_alife_restore(
        &self,
        save: AlifeSave,
    ) -> Result<SimulationSession, String> {
        if save.schema > 3 {
            return Err(format!(
                "unsupported Simulation LOD save schema {}",
                save.schema
            ));
        }
        if save.logical.schema > 2 {
            return Err("unsupported A-Life checkpoint schema".into());
        }
        let living = LivingWorld::restore(save.logical).map_err(|e| format!("{e:?}"))?;
        let mut s = SimulationSession::new(living, save.primary);
        for (channel, budget) in save.subsystem_budgets {
            s.living
                .system
                .subsystems
                .set_budget(channel, budget)
                .map_err(|e| format!("invalid saved subsystem budget: {e:?}"))?;
        }
        if s.gameplay_enabled() {
            s.names = AlifeDisplayNames::load(&self.project_path);
        }
        s.player_region = save.player_region.unwrap_or(save.primary);
        s.stream_primary = save.stream_primary;
        s.dormant = save.dormant;
        s.opaque_shader_leases = save.opaque_shader_leases;
        s.suspended_physics = save.suspended_physics;
        s.suspended_animation = save.suspended_animation;
        s.suspended_rendering = save.suspended_rendering;
        s.suspended_audio = save.suspended_audio;
        s.suspended_loop_clocks = save.suspended_loop_clocks;
        for clock in s.suspended_loop_clocks.values_mut() {
            clock.restore = true;
        }
        s.suspended_behavior = save.suspended_behavior;
        s.suspended_navigation = save.suspended_navigation;
        s.suspended_perception = save.suspended_perception;
        s.render_quality = save.render_quality;
        s.auto_rendering = save.auto_rendering;
        s.billboard_materials = save.billboard_materials;
        s.portal_yaw = save.portal_yaw;
        if s.portal_yaw
            .iter()
            .any(|(id, yaw)| !yaw.is_finite() || s.living.system.navigation.portal(*id).is_none())
        {
            return Err("invalid saved portal orientation".into());
        }
        s.region_ui = save.region_ui;
        s.region_probes = save.region_probes;
        s.loot_prefab = save.loot_prefab;
        s.asset_keep = save.asset_keep.or_else(|| Some(AssetKeep::capture(self)));
        s.presentation = save.presentation;
        s.streaming = save.streaming;
        s.streaming_budget = save.streaming_budget;
        s.animation_cache = save.animation_cache;
        s.lod_config = save.lod;
        s.lod_overrides = save.lod_overrides;
        if !s.lod_config.valid() {
            return Err("invalid saved LOD configuration".into());
        }
        let settings = self.project.alife.settings();
        s.lod_config.max_online = settings.max_active_agents as usize;
        s.lod_config.max_changes = settings.max_materializations_per_frame as usize;
        for region in s.living.system.navigation.regions() {
            if region.id != s.primary {
                if let Some(nav) = read_region_nav(&self.assets, region)? {
                    s.navmeshes.insert(region.id, nav);
                }
            }
        }
        for (region, ids) in save.loaded {
            if ids.iter().any(|id| !self.alife_entity_exists(*id)) {
                return Err("missing saved region entity".into());
            }
            let nav = if region == s.primary {
                self.navmesh.clone()
            } else {
                s.navmeshes.get(&region).cloned()
            };
            s.mark_loaded(region, ids, nav)?;
        }
        if (!s.stream_primary && !s.living.system.residency.loaded(s.primary))
            || !s.living.system.residency.loaded(s.player_region)
        {
            return Err("saved player/base region is not loaded".into());
        }
        if !s.stream_primary {
            s.living
                .system
                .residency
                .pin(s.primary, Pin::Session)
                .map_err(|e| format!("{e:?}"))?;
        }
        let mut dormant_ids = BTreeSet::new();
        for (region, snapshot) in &s.dormant {
            if s.living.system.navigation.region(*region).is_none()
                || s.living.system.residency.loaded(*region)
                || !snapshot.valid()
                || snapshot
                    .entities
                    .iter()
                    .any(|id| !dormant_ids.insert(*id) || self.alife_entity_exists(*id))
            {
                return Err("invalid dormant region ownership".into());
            }
            World::parse_alife_region_runtime(
                &snapshot.runtime,
                &snapshot.entities.iter().copied().collect(),
            )?;
        }
        if s.stream_primary
            && !s.living.system.residency.loaded(s.primary)
            && !s.dormant.contains_key(&s.primary)
        {
            return Err("missing dormant primary region".into());
        }
        if s.player_region != s.primary {
            s.living.system.residency.unpin(s.primary, Pin::Player);
        }
        s.living
            .system
            .residency
            .pin(s.player_region, Pin::Player)
            .map_err(|e| format!("{e:?}"))?;
        for (id, root, entities) in save.bindings {
            if entities.iter().any(|e| !self.alife_entity_exists(*e)) {
                return Err("missing saved agent entity".into());
            }
            s.living
                .adopt_binding(id, EntityBinding { root, entities })
                .map_err(|e| format!("{e:?}"))?;
        }
        for object in s.living.system.entities().objects() {
            if !object.lifecycle().existence().is_alive() {
                continue;
            }
            let node = object.payload().node_uid;
            let region = object.payload().region;
            let valid = match object.lifecycle().representation() {
                graphon_simulation::RepresentationPhase::Attached => {
                    s.living.system.residency.owner(node) == Some(region)
                        && self.world_transform_of(node).is_some_and(|m| m.is_finite())
                        && s.living.system.bridge.agent_for(node).is_none()
                }
                graphon_simulation::RepresentationPhase::Absent => {
                    !s.living.system.residency.loaded(region)
                        && s.dormant
                            .get(&region)
                            .is_some_and(|d| d.entities.contains(&node))
                }
                _ => false,
            };
            if !valid || object.is_suspended() {
                return Err("invalid saved simulation object ownership".into());
            }
        }
        s.validate_suspended_physics(self)?;
        s.validate_suspended_animation(self, false)?;
        s.validate_suspended_rendering(self)?;
        s.validate_suspended_audio(self)?;
        s.validate_suspended_behavior(self, false)?;
        s.validate_suspended_navigation(self)?;
        s.validate_suspended_perception(self)?;
        s.validate_billboards(self)?;
        s.validate_render_quality(self)?;
        s.validate_auto_rendering(self)?;
        let mut probe_names = BTreeSet::new();
        for (region, names) in &s.region_probes {
            if !s.living.system.residency.loaded(*region)
                || names.iter().any(|name| {
                    !probe_names.insert(name.clone())
                        || self
                            .probe_volumes
                            .iter()
                            .filter(|p| p.name == *name)
                            .count()
                            != 1
                })
            {
                return Err("invalid saved APV ownership".into());
            }
        }
        if s.region_ui
            .iter()
            .any(|(region, rel)| !s.living.system.residency.loaded(*region) || rel.is_empty())
        {
            return Err("invalid saved region UI ownership".into());
        }
        let mut corpse_ids = BTreeSet::new();
        let mut corpse_entities = BTreeSet::new();
        for (id, region, entities) in save.corpses {
            if !s
                .living
                .runtime()
                .registry()
                .get(id)
                .is_some_and(|r| r.life() == LifeState::Dead)
                || entities
                    .iter()
                    .any(|e| s.living.system.residency.owner(*e) != Some(region))
            {
                return Err("invalid saved corpse ownership".into());
            }
            if !corpse_ids.insert(id)
                || entities.is_empty()
                || entities.iter().any(|e| !corpse_entities.insert(*e))
            {
                return Err("duplicate saved corpse ownership".into());
            }
            s.living.system.bridge.restore_corpse(id, region, entities);
        }
        let mut visual_ids = BTreeSet::new();
        for (source, v) in save.loot_visuals {
            let record = s
                .living
                .runtime()
                .registry()
                .loot(source)
                .ok_or("missing saved loot record")?;
            if record.region != v.region
                || !v.entities.contains(&v.root)
                || v.entities.iter().any(|id| {
                    !visual_ids.insert(*id)
                        || corpse_entities.contains(id)
                        || s.living.system.residency.owner(*id) != Some(v.region)
                        || !self.alife_entity_exists(*id)
                })
            {
                return Err("invalid loot visual ownership".into());
            }
            s.loot_visuals.insert(source, v);
        }
        if s.living.runtime().registry().records().any(|r| {
            r.life() == LifeState::Active && s.living.system.bridge.binding(r.id).is_none()
        }) {
            return Err("missing active agent binding".into());
        }
        if s.living
            .runtime()
            .registry()
            .records()
            .any(|r| matches!(r.life(), LifeState::Activating | LifeState::Deactivating))
        {
            return Err("save contains unfinished agent transition".into());
        }
        if s.presentation
            .iter()
            .any(|(id, p)| !p.valid() || s.living.runtime().registry().get(*id).is_none())
        {
            return Err("invalid saved presentation policy".into());
        }
        if !s.streaming_budget.valid()
            || s.streaming
                .iter()
                .any(|p| !p.valid() || s.living.system.navigation.region(p.region).is_none())
            || s.streaming
                .iter()
                .map(|p| p.region)
                .collect::<BTreeSet<_>>()
                .len()
                != s.streaming.len()
        {
            return Err("invalid saved streaming policy or budget".into());
        }
        Ok(s)
    }
    pub(super) fn install_alife_restore(&mut self, mut s: SimulationSession) {
        let corpses: BTreeSet<_> = s
            .living
            .system
            .bridge
            .corpses()
            .flat_map(|(_, _, ids)| ids.iter().copied())
            .collect();
        self.play_bg.retain(|p| !corpses.contains(&p.entity));
        self.bg_sounds.retain(|p| !corpses.contains(&p.owner));
        self.alife_region_ui = s.region_ui.clone();
        for rel in s.region_ui.values() {
            if !self.ui_src.contains_key(rel) {
                if let Err(e) = self.load_ui_source(rel) {
                    log::warn!("A-Life restore UI: {e}");
                }
            }
        }
        self.rebuild_ui();
        s.strip_suspended_animators(self, None);
        s.strip_suspended_behavior(self, None);
        s.strip_suspended_perception(self, None);
        if s.gameplay_enabled() {
            s.bind_portable_graphs(self, true);
        }
        self.simulation_session = Some(s);
    }
}

impl SimulationSession {
    /// Capture the region's *current* owned content, not the original file.
    /// This preserves destroyed/moved entities, and prevents re-spawning the
    /// player when the initial region is loaded again. Corpse and loot
    /// presentations are transient; their authoritative records stay in A-Life.
    fn capture_dormant(&self, world: &World, region: RegionId) -> Result<DormantRegion, String> {
        let mut ids: BTreeSet<_> = self
            .living
            .system
            .residency
            .entities(region)
            .ok_or("unknown region")?
            .into_iter()
            .filter(|id| world.alife_entity_exists(*id))
            .collect();
        for (_, r, corpse) in self.living.system.bridge.corpses() {
            if r == region {
                for id in corpse {
                    ids.remove(id);
                }
            }
        }
        for v in self.loot_visuals.values().filter(|v| v.region == region) {
            for id in &v.entities {
                ids.remove(id);
            }
        }
        // FX are transient and must not become permanent after restoring.
        for (id, _) in &world.play_fx {
            ids.remove(id);
        }
        if world.alife_entity_ids().iter().any(|id| {
            world
                .entity_local_parent_of(*id)
                .and_then(|(_, p)| p)
                .is_some_and(|p| ids.contains(id) != ids.contains(&p))
        }) {
            return Err("region contains a cross-residency hierarchy".into());
        }
        if world
            .physics_joints
            .iter()
            .any(|j| ids.contains(&j.a) != ids.contains(&j.b))
        {
            return Err("region contains a cross-residency joint".into());
        }
        // Async work contains nonserializable closures. Do not lose side
        // effects or pending results: keep the region resident until its
        // owner runtimes have drained them. The automatic streamer retries.
        if world
            .play_bg
            .iter()
            .any(|p| ids.contains(&p.entity) && p.rt.async_pending_count() != 0)
        {
            return Err("region has in-flight Behavior tasks".into());
        }
        let mut ragdoll_states = Vec::new();
        for (i, rd) in &world.ragdolls {
            if !world.instances.get(*i).is_some_and(|o| ids.contains(&o.id)) {
                continue;
            }
            let phys = world
                .play_physics
                .as_ref()
                .ok_or("ragdoll physics missing")?;
            let pose = world.ragdoll_poses.get(i).unwrap_or(&rd.pose);
            ragdoll_states.push(
                rd.capture_regional(phys, pose)
                    .ok_or("invalid ragdoll snapshot")?,
            );
        }
        ragdoll_states.sort_by_key(|r| r.entity);
        let mut prefab_ids = BTreeSet::new();
        for p in &world.prefab_instances {
            if p.entity_ids.iter().any(|id| ids.contains(id)) {
                if !p.entity_ids.iter().all(|id| ids.contains(id)) {
                    return Err("region contains a split prefab".into());
                }
                prefab_ids.insert(p.instance_id);
            }
        }
        let mut scene = crate::scene::SceneData::from_world(world);
        scene.objects.retain(|o| ids.contains(&o.id));
        scene.groups.retain(|o| ids.contains(&o.id));
        scene.lights.retain(|o| ids.contains(&o.id));
        scene.cameras.retain(|o| ids.contains(&o.id));
        scene.audio.retain(|o| ids.contains(&o.id));
        scene.particles.retain(|o| ids.contains(&o.id));
        scene.decals.retain(|o| ids.contains(&o.id));
        scene.post_volumes.retain(|o| ids.contains(&o.id));
        scene.fog_volumes.retain(|o| ids.contains(&o.id));
        scene.reflection_probes.retain(|o| ids.contains(&o.id));
        scene.instances.retain(|p| prefab_ids.contains(&p.id));
        scene
            .physics
            .joints
            .retain(|j| ids.contains(&j.a) && ids.contains(&j.b));
        scene
            .child_order
            .roots
            .retain(|id| ids.contains(id) || prefab_ids.contains(id));
        scene.child_order.by_parent.retain(|id, kids| {
            kids.retain(|kid| ids.contains(kid) || prefab_ids.contains(kid));
            ids.contains(id)
        });
        scene.probe_volumes.retain(|p| {
            self.region_probes
                .get(&region)
                .is_some_and(|names| names.contains(&p.name))
        });
        scene.ui_doc = if region == self.primary {
            None
        } else {
            self.region_ui.get(&region).cloned()
        };
        // The global world remains alive. Do not copy its timeline or
        // full-screen shader chains into the region's dormant content.
        scene.sequence = None;
        scene.sequences.clear();
        scene.sequence_takes.clear();
        scene.active_sequence = 0;
        scene.active_take = 0;
        scene.post_graphs.clear();
        scene.post_params.clear();
        scene.compute_graphs.clear();
        scene.compute_params.clear();
        // Keep the correct region navmesh reference, not the global scene's.
        if region != self.primary {
            let uid = self
                .living
                .system
                .residency
                .scene(region)
                .ok_or("unknown region scene")?;
            let rel = world
                .assets
                .path_of(uid.get())
                .ok_or("region scene UID not resolved")?;
            let source = crate::scene::SceneData::load(
                &crate::gltf::resolve_asset_path(rel).to_string_lossy(),
                &world.assets,
            )?;
            scene.navmesh_rel = source.navmesh_rel;
        }
        let bodies = world
            .play_physics
            .as_ref()
            .map(|phys| {
                ids.iter()
                    .filter_map(|id| {
                        let pose = phys.body_transform(*id)?;
                        let (linear, angular) = phys.body_velocities(*id)?;
                        Some(DormantBody {
                            entity: *id,
                            pose: pose.to_cols_array(),
                            linear: linear.to_array(),
                            angular: angular.to_array(),
                        })
                    })
                    .collect()
            })
            .unwrap_or_default();
        let runtime = world.capture_alife_region_runtime(&ids)?;
        let particle_pools = world.particle_sim.capture_pools(&ids);
        let snapshot = DormantRegion {
            ges: scene.to_ges_string(Some(&world.assets))?,
            entities: ids.into_iter().collect(),
            bodies,
            runtime,
            particle_pools,
            ragdoll_states,
        };
        if !snapshot.valid() {
            return Err("invalid dormant region snapshot".into());
        }
        Ok(snapshot)
    }

    /// Keep the primary scene's asset names and trace all direct runtime
    /// mesh/material handles plus typed shader/material/particle dependencies.
    /// Opaque shader code retains the conservative fallback.
    fn collect_unused_assets(&mut self, world: &mut World) {
        if !self.gc_pending {
            return;
        }
        self.gc_pending = false;
        let Some(keep) = &self.asset_keep else { return };
        let mut meshes = BTreeSet::new();
        let mut color = BTreeSet::new();
        let mut data = BTreeSet::new();
        let mut material = |m: &graphon_render::snapshot::MaterialSnapshot| {
            color.extend([m.texture, m.texture_emissive]);
            data.extend([m.texture_normal, m.texture_mr, m.texture_height]);
        };
        for o in &world.instances {
            meshes.insert(o.instance.mesh.0);
            material(&o.instance.material);
            for sm in o.instance.surface_mats.values() {
                material(&sm.material);
            }
        }
        // Scene-owned scatter remains live even if the surface painted on is
        // deleted or streamed out. Retain the frozen fallback material too.
        for (_, o) in world.scatter_sources() {
            material(&o.instance.material);
            if let Some(scatter) = &o.scatter {
                for ty in &scatter.types {
                    for v in &ty.variants {
                        meshes.insert(v.mesh.0);
                        if let Some(m) = &v.material {
                            material(m);
                        }
                    }
                }
            }
        }
        for animator in world
            .animators
            .iter()
            .chain(world.animator_undo_cache.values())
        {
            meshes.insert(animator.mesh.0);
        }
        for decal in &world.decals {
            color.insert(decal.snapshot.albedo_layer);
            data.extend([decal.snapshot.normal_layer, decal.snapshot.mr_layer]);
        }
        for (_, o) in world.scatter_sources() {
            if let Some(scatter) = &o.scatter {
                for ty in &scatter.types {
                    if let Some(path) = &ty.noise_texture {
                        if let Some(id) = world.textures.id_of(path) {
                            color.insert(id);
                        }
                        if let Some(id) = world.textures_data.id_of(path) {
                            data.insert(id);
                        }
                    }
                }
            }
        }
        let empty_mesh_keep = BTreeSet::new();
        let mesh_keep = if self.stream_primary {
            &empty_mesh_keep
        } else {
            &keep.meshes
        };
        self.retain_billboard_mesh(world, &mut meshes);
        let reclaimed_mesh = Arc::make_mut(&mut world.meshes).retire_unused(&meshes, mesh_keep);
        let mut reclaimed_tex = 0;
        // A handwritten shader can use numeric layers directly. Typed graph
        // sources and material assets instead contribute explicit dependencies.
        let fingerprints = opaque_shader_fingerprints(world);
        let leases = fingerprints.as_ref().ok().and_then(|sources| {
            sources
                .iter()
                .map(|(_, hash)| {
                    self.opaque_shader_leases
                        .get(hash)
                        .filter(|lease| lease.valid_in(world))
                })
                .collect::<Option<Vec<_>>>()
        });
        let opaque = leases.is_none();
        let mut fixed_env_prefix = 0;
        let mut fixed_env_names = BTreeSet::new();
        if let Some(leases) = leases {
            for lease in leases {
                color.extend(lease.color.keys().copied());
                data.extend(lease.data.keys().copied());
                for (slot, name) in &lease.environment {
                    fixed_env_prefix = fixed_env_prefix.max(*slot as usize + 1);
                    fixed_env_names.insert(name.clone());
                }
            }
        }
        if !opaque {
            let (mut color_names, mut data_names) = (keep.color.clone(), keep.data.clone());
            let mut names = BTreeSet::<String>::new();
            let mut visit_param = |value: &SgParamValue| {
                if let SgParamValue::Texture(t) = value {
                    names.insert(t.path.clone());
                }
            };
            for graph in world
                .shader_graphs
                .values()
                .chain(world.shader_functions.values().map(|f| &f.graph))
            {
                for p in &graph.params {
                    visit_param(&p.default);
                }
            }
            for mat in world.materials.values() {
                for v in mat.sg_params.values() {
                    visit_param(v);
                }
                for pass in &mat.passes {
                    for v in pass.params.values() {
                        visit_param(v);
                    }
                }
                for reference in [&mat.texture, &mat.texture_emissive].into_iter().flatten() {
                    color_names.insert(crate::scene::asset_key(&world.assets, reference));
                }
                for reference in [&mat.texture_normal, &mat.texture_mr, &mat.texture_height]
                    .into_iter()
                    .flatten()
                {
                    data_names.insert(crate::scene::asset_key(&world.assets, reference));
                }
            }
            for mat in world.decal_materials.values() {
                for v in mat.sg_params.values() {
                    visit_param(v);
                }
                if let Some(reference) = &mat.albedo {
                    color_names.insert(crate::scene::asset_key(&world.assets, reference));
                }
                for reference in [&mat.normal, &mat.mr].into_iter().flatten() {
                    data_names.insert(crate::scene::asset_key(&world.assets, reference));
                }
            }
            for o in world
                .instances
                .iter()
                .chain(world.scene_scatter.iter().map(|field| &field.owner))
            {
                for v in o.instance.sg_params.values() {
                    visit_param(v);
                }
                for sm in o.instance.surface_mats.values() {
                    for v in sm.sg_params.values() {
                        visit_param(v);
                    }
                }
            }
            for params in world
                .post_sg_params
                .values()
                .chain(world.compute_sg_params.values())
                .chain(
                    world
                        .cameras
                        .iter()
                        .flat_map(|c| c.post_stack.iter().map(|e| &e.params)),
                )
                .chain(
                    world
                        .post_volumes
                        .iter()
                        .flat_map(|v| v.profile.resources.post_stack.iter().map(|e| &e.params)),
                )
            {
                for v in params.values() {
                    visit_param(v);
                }
            }
            for volume in &world.post_volumes {
                for v in volume.overrides.values() {
                    visit_param(v);
                }
            }
            drop(visit_param);
            for graph in world
                .shader_graphs
                .values()
                .chain(world.shader_functions.values().map(|f| &f.graph))
            {
                // Snapshot baking walks both top-level nodes and stored subgraphs.
                // Keep precisely the authored table for explicit material resources.
                for node in graph
                    .nodes
                    .iter()
                    .chain(graph.subgraphs.iter().flat_map(|group| &group.nodes))
                {
                    match &node.kind {
                        graphon_render::SgNodeKind::TextureAsset2D { path, role }
                        | graphon_render::SgNodeKind::TextureArrayAsset { path, role } => {
                            use graphon_render::shader_graph::SgTextureObj;
                            let library_names = match role {
                                SgTextureObj::MaterialData => &mut data_names,
                                SgTextureObj::MaterialColor => &mut color_names,
                            };
                            library_names.insert(path.clone());
                        }
                        graphon_render::SgNodeKind::ConstantTexture { path, .. }
                        | graphon_render::SgNodeKind::TriplanarTexture { path, .. } => {
                            names.insert(path.clone());
                        }
                        _ => {}
                    }
                }
            }
            for graph in world
                .shader_graphs
                .values()
                .chain(world.shader_functions.values().map(|f| &f.graph))
                .chain(
                    world
                        .free_compute
                        .iter()
                        .chain(world.free_light.iter())
                        .map(|pass| &pass.graph),
                )
            {
                for r in &graph.resources {
                    let key = graphon_render::graph_texture::GraphImageBinding::key(&r.texture);
                    if !key.starts_with("target:") {
                        names.extend(
                            key.split(';')
                                .map(str::trim)
                                .filter(|k| !k.is_empty())
                                .map(str::to_owned),
                        );
                    }
                }
            }
            // Pin both roles for exposed graph textures: the same path can
            // be sampled in either domain, depending on graph compilation.
            color_names.extend(names.iter().cloned());
            data_names.extend(names);
            for p in &world.particles {
                color_names.extend(p.params.texture.iter().cloned());
                data_names.extend(
                    p.params
                        .normal_texture
                        .iter()
                        .chain(p.params.flow_texture.iter())
                        .chain(p.params.distortion_texture.iter())
                        .cloned(),
                );
            }
            for v in &world.fog_volume_nodes {
                color_names.extend(v.texture.iter().cloned());
            }
            // Include the normalized spelling used by the asset resolver.
            let normalized_color: BTreeSet<_> =
                color_names.iter().map(|s| graph_rel_key(s)).collect();
            let normalized_data: BTreeSet<_> =
                data_names.iter().map(|s| graph_rel_key(s)).collect();
            for i in 0..world.textures.len() as u32 {
                if normalized_color.contains(&graph_rel_key(world.textures.name_of(i))) {
                    color.insert(i);
                }
            }
            for i in 0..world.textures_data.len() as u32 {
                if normalized_data.contains(&graph_rel_key(world.textures_data.name_of(i))) {
                    data.insert(i);
                }
            }
            reclaimed_tex += Arc::make_mut(&mut world.textures).retire_unused(&color, &color_names);
            reclaimed_tex +=
                Arc::make_mut(&mut world.textures_data).retire_unused(&data, &data_names);
        }
        let reclaimed_env = if opaque {
            0
        } else {
            let mut paths: BTreeSet<_> = world
                .shader_graphs
                .values()
                .chain(world.shader_functions.values().map(|f| &f.graph))
                .flat_map(|g| g.nodes.iter())
                .filter_map(|n| match &n.kind {
                    graphon_render::SgNodeKind::SampleCubemap { path } => Some(path.clone()),
                    _ => None,
                })
                .collect();
            paths.extend(fixed_env_names);
            world
                .sg_envs
                .borrow_mut()
                .retire_unused_with_fixed_prefix(&paths, fixed_env_prefix)
        };
        // PCM assets are name-addressed; retain current emitters, loops,
        // queued one-shots and the project surface catalogue. Behavior audio
        // reloads lazily on the next explicit playback request.
        let mut audio_live: BTreeSet<String> = world
            .emitters
            .iter()
            .map(|e| e.buffer.clone())
            .chain(world.bg_sounds.iter().map(|e| e.buffer.clone()))
            .chain(world.play_sound_requests.iter().map(|e| e.buffer.clone()))
            .collect();
        for reference in world.project.surface_audio_refs() {
            let key = if reference.uid != 0 {
                world
                    .assets
                    .path_of(reference.uid)
                    .unwrap_or(&reference.path)
            } else {
                &reference.path
            };
            if let Some(key) = super::load::normalize_audio_buffer_key(key) {
                audio_live.insert(key);
            }
        }
        let audio_normalized: BTreeSet<_> = audio_live
            .iter()
            .map(|s| super::load::normalize_audio_buffer_key(s).unwrap_or_else(|| s.clone()))
            .collect();
        for i in 0..world.audio_buffers.len() {
            let name = &world.audio_buffers.asset(i).name;
            if audio_normalized.contains(
                &super::load::normalize_audio_buffer_key(name).unwrap_or_else(|| name.clone()),
            ) {
                audio_live.insert(name.clone());
            }
        }
        let reclaimed_audio = Arc::make_mut(&mut world.audio_buffers).retire_unused(&audio_live);
        if reclaimed_audio > 0 {
            log::debug!("A-Life released {reclaimed_audio} decoded audio assets");
        }
        if reclaimed_mesh + reclaimed_tex + reclaimed_env > 0 {
            world.particle_frame = Default::default();
            world.material_asset_cache.borrow_mut().clear();
            world.sg_param_cache.borrow_mut().clear();
            world.invalidate_sg_identity_cache();
            world.touch();
            log::debug!("A-Life reclaimed {reclaimed_mesh} mesh, {reclaimed_tex} texture and {reclaimed_env} environment slots");
        }
    }

    /// One presentation per authoritative stash. Removal/unload never deletes
    /// the item record; loading the region recreates its presentation.
    fn sync_loot_visuals(&mut self, world: &mut World) {
        let remove: Vec<_> = self
            .loot_visuals
            .iter()
            .filter(|(id, v)| {
                !self
                    .living
                    .runtime()
                    .registry()
                    .loot(**id)
                    .is_some_and(|r| {
                        !r.items.is_empty() && self.living.system.residency.loaded(r.region)
                    })
                    || v.entities.iter().any(|e| !world.alife_entity_exists(*e))
            })
            .map(|(id, _)| *id)
            .collect();
        for id in remove {
            if let Some(v) = self.loot_visuals.remove(&id) {
                self.gc_pending = true;
                world.alife_remove_entities(&v.entities);
                for e in v.entities {
                    self.living.system.residency.release_entity(e);
                }
            }
        }
        let budget = self.lod_config.max_changes;
        let pending: Vec<_> = self
            .living
            .runtime()
            .registry()
            .loot_records()
            .filter(|r| {
                !r.items.is_empty()
                    && self.living.system.residency.loaded(r.region)
                    && !self.loot_visuals.contains_key(&r.source)
            })
            .take(budget)
            .cloned()
            .collect();
        for record in pending {
            let pos = Vec3::from_array(record.position);
            let mut binding = None;
            if let Some(uid) = self.loot_prefab {
                if !self.templates.contains_key(&uid) {
                    if let Some(rel) = world.assets.path_of(uid.get()).map(str::to_owned) {
                        if let Ok(template) = crate::scene::SceneData::load(
                            &crate::gltf::resolve_asset_path(&rel).to_string_lossy(),
                            &world.assets,
                        ) {
                            if supported_agent_template(&template) {
                                self.templates.insert(uid, (rel, Arc::new(template)));
                            }
                        }
                    }
                }
                if let Some((rel, template)) = self.templates.get(&uid) {
                    if let Ok(root) = world.spawn_gameplay_template(rel, template, pos) {
                        if let Some(p) = world
                            .prefab_instances
                            .iter()
                            .find(|p| p.root_entity == root)
                        {
                            binding = Some((root, p.entity_ids.clone()));
                        }
                    }
                }
            }
            // No asset UID is fabricated. A procedural stash marker is the
            // default, and also the fallback for an unavailable authored asset.
            let (root, entities) = binding.unwrap_or_else(|| {
                let m = Mat4::from_scale_rotation_translation(
                    Vec3::new(0.5, 0.3, 0.5),
                    glam::Quat::IDENTITY,
                    pos + Vec3::Y * 0.15,
                );
                let root = world.spawn_gameplay_object("A-Life loot", "cube", m, None);
                if let Some(o) = world.instances.iter_mut().find(|o| o.id == root) {
                    o.instance.material.albedo = Vec3::new(0.7, 0.36, 0.08);
                }
                (root, vec![root])
            });
            if self
                .living
                .system
                .residency
                .adopt_entities(record.region, &entities)
                .is_err()
            {
                world.alife_remove_entities(&entities);
                continue;
            }
            self.loot_visuals.insert(
                record.source,
                LootVisual {
                    region: record.region,
                    root,
                    entities,
                },
            );
        }
    }

    /// Actual online locomotion delegates to the authored graph or, for
    /// graph-free character roots, the existing collision-aware controller.
    fn drive_online(&mut self, world: &mut World, dt: f32) {
        let ids: Vec<_> = self.living.system.bridge.agents().collect();
        self.online_paths.retain(|id, _| {
            self.living.system.bridge.binding(*id).is_some()
                && self.living.travel(*id).is_some_and(|t| {
                    matches!(t.status, TravelStatus::Moving | TravelStatus::Waiting)
                })
        });
        let mut neighbours: Vec<_> = ids
            .iter()
            .filter_map(|&id| {
                let binding = self.living.system.bridge.binding(id)?;
                let region = self.living.system.bridge.region(id)?;
                let policy = self.presentation.get(&id).cloned().unwrap_or_default();
                let position = world.bg_self_pos(binding.root)? - Vec3::Y * policy.root_height;
                Some(OnlineNeighbour {
                    id,
                    region,
                    position,
                    radius: policy.capsule_radius,
                    half_height: policy.capsule_half_height,
                })
            })
            .collect();
        let mut departed = Vec::new();
        let tick = self.living.runtime().clock().tick();
        let registry = self.living.runtime().registry();
        self.steering_candidates.begin(
            self.living.system.subsystems.epoch(),
            tick,
            &neighbours,
            |id| registry.get(id).map(|agent| agent.generation),
        );
        for id in ids {
            let Some(t) = self
                .living
                .travel(id)
                .filter(|t| matches!(t.status, TravelStatus::Moving | TravelStatus::Waiting))
            else {
                continue;
            };
            let Some(portal_id) = t.route.portals.get(t.cursor).copied() else {
                continue;
            };
            let Some(portal) = self.living.system.navigation.portal(portal_id) else {
                continue;
            };
            let Some(binding) = self.living.system.bridge.binding(id) else {
                continue;
            };
            let root = binding.root;
            let policy = self.presentation.get(&id).cloned().unwrap_or_default();
            let Some(pos) = world
                .bg_self_pos(root)
                .map(|p| p - Vec3::Y * policy.root_height)
            else {
                continue;
            };
            let goal = Vec3::from_array(portal.exit);
            let health = self
                .living
                .runtime()
                .registry()
                .get(id)
                .map_or(1., |r| (r.health / r.max_health).clamp(0.1, 1.));
            let load = 1000. / (1000. + f32::from(t.load_permille));
            let canonical_speed = 2. * (t.speed_permille as f32 / 1000.) * health * load;
            if pos.distance(goal) < 0.6 {
                if let Some(var) = policy.route_active_variable.as_deref() {
                    world.bg_set_var(root, var, crate::behavior_graph::BgValue::Bool(false));
                }
                departed.push(id);
                continue;
            }
            if let (Some(goal_var), Some(speed_var)) = (
                policy.route_goal_variable.as_deref(),
                policy.route_speed_variable.as_deref(),
            ) {
                let goal_ok = world.bg_set_var(
                    root,
                    goal_var,
                    crate::behavior_graph::BgValue::Vec3(
                        (goal + Vec3::Y * policy.root_height).to_array(),
                    ),
                );
                let speed_ok = world.bg_set_var_f32(root, speed_var, canonical_speed);
                if goal_ok && speed_ok {
                    if let Some(var) = policy.route_active_variable.as_deref() {
                        world.bg_set_var(root, var, crate::behavior_graph::BgValue::Bool(true));
                    }
                } else {
                    log::warn!("A-Life agent {id:?}: authored route goal/speed variables are missing or have incompatible types");
                }
                continue;
            }
            // Never run the built-in mover concurrently with a graph which
            // could own locomotion. Graph-driven travel must author both the
            // goal and canonical speed variables.
            if world.play_bg.iter().any(|p| {
                binding.entities.contains(&p.entity)
                    && !self.living.runtime().registry().get(id).is_some_and(|r| {
                        self.living
                            .cognition
                            .matches_logical_graph(r.archetype, &p.plan.graph)
                    })
            }) {
                continue;
            }
            let Some(nav) = self.navmeshes.get(&portal.from) else {
                continue;
            };
            let cadence = self.living.navigation_interval(id).max(1);
            let replan = self.online_paths.get(&id).is_none_or(|p| {
                p.portal != portal_id
                    || (p.detour.is_none()
                        && (p.needs_replan
                            || tick.get().saturating_sub(p.last_replan.get()) >= cadence))
            });
            if replan {
                let side = self
                    .online_paths
                    .get(&id)
                    .filter(|p| p.portal == portal_id)
                    .map_or(1., |p| p.preferred_side);
                if let Some(points) = crate::nav::find_path(nav, pos, goal) {
                    self.online_paths.insert(
                        id,
                        OnlinePath {
                            portal: portal_id,
                            points,
                            cursor: 0,
                            last_replan: tick,
                            detour: None,
                            stalled_seconds: 0.,
                            preferred_side: side,
                            needs_replan: false,
                        },
                    );
                } else {
                    self.online_paths.remove(&id);
                }
            }
            let Some(path) = self.online_paths.get_mut(&id) else {
                continue;
            };
            if !dt.is_finite() || dt <= 0. {
                continue;
            }
            let dt = dt.min(0.1);
            // Do not discard the final waypoint before reaching the portal.
            while path.cursor + 1 < path.points.len()
                && pos.distance(path.points[path.cursor]) < 0.35
            {
                path.cursor += 1;
            }
            let Some(next) = path.points.get(path.cursor).copied() else {
                continue;
            };
            if let Some(detour) = path.detour.as_mut() {
                if pos.distance(detour.points[detour.cursor]) < 0.16 {
                    detour.cursor += 1;
                    if detour.cursor == detour.points.len() {
                        path.detour = None;
                        path.needs_replan = true;
                        path.stalled_seconds = 0.;
                        continue;
                    }
                }
            }
            if path.detour.is_none() {
                let me = OnlineNeighbour {
                    id,
                    region: portal.from,
                    position: pos,
                    radius: policy.capsule_radius,
                    half_height: policy.capsule_half_height,
                };
                let local = self
                    .steering_candidates
                    .select(&me, &neighbours, path.preferred_side);
                path.detour = choose_online_detour(nav, me, next, local, path.preferred_side);
            }
            let target = path.detour.as_ref().map_or(next, |d| d.points[d.cursor]);
            let delta = (target - pos).clamp_length_max(canonical_speed * dt);
            let _ = world.bg_move_character(
                root,
                delta,
                policy.capsule_radius,
                policy.capsule_half_height,
                dt,
            );
            let actual = world
                .bg_self_pos(root)
                .map_or(pos, |p| p - Vec3::Y * policy.root_height);
            if let Some((index, me)) = neighbours.iter_mut().enumerate().find(|(_, n)| n.id == id) {
                me.position = actual;
                self.steering_candidates.moved(index, me);
            }
            let intended = horizontal(delta).length();
            let progress = horizontal(actual - pos).dot(horizontal(delta).normalize_or_zero());
            if intended > 0.001 && progress < intended * 0.15 {
                path.stalled_seconds += dt;
                if path.stalled_seconds >= 0.5 {
                    // A wall or another moving NPC may invalidate a detour.
                    // Retry the opposite side and rebuild from the actual pose.
                    path.detour = None;
                    path.needs_replan = true;
                    path.preferred_side = -path.preferred_side;
                    path.stalled_seconds = 0.;
                }
            } else {
                path.stalled_seconds = 0.;
            }
        }

        for id in departed {
            let regions = self
                .living
                .system
                .bridge
                .agents()
                .filter_map(|id| {
                    Some((
                        self.living.system.bridge.binding(id)?.root,
                        self.living.system.bridge.region(id)?,
                    ))
                })
                .collect();
            let root_agents = self
                .living
                .system
                .bridge
                .agents()
                .filter_map(|id| Some((self.living.system.bridge.binding(id)?.root, id)))
                .collect();
            let mut backend = WorldAgentBackend {
                world,
                primary: self.primary,
                navmeshes: &self.navmeshes,
                regions,
                presentation: &self.presentation,
                root_agents,
                animation_cache: &mut self.animation_cache,
                templates: &mut self.templates,
                initial: false,
                visibility_distance: self.lod_config.reduced,
            };
            if self.living.depart_online_at_exit(&mut backend, id).is_ok() {
                self.online_paths.remove(&id);
            }
        }
    }
}

/// Lightweight debug data for live NPC labels. No full registry/debugger snapshot.
#[derive(Clone, Debug)]
pub struct AlifeNameplate {
    pub agent: AgentId,
    pub root: u64,
    pub anchor: Vec3,
    pub region: RegionId,
    pub faction: Option<FactionId>,
    pub lod: AiLod,
    pub health: f32,
    pub max_health: f32,
    pub goal: Option<AssetUid>,
    pub activity_names: AlifeActivityNames,
    pub faction_name: String,
    pub region_name: String,
    pub travel_name: Option<String>,
    pub action: Option<AssetUid>,
    pub task: Option<TaskId>,
    pub target: Option<AgentId>,
    pub travel: Option<(RegionId, TravelStatus)>,
    pub fatigue: Option<f32>,
    pub threat: f32,
}

impl World {
    /// Returns at most max_labels nearby active bindings, anchored to their
    /// current rendered meshes (not the potentially stale logical position).
    /// Offline agents and corpses have no live binding and never get labels.
    pub fn alife_nameplates(
        &self,
        eye: Vec3,
        max_distance: f32,
        max_labels: usize,
    ) -> Vec<AlifeNameplate> {
        let Some(s) = self.simulation_session.as_ref().filter(|_| self.playing) else {
            return Vec::new();
        };
        if !eye.is_finite() || !max_distance.is_finite() || max_distance <= 0.0 || max_labels == 0 {
            return Vec::new();
        }
        let living = &s.living;
        let registry = living.runtime().registry();
        let limit = max_distance * max_distance;
        let mut candidates: Vec<_> = living
            .system
            .bridge
            .agents()
            .filter_map(|id| {
                let r = registry.get(id)?;
                let binding = living.system.bridge.binding(id)?;
                let distance = Vec3::from_array(r.position).distance_squared(eye);
                (r.life() == LifeState::Active && distance.is_finite() && distance <= limit)
                    .then_some((distance, r, binding))
            })
            .collect();
        candidates.sort_unstable_by(|a, b| a.0.total_cmp(&b.0).then_with(|| a.1.id.cmp(&b.1.id)));
        candidates.truncate(max_labels.min(256));
        // Scan rendered objects once; include child meshes and emit one label
        // per binding, even for complex multi-mesh prefabs.
        let mut owners = BTreeMap::new();
        for (_, r, binding) in &candidates {
            for entity in &binding.entities {
                owners.insert(*entity, r.id);
            }
        }
        let mut bounds: BTreeMap<AgentId, (Vec3, Vec3)> = BTreeMap::new();
        if owners.is_empty() {
            return Vec::new();
        }
        for (index, object) in self.instances.iter().enumerate() {
            if !object.enabled || object.nav_source {
                continue;
            }
            let Some(&id) = owners.get(&object.id) else {
                continue;
            };
            let Some((center, radius)) = self.instance_bounds(index) else {
                continue;
            };
            if !center.is_finite() || !radius.is_finite() || radius < 0.0 {
                continue;
            }
            let extent = Vec3::splat(radius);
            bounds
                .entry(id)
                .and_modify(|(lo, hi)| {
                    *lo = lo.min(center - extent);
                    *hi = hi.max(center + extent);
                })
                .or_insert((center - extent, center + extent));
        }
        candidates
            .into_iter()
            .filter_map(|(_, r, binding)| {
                let (lo, hi) = bounds.get(&r.id)?;
                let center = (*lo + *hi) * 0.5;
                let anchor = Vec3::new(center.x, hi.y + 0.25, center.z);
                Some(AlifeNameplate {
                    agent: r.id,
                    root: binding.root,
                    anchor,
                    region: r.region,
                    faction: r.faction,
                    lod: living.lod.current(r.id),
                    health: r.health,
                    max_health: r.max_health,
                    goal: living.cognition.selector.current(r.id).map(|g| g.id),
                    activity_names: s.names.describe(living, r),
                    faction_name: s.names.faction(r.faction),
                    region_name: s.names.region(r.region),
                    travel_name: living
                        .travel(r.id)
                        .map(|t| s.names.region(t.route.destination)),
                    action: living
                        .cognition
                        .active_action(r.id)
                        .map(|t| t.action)
                        .or(r.intent.map(|i| i.action)),
                    task: r.task,
                    target: r.target,
                    travel: living.travel(r.id).map(|t| (t.route.destination, t.status)),
                    fatigue: living.cognition.needs.urgency(r.id, NeedKind::Fatigue),
                    threat: living.strategic.hazards.get(&r.region).map_or(0.0, |h| h.0),
                })
            })
            .collect()
    }
}

#[cfg(test)]
#[path = "alife_tests.rs"]
mod tests;

/// Marker +Z points along the intended direction of travel at each end.
/// Preserve world up (gravity) and ignore marker scale and pitch.
fn portal_heading(m: Mat4) -> Option<f32> {
    let f = m.z_axis.truncate();
    let h = Vec3::new(f.x, 0., f.z);
    (h.is_finite() && h.length_squared() > 1e-8).then(|| h.x.atan2(h.z))
}
fn portal_motion(from: Vec3, to: Vec3, rotation: glam::Quat) -> Mat4 {
    Mat4::from_translation(to) * Mat4::from_quat(rotation) * Mat4::from_translation(-from)
}

fn opaque_graph(graph: &graphon_render::ShaderGraph) -> bool {
    graph.nodes.iter().any(|n| {
        matches!(
            &n.kind,
            graphon_render::SgNodeKind::CustomExpr { .. }
                | graphon_render::SgNodeKind::BakedTexture { .. }
                | graphon_render::SgNodeKind::TriplanarBaked { .. }
                | graphon_render::SgNodeKind::BakedCubemap { .. }
        )
    })
}
fn graph_fingerprint(graph: &graphon_render::ShaderGraph) -> Result<u64, String> {
    let source = graph.to_gsg_string().map_err(|e| e.to_string())?;
    Ok(graphon_render::hash::fnv1a(source.as_bytes()))
}
fn opaque_shader_fingerprints(world: &World) -> Result<Vec<(String, u64)>, String> {
    let mut result = Vec::new();
    for code in world.shader_codes.values() {
        result.push((code.rel.clone(), code.identity_hash));
    }
    for (uid, g) in &world.shader_graphs {
        if opaque_graph(g) {
            result.push((
                world
                    .shader_rel_of(*uid)
                    .unwrap_or_else(|| format!("graph:{uid}")),
                graph_fingerprint(g)?,
            ));
        }
    }
    for f in world.shader_functions.values() {
        if opaque_graph(&f.graph) {
            result.push((f.rel.clone(), graph_fingerprint(&f.graph)?));
        }
    }
    for (name, free) in world
        .free_light
        .iter()
        .map(|f| ("free-light".to_owned(), f))
        .chain(
            world
                .free_compute
                .iter()
                .enumerate()
                .map(|(i, f)| (format!("free-compute:{i}"), f)),
        )
    {
        let mut bytes = Vec::new();
        for graph in std::iter::once(&free.graph).chain(free.fns.iter()) {
            bytes.extend_from_slice(&graph_fingerprint(graph)?.to_le_bytes());
        }
        result.push((name, graphon_render::hash::fnv1a(&bytes)));
    }
    result.sort();
    result.dedup();
    Ok(result)
}
