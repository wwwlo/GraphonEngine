//! Read-only A-Life diagnostics; display names are project metadata.
use super::*;

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct AlifeDisplayNames {
    pub regions: BTreeMap<u64, String>,
    pub factions: BTreeMap<u64, String>,
    pub goals: BTreeMap<u64, String>,
    pub actions: BTreeMap<u64, String>,
    pub tasks: BTreeMap<u64, String>,
}
impl AlifeDisplayNames {
    pub(super) fn load(project: &std::path::Path) -> Self {
        let path = crate::simulation_config_files::SimulationConfigFile::Names
            .path(project.parent().unwrap_or(std::path::Path::new(".")));
        match std::fs::read_to_string(&path) {
            Ok(text) => serde_yaml_ng::from_str(&text).unwrap_or_else(|e| {
                log::warn!("A-Life names {}: {e}", path.display());
                Self::default()
            }),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Self::default(),
            Err(e) => {
                log::warn!("A-Life names {}: {e}", path.display());
                Self::default()
            }
        }
    }
    fn lookup(map: &BTreeMap<u64, String>, id: u64) -> Option<String> {
        map.get(&id).filter(|s| !s.trim().is_empty()).cloned()
    }
    fn named(map: &BTreeMap<u64, String>, id: Option<u64>, missing: &str) -> String {
        match id {
            None => "—".into(),
            Some(id) => Self::lookup(map, id).unwrap_or_else(|| format!("{missing} №{id}")),
        }
    }
    pub fn region(&self, id: RegionId) -> String {
        Self::named(&self.regions, Some(id.get()), "Регион")
    }
    pub fn faction(&self, id: Option<FactionId>) -> String {
        Self::named(&self.factions, id.map(|id| id.get()), "Фракция")
    }
    fn goal(&self, id: Option<AssetUid>) -> String {
        Self::named(&self.goals, id.map(|id| id.get()), "Цель без названия")
    }
    fn action(&self, id: Option<AssetUid>) -> String {
        Self::named(
            &self.actions,
            id.map(|id| id.get()),
            "Действие без названия",
        )
    }
    fn task(&self, living: &LivingWorld, agent: &AgentRecord) -> String {
        let Some(id) = agent.task else {
            return "—".into();
        };
        if let Some(lease) = living
            .cognition
            .terrains
            .lease(agent.id)
            .filter(|l| l.job == id)
        {
            if let Some(job) = living
                .cognition
                .terrains
                .get(lease.terrain)
                .and_then(|t| t.jobs.iter().find(|j| j.id == id))
            {
                return Self::lookup(&self.tasks, id.get())
                    .unwrap_or_else(|| format!("Работа: {}", self.action(Some(job.action))));
            }
        }
        if let Some(task) = living
            .quests
            .tasks()
            .find(|t| t.id == id && t.assigned == Some(agent.id) && !t.finished)
        {
            return format!("Квест: {}", self.goal(Some(task.goal)));
        }
        if living.strategic.economic_task_owner(id) == Some(agent.id) {
            if let Some(task) = living.strategic.economy.tasks().find(|t| t.id == id) {
                let kind = match task.kind {
                    EconomicTaskKind::Find => "Найти ресурсы",
                    EconomicTaskKind::Purchase => "Купить ресурсы",
                    EconomicTaskKind::Deliver => "Доставить ресурсы",
                    EconomicTaskKind::Escort => "Сопровождать груз",
                };
                return format!(
                    "{kind} ({}, шт. {})",
                    self.region(task.region),
                    task.missing
                );
            }
        }
        Self::named(&self.tasks, Some(id.get()), "Задача без названия")
    }
    pub(super) fn describe(&self, living: &LivingWorld, agent: &AgentRecord) -> AlifeActivityNames {
        AlifeActivityNames {
            goal: self.goal(living.cognition.selector.current(agent.id).map(|g| g.id)),
            action: self.action(
                living
                    .cognition
                    .active_action(agent.id)
                    .map(|t| t.action)
                    .or(agent.intent.map(|i| i.action)),
            ),
            task: self.task(living, agent),
        }
    }
}
#[derive(Clone, Debug)]
pub struct AlifeActivityNames {
    pub goal: String,
    pub action: String,
    pub task: String,
}
impl Default for AlifeActivityNames {
    fn default() -> Self {
        Self {
            goal: "—".into(),
            action: "—".into(),
            task: "—".into(),
        }
    }
}

#[derive(Clone, Debug)]
pub struct AlifeGraphRegion {
    pub id: RegionId,
    pub scene: AssetUid,
    pub name: String,
    pub state: Option<ResidencyState>,
    pub total: usize,
    pub online: usize,
    pub threat: f32,
    pub owner: String,
    pub center: Option<[f32; 2]>,
}
#[derive(Clone, Debug)]
pub struct AlifeGraphPortal {
    pub portal: Portal,
    pub moving: usize,
    pub waiting: usize,
    pub capacity: Option<u32>,
}
#[derive(Clone, Debug)]
pub struct AlifeGraphAgent {
    pub id: AgentId,
    pub region: RegionId,
    pub lod: AiLod,
    pub online: bool,
    pub health: f32,
    pub names: AlifeActivityNames,
    pub faction: String,
    pub destination: Option<RegionId>,
    pub status: Option<TravelStatus>,
    pub remaining: Vec<PortalId>,
    pub progress: f32,
}
#[derive(Clone, Debug)]
pub struct AlifeGraphSnapshot {
    pub live: bool,
    pub tick: u64,
    pub revision: u64,
    pub primary: RegionId,
    pub player_region: Option<RegionId>,
    pub regions: Vec<AlifeGraphRegion>,
    pub portals: Vec<AlifeGraphPortal>,
    pub agents: Vec<AlifeGraphAgent>,
    pub total: usize,
    pub online: usize,
    pub selected_total: usize,
}
fn center(streaming: &[RegionStreamingPolicy], id: RegionId) -> Option<[f32; 2]> {
    streaming
        .iter()
        .find(|p| p.region == id)
        .map(|p| [(p.min[0] + p.max[0]) * 0.5, (p.min[2] + p.max[2]) * 0.5])
        .filter(|p| p.iter().all(|v| v.is_finite()))
}
impl World {
    /// Runtime counts include every living agent, including offline NPCs.
    /// Detailed rows are bounded and filtered by selected region.
    pub fn alife_graph_snapshot(
        &self,
        selected: Option<RegionId>,
        limit: usize,
    ) -> Option<AlifeGraphSnapshot> {
        let session = self.simulation_session.as_ref().filter(|_| self.playing)?;
        let living = &session.living;
        let names = &session.names;
        let mut counts: BTreeMap<RegionId, (usize, usize)> = BTreeMap::new();
        let mut flows: BTreeMap<PortalId, (usize, usize)> = BTreeMap::new();
        let mut agents = Vec::new();
        let (mut total, mut online, mut selected_total) = (0, 0, 0);
        for r in living
            .runtime()
            .registry()
            .records()
            .filter(|r| r.is_alive())
        {
            let active = living.system.bridge.binding(r.id).is_some();
            total += 1;
            online += usize::from(active);
            let c = counts.entry(r.region).or_default();
            c.0 += 1;
            c.1 += usize::from(active);
            let travel = living.travel(r.id);
            if let Some(t) = travel {
                if let Some(p) = t.route.portals.get(t.cursor) {
                    let f = flows.entry(*p).or_default();
                    match t.status {
                        TravelStatus::Moving => f.0 += 1,
                        TravelStatus::Waiting => f.1 += 1,
                        _ => {}
                    }
                }
            }
            if selected.is_none_or(|id| id == r.region) {
                selected_total += 1;
                if agents.len() < limit.min(1024) {
                    let progress = travel
                        .and_then(|t| {
                            let p = living
                                .system
                                .navigation
                                .portal(*t.route.portals.get(t.cursor)?)?;
                            Some(
                                (t.progress_units as f64 / (p.travel_ticks as f64 * 1000.))
                                    .clamp(0., 1.) as f32,
                            )
                        })
                        .unwrap_or(0.);
                    agents.push(AlifeGraphAgent {
                        id: r.id,
                        region: r.region,
                        lod: living.lod.current(r.id),
                        online: active,
                        health: r.health,
                        names: names.describe(living, r),
                        faction: names.faction(r.faction),
                        destination: travel.map(|t| t.route.destination),
                        status: travel.map(|t| t.status),
                        remaining: travel.map_or_else(Vec::new, |t| {
                            t.route.portals.iter().skip(t.cursor).copied().collect()
                        }),
                        progress,
                    });
                }
            }
        }
        let regions = living
            .system
            .navigation
            .regions()
            .map(|r| {
                let (total, online) = counts.get(&r.id).copied().unwrap_or_default();
                let owner = living.strategic.territories.owner(r.id);
                AlifeGraphRegion {
                    id: r.id,
                    scene: r.scene,
                    name: names.region(r.id),
                    state: living.system.residency.state(r.id),
                    total,
                    online,
                    threat: living.strategic.hazards.get(&r.id).map_or(0., |h| h.0),
                    owner: names.faction(owner),
                    center: center(&session.streaming, r.id),
                }
            })
            .collect();
        let portals = living
            .system
            .navigation
            .portals()
            .map(|p| {
                let (moving, waiting) = flows.get(&p.id).copied().unwrap_or_default();
                AlifeGraphPortal {
                    portal: p.clone(),
                    moving,
                    waiting,
                    capacity: living.portal_capacity(p.id),
                }
            })
            .collect();
        Some(AlifeGraphSnapshot {
            live: true,
            tick: living.runtime().clock().tick().get(),
            revision: living.system.navigation.revision(),
            primary: session.primary,
            player_region: Some(session.player_region),
            regions,
            portals,
            agents,
            total,
            online,
            selected_total,
        })
    }
    /// Edit preview uses the project definition, never starts a simulation or
    /// mutates the scene. The caller caches it until explicit refresh.
    pub fn alife_graph_preview(&self) -> Result<AlifeGraphSnapshot, String> {
        let path = crate::simulation_config_files::SimulationConfigFile::World.path(
            self.project_path
                .parent()
                .unwrap_or(std::path::Path::new(".")),
        );
        let mut def: AlifeWorldDefinition = match std::fs::read_to_string(&path) {
            Ok(text) => serde_yaml_ng::from_str(&text).map_err(|e| e.to_string())?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                let primary = self
                    .alife_authoring
                    .as_ref()
                    .and_then(|a| {
                        a.components.iter().find_map(|n| match &n.component {
                            SceneAlifeComponent::Region { region, .. } => Some(*region),
                            _ => None,
                        })
                    })
                    .ok_or("Нет simulation_world.yaml или alife_world.yaml или авторского главного региона")?;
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
            Err(e) => return Err(format!("{}: {e}", path.display())),
        };
        self.alife_merge_authored(&mut def)?;
        self.alife_resolve_portal_markers(&mut def)?;

        let graph = NavigationGraph::from_definitions(def.regions.clone(), def.portals.clone())
            .map_err(|e| format!("{e:?}"))?;
        let names = AlifeDisplayNames::load(&self.project_path);
        let mut counts = BTreeMap::<RegionId, usize>::new();
        for a in &def.agents {
            *counts.entry(a.region).or_default() += 1;
        }
        let regions = graph
            .regions()
            .map(|r| AlifeGraphRegion {
                id: r.id,
                scene: r.scene,
                name: names.region(r.id),
                state: None,
                total: counts.get(&r.id).copied().unwrap_or(0),
                online: 0,
                threat: 0.,
                owner: "—".into(),
                center: center(&def.streaming, r.id),
            })
            .collect();
        let portals = graph
            .portals()
            .map(|p| AlifeGraphPortal {
                portal: p.clone(),
                moving: 0,
                waiting: 0,
                capacity: def.portal_capacity.get(&p.id).copied(),
            })
            .collect();
        Ok(AlifeGraphSnapshot {
            live: false,
            tick: 0,
            revision: graph.revision(),
            primary: def.primary,
            player_region: None,
            regions,
            portals,
            agents: Vec::new(),
            total: def.agents.len(),
            online: 0,
            selected_total: 0,
        })
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn alife_display_names_catalog_resolves_and_falls_back() {
        let n: AlifeDisplayNames=serde_yaml_ng::from_str("goals: {8501: Пополнить запасы}\nactions: {8001: Работать}\ntasks: {6001: Дежурство}\n").unwrap();
        assert_eq!(
            n.goal(Some(AssetUid::new(8501).unwrap())),
            "Пополнить запасы"
        );
        assert_eq!(n.action(Some(AssetUid::new(8001).unwrap())), "Работать");
        assert_eq!(
            n.goal(Some(AssetUid::new(999).unwrap())),
            "Цель без названия №999"
        );
        assert_eq!(n.action(None), "—");
    }
}

/// Runtime telemetry, deliberately separate from distance-band estimates.
#[derive(Clone, Debug)]
pub struct SimulationChannelReport {
    pub channel: SimulationChannel,
    pub counts: Option<[usize; 4]>,
    pub high_budget: Option<usize>,
    pub requested: usize,
    pub allowed: usize,
    pub adapter: bool,
}
#[derive(Clone, Debug)]
pub struct SimulationLodOverview {
    pub tick: SimulationTick,
    pub representation: [usize; 4],
    pub materialized: usize,
    pub channels: Vec<SimulationChannelReport>,
    pub metrics: RuntimeMetrics,
    pub streaming: (graphon_simulation::StreamingBudget, usize, usize),
    pub dropped_trace: u64,
}
#[derive(Clone, Copy, Debug)]
pub struct SimulationEntityChannel {
    pub channel: SimulationChannel,
    pub actual: Option<AiLod>,
    pub decision: Option<ChannelDecision>,
    pub adapter: bool,
}
const CHANNELS: [SimulationChannel; 7] = [
    SimulationChannel::Behavior,
    SimulationChannel::Navigation,
    SimulationChannel::Physics,
    SimulationChannel::Animation,
    SimulationChannel::Rendering,
    SimulationChannel::Perception,
    SimulationChannel::Audio,
];
fn channel_adapter(channel: SimulationChannel) -> bool {
    !matches!(
        channel,
        SimulationChannel::Rendering | SimulationChannel::Audio
    )
}
impl World {
    pub fn simulation_lod_overview(&self) -> Option<SimulationLodOverview> {
        let s = self.simulation_session.as_ref().filter(|_| self.playing)?;
        let living = &s.living;
        let registry = living.runtime().registry();
        let ids = registry
            .records()
            .filter(|r| r.is_alive())
            .map(|r| r.id)
            .collect::<Vec<_>>();
        let mut representation = [0; 4];
        for &id in &ids {
            representation[graphon_simulation::lod_index(living.lod.current(id))] += 1;
        }
        let channels = CHANNELS
            .iter()
            .map(|&channel| {
                let plan = living.channel_plans().iter().find(|p| p.channel == channel);
                SimulationChannelReport {
                    channel,
                    counts: living.channel_lod().counts(channel, ids.iter().copied()),
                    high_budget: plan.map(|p| p.high_budget),
                    requested: plan.map_or(0, |p| {
                        p.decisions
                            .iter()
                            .filter(|d| d.previous != d.desired)
                            .count()
                    }),
                    allowed: plan.map_or(0, |p| p.decisions.iter().filter(|d| d.allowed).count()),
                    adapter: channel_adapter(channel),
                }
            })
            .collect();
        Some(SimulationLodOverview {
            tick: living.runtime().clock().tick(),
            representation,
            materialized: living.system.bridge.agents().count(),
            channels,
            metrics: living.runtime().metrics().clone(),
            streaming: self.simulation_streaming_stats()?,
            dropped_trace: living.debugger.dropped(),
        })
    }
    pub fn simulation_entity_channels(&self, id: AgentId) -> Vec<SimulationEntityChannel> {
        let Some(s) = self.simulation_session.as_ref().filter(|_| self.playing) else {
            return Vec::new();
        };
        if !s
            .living
            .runtime()
            .registry()
            .get(id)
            .is_some_and(|r| r.is_alive())
        {
            return Vec::new();
        }
        CHANNELS
            .iter()
            .map(|&channel| SimulationEntityChannel {
                channel,
                actual: s.living.channel_lod().current(channel, id),
                adapter: channel_adapter(channel),
                decision: s
                    .living
                    .channel_plans()
                    .iter()
                    .find(|p| p.channel == channel)
                    .and_then(|p| p.decisions.iter().find(|d| d.entity == id))
                    .copied(),
            })
            .collect()
    }
}
